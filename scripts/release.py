#!/usr/bin/env python3
"""Cut a SharpeBench release from an isolated, freshly fetched Git worktree.

The operator's checkout is not the release tree.  ``rehearse`` runs the exact
changelog (with the changelog.d fragments folded in) -> cargo-release -> clean
provenance-rebind sequence on a temporary branch and deletes it; ``execute``
additionally creates the annotated tag and atomically pushes the two release commits plus the tag to ``origin/main``.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from datetime import UTC, datetime
from pathlib import Path
from typing import Callable, NamedTuple


ROOT = Path(__file__).resolve().parents[1]
BASE_REF = "refs/remotes/origin/main"
WORKTREE_PREFIX = "sharpebench-release-"
MANIFEST_PATH = "paper/evidence/provenance.json"
TAG_RE = re.compile(r"^v(?P<version>[0-9]+\.[0-9]+\.[0-9]+)$")
_IDENTITY = {
    "GIT_AUTHOR_NAME": "SharpeBench Release",
    "GIT_AUTHOR_EMAIL": "release@general-liquidity.invalid",
    "GIT_COMMITTER_NAME": "SharpeBench Release",
    "GIT_COMMITTER_EMAIL": "release@general-liquidity.invalid",
}


class ReleaseError(RuntimeError):
    """A release precondition or step failed without publishing anything."""


def run(
    root: Path, *args: str, check: bool = True
) -> subprocess.CompletedProcess[str]:
    completed = subprocess.run(
        list(args),
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env={**os.environ, **_IDENTITY},
    )
    if check and completed.returncode != 0:
        detail = (completed.stderr or completed.stdout).strip()
        raise ReleaseError(f"{' '.join(args)} failed ({completed.returncode}): {detail}")
    return completed


def git(root: Path, *args: str) -> str:
    return run(root, "git", *args).stdout.strip()


def git_bytes(root: Path, object_name: str) -> bytes:
    completed = subprocess.run(
        ["git", "show", object_name],
        cwd=root,
        capture_output=True,
        check=False,
        env={**os.environ, **_IDENTITY},
    )
    if completed.returncode != 0:
        raise ReleaseError(
            f"git show {object_name} failed: {completed.stderr.decode(errors='replace').strip()}"
        )
    return completed.stdout


def workspace_version(data: bytes) -> str:
    match = re.search(rb'(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"', data)
    if match is None:
        raise ReleaseError("Cargo.toml has no workspace package version")
    return match.group(1).decode()


def tag_version(tag: str) -> str:
    matched = TAG_RE.fullmatch(tag)
    if matched is None:
        raise ReleaseError(f"release tag must be vMAJOR.MINOR.PATCH, got {tag!r}")
    return matched.group("version")


def _literal_toml_version(root: Path, path: str) -> str:
    data = tomllib.loads((root / path).read_text(encoding="utf-8"))
    return str(data["project"]["version"] if "project" in data else data["package"]["version"])


def surface_version_problems(root: Path, expected: str) -> list[str]:
    """Return every published surface that does not report ``expected``.

    The MCP lock is deliberately absent: before the matching main npm package is
    published, its registry integrity does not exist. The release job installs that
    dependency without the committed lock and the lock is refreshed after publishing.
    Every manifest that controls what gets published is checked here.
    """
    problems: list[str] = []

    def compare(path: str, actual: str) -> None:
        if actual != expected:
            problems.append(f"{path} reports {actual}, tag requires {expected}")

    compare("Cargo.toml", workspace_version((root / "Cargo.toml").read_bytes()))
    for path in (
        "npm/package.json",
        "npm/pkg/package.json",
        "npm/mcp/package.json",
    ):
        payload = json.loads((root / path).read_text(encoding="utf-8"))
        compare(path, str(payload.get("version")))

    lock_path = "npm/package-lock.json"
    lock = json.loads((root / lock_path).read_text(encoding="utf-8"))
    compare(lock_path, str(lock.get("version")))
    compare(
        f"{lock_path} root package",
        str(lock.get("packages", {}).get("", {}).get("version")),
    )

    for path in (
        "crates/sharpebench-py/Cargo.toml",
        "crates/sharpebench-py/pyproject.toml",
    ):
        compare(path, _literal_toml_version(root, path))

    mcp = json.loads((root / "npm/mcp/package.json").read_text(encoding="utf-8"))
    compare(
        "npm/mcp/package.json @general-liquidity/sharpebench dependency",
        str(mcp.get("dependencies", {}).get("@general-liquidity/sharpebench", "")).lstrip("^"),
    )

    for lock_path in ("Cargo.lock", "crates/sharpebench-py/Cargo.lock"):
        lock = tomllib.loads((root / lock_path).read_text(encoding="utf-8"))
        for package in lock.get("package", []):
            name = str(package.get("name", ""))
            if name == "sharpebench" or name.startswith("sharpebench-"):
                compare(f"{lock_path} package {name}", str(package.get("version")))
    return problems


def verify_tag(
    root: Path,
    tag: str,
    *,
    allow_prospective: bool = False,
    lineage_ref: str = BASE_REF,
) -> tuple[list[str], str | None]:
    expected = tag_version(tag)
    problems: list[str] = []
    object_type = run(root, "git", "cat-file", "-t", tag, check=False)
    if object_type.returncode != 0:
        return [f"release tag {tag} does not exist"], None
    if object_type.stdout.strip() != "tag":
        problems.append(f"release tag {tag} must be annotated")

    commit = git(root, "rev-parse", f"{tag}^{{commit}}")
    head = git(root, "rev-parse", "HEAD")
    if commit != head:
        problems.append(f"checked-out HEAD {head} is not the tagged commit {commit}")

    lineage = run(
        root,
        "git",
        "rev-parse",
        "--verify",
        f"{lineage_ref}^{{commit}}",
        check=False,
    )
    if lineage.returncode != 0:
        problems.append(f"{lineage_ref} is absent; tag lineage is unverifiable")
    else:
        lineage_commit = lineage.stdout.strip()
        tag_on_lineage = run(
            root, "git", "merge-base", "--is-ancestor", commit, lineage_commit, check=False
        ).returncode == 0
        lineage_before_tag = run(
            root, "git", "merge-base", "--is-ancestor", lineage_commit, commit, check=False
        ).returncode == 0
        if not tag_on_lineage and not (allow_prospective and lineage_before_tag):
            readable_ref = lineage_ref.removeprefix("refs/remotes/")
            problems.append(f"release tag {tag} is not on {readable_ref}")

    parents = git(root, "rev-list", "--parents", "-n", "1", commit).split()
    if len(parents) != 2:
        problems.append(f"release tag {tag} must point at a single-parent commit")
        return problems, commit
    parent = parents[1]
    changed = git(root, "diff", "--name-only", parent, commit).splitlines()
    if changed != [MANIFEST_PATH]:
        problems.append(f"release tag {tag} must point at a provenance-only rebind commit")
        problems.extend(
            f"rebind commit also changes {path}"
            for path in changed
            if path != MANIFEST_PATH
        )

    try:
        manifest = json.loads(
            git_bytes(root, f"{commit}:{MANIFEST_PATH}").decode("utf-8")
        )
    except (ReleaseError, UnicodeDecodeError, json.JSONDecodeError) as error:
        problems.append(f"cannot read the tagged provenance manifest: {error}")
        return problems, commit
    if manifest.get("generated_at_head_dirty") is not False:
        problems.append("tagged provenance manifest records a dirty generation")
    if manifest.get("generated_at_head") != parent:
        problems.append(
            "tagged provenance manifest must name the tag commit's parent "
            f"({parent}), got {manifest.get('generated_at_head')}"
        )

    if commit == head:
        checked = run(root, sys.executable, "paper/src/check-provenance.py", check=False)
        if checked.returncode != 0:
            problems.append("tagged provenance check failed: " + (checked.stdout + checked.stderr).strip())
        problems.extend(surface_version_problems(root, expected))
    return problems, commit


def next_version(current: str, bump: str) -> str:
    if re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", bump):
        return bump
    major, minor, patch = (int(part) for part in current.split("."))
    if bump == "major":
        return f"{major + 1}.0.0"
    if bump == "minor":
        return f"{major}.{minor + 1}.0"
    if bump == "patch":
        return f"{major}.{minor}.{patch + 1}"
    raise ReleaseError("bump must be patch, minor, major, or MAJOR.MINOR.PATCH")


def unreleased_section(text: str) -> str:
    heading = "## [Unreleased]\n"
    parts = text.split(heading, 1)
    if len(parts) != 2:
        return ""
    return parts[1].split("\n## [", 1)[0].strip()


def unreleased_entries(text: str) -> list[str]:
    section = unreleased_section(text)
    return [
        line
        for line in section.splitlines()
        if line.strip()
        and not line.lstrip().startswith("#")
        and re.match(r"^\[[^\]]+\]: \S", line) is None
    ]


def load_fragments_module():
    """The changelog fragment parser that ships beside this driver."""
    spec = importlib.util.spec_from_file_location(
        "sharpebench_changelog_fragments", Path(__file__).with_name("changelog_fragments.py")
    )
    if spec is None or spec.loader is None:
        raise ReleaseError("cannot load scripts/changelog_fragments.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _canonical_text(data: bytes) -> bytes:
    return data.replace(b"\r\n", b"\n")


def local_fragments(root: Path) -> dict[str, bytes]:
    """Changelog fragment files in the working checkout, by file name."""
    module = load_fragments_module()
    return {
        path.name: _canonical_text(path.read_bytes())
        for path in module.fragment_paths(root)
    }


def base_fragments(root: Path, base: str) -> dict[str, bytes]:
    """Changelog fragment files committed at ``base``, by file name."""
    module = load_fragments_module()
    listed = run(
        root, "git", "ls-tree", "--name-only", f"{base}:{module.DIRECTORY}", check=False
    )
    if listed.returncode != 0:
        return {}
    return {
        name: _canonical_text(git_bytes(root, f"{base}:{module.DIRECTORY}/{name}"))
        for name in listed.stdout.splitlines()
        if name and name != module.README
    }


def require_pushed_changelog(root: Path, base: str) -> None:
    local = (root / "CHANGELOG.md").read_text(encoding="utf-8")
    based = git_bytes(root, f"{base}:CHANGELOG.md").decode("utf-8")
    if unreleased_section(local) != unreleased_section(based):
        raise ReleaseError(
            "the working checkout's CHANGELOG.md [Unreleased] entries differ from "
            f"the release base {base}; commit and push the notes before cutting"
        )
    fragments = base_fragments(root, base)
    if local_fragments(root) != fragments:
        raise ReleaseError(
            "the working checkout's changelog.d fragments differ from the release "
            f"base {base}; commit and push the notes before cutting"
        )
    if not unreleased_entries(based) and not fragments:
        raise ReleaseError(
            "CHANGELOG.md [Unreleased] is empty and changelog.d holds no fragment at "
            "the release base; record at least one real entry before cutting"
        )


# The frozen exploit registry gate. The owner's rule: a row reading `reopened`
# blocks a release unless docs/corrections.jsonl holds an owner waiver naming
# that row and this release; a row reading `no_power` holds the release open
# until the row is repaired or retired, and no waiver lifts it; an outcome this
# driver does not know, or a registry it cannot read, refuses.
EXPLOIT_REGISTRY_SCHEMA = "sharpebench.exploit-registry.v1"
EXPLOIT_REGISTRY_FILE = "exploit-registry.json"
CORRECTIONS_CHECKER = "scripts/check-corrections-log.py"
# `held` is live and refused. `retired` is the registry's documented exit for a
# row (it stays listed with its reason); main does not emit it yet.
EXPLOIT_OUTCOMES_THAT_PASS = frozenset({"held", "retired"})
REGISTRY_UNREADABLE = "exploit_registry_unreadable"
ROW_REOPENED = "exploit_row_reopened"
ROW_NO_POWER = "exploit_row_no_power"
ROW_UNKNOWN_STATE = "exploit_row_unknown_state"
WAIVER_UNKNOWN_ROW = "exploit_waiver_unknown_row"
CORRECTIONS_UNREADABLE = "corrections_log_unreadable"


class GateRefusal(NamedTuple):
    """One typed reason the exploit-registry gate refuses a release."""

    code: str
    detail: str
    row: str | None = None

    def __str__(self) -> str:
        where = f" [{self.row}]" if self.row is not None else ""
        return f"{self.code}{where}: {self.detail}"


def read_exploit_registry(path: Path) -> tuple[dict[str, str], list[GateRefusal]]:
    """Map row id to outcome, or refuse with ``exploit_registry_unreadable``."""

    def unreadable(detail: str) -> tuple[dict[str, str], list[GateRefusal]]:
        return {}, [GateRefusal(REGISTRY_UNREADABLE, f"{path}: {detail}")]

    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return unreadable("missing")
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as error:
        return unreadable(f"cannot be read as JSON ({error})")
    if not isinstance(document, dict):
        return unreadable("is not a JSON object")
    if document.get("schema") != EXPLOIT_REGISTRY_SCHEMA:
        return unreadable(
            f"schema is {document.get('schema')!r}, expected {EXPLOIT_REGISTRY_SCHEMA!r}"
        )
    version = document.get("version")
    if not isinstance(version, int) or isinstance(version, bool) or version < 1:
        return unreadable(f"version {version!r} is not a positive integer")
    rows = document.get("rows")
    if not isinstance(rows, list) or not rows:
        return unreadable("has no rows; an empty registry guards nothing")
    outcomes: dict[str, str] = {}
    for index, row in enumerate(rows):
        if not isinstance(row, dict):
            return unreadable(f"row {index} is not an object")
        identifier, outcome = row.get("id"), row.get("outcome")
        if not isinstance(identifier, str) or not identifier:
            return unreadable(f"row {index} has no id")
        if not isinstance(outcome, str) or not outcome:
            return unreadable(f"row {identifier} has no outcome")
        if identifier in outcomes:
            return unreadable(f"row {identifier} is listed twice")
        outcomes[identifier] = outcome
    return outcomes, []


def load_corrections_checker(root: Path):
    spec = importlib.util.spec_from_file_location(
        "sharpebench_check_corrections_log", root / CORRECTIONS_CHECKER
    )
    if spec is None or spec.loader is None:
        raise ReleaseError(f"cannot load {CORRECTIONS_CHECKER}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def exploit_waivers(root: Path) -> tuple[list[dict], list[GateRefusal]]:
    """The waivers in ``root``'s corrections log; an inconsistent log refuses."""
    try:
        checker = load_corrections_checker(root)
        problems = checker.check(root)
        if problems:
            return [], [GateRefusal(CORRECTIONS_UNREADABLE, "; ".join(problems))]
        return checker.waivers(root), []
    except (OSError, ValueError, ReleaseError) as error:
        return [], [GateRefusal(CORRECTIONS_UNREADABLE, str(error))]


def exploit_gate_refusals(
    outcomes: dict[str, str], waivers: list[dict], target: str
) -> list[GateRefusal]:
    """Apply the owner's rule to the registry outcomes for release ``target``."""
    applicable = [w for w in waivers if w.get("release") == target]
    waived = {w.get("row") for w in applicable}
    refusals: list[GateRefusal] = []
    for identifier, outcome in outcomes.items():
        if outcome in EXPLOIT_OUTCOMES_THAT_PASS:
            continue
        if outcome == "reopened":
            if identifier not in waived:
                refusals.append(
                    GateRefusal(
                        ROW_REOPENED,
                        f"reopened, and docs/corrections.jsonl holds no exploit_waiver "
                        f"for this row and release {target}",
                        identifier,
                    )
                )
        elif outcome == "no_power":
            refusals.append(
                GateRefusal(
                    ROW_NO_POWER,
                    "the row cannot fail, so it proves nothing; the release stays open "
                    "until the row is repaired or retired (a waiver does not lift it)",
                    identifier,
                )
            )
        else:
            refusals.append(
                GateRefusal(
                    ROW_UNKNOWN_STATE, f"outcome {outcome!r} is not one this gate knows", identifier
                )
            )
    for waiver in applicable:
        if waiver.get("row") not in outcomes:
            refusals.append(
                GateRefusal(
                    WAIVER_UNKNOWN_ROW,
                    f"waiver {waiver.get('id')} names a row the registry does not list",
                    str(waiver.get("row")),
                )
            )
    return refusals


def exploit_registry_refusals(root: Path, registry: Path, target: str) -> list[GateRefusal]:
    outcomes, refusals = read_exploit_registry(registry)
    waivers, log_refusals = exploit_waivers(root)
    refusals.extend(log_refusals)
    # An unreadable log yields no waivers, so every reopened row still refuses.
    if outcomes:
        refusals.extend(exploit_gate_refusals(outcomes, waivers, target))
    return refusals


def require_exploit_registry_clear(tree: Path, scratch: Path, target: str) -> None:
    """Run the frozen exploit registry in ``tree`` and refuse on the owner's rule."""
    registry = scratch / EXPLOIT_REGISTRY_FILE
    produced = run(
        tree,
        "cargo",
        "run",
        "--locked",
        "--quiet",
        "-p",
        "sharpebench-joint-gate",
        "--bin",
        "exploit-registry",
        "--",
        "--out",
        str(registry),
        check=False,
    )
    try:
        refusals = exploit_registry_refusals(tree, registry, target)
    finally:
        registry.unlink(missing_ok=True)
    if produced.returncode != 0:
        detail = (produced.stderr or produced.stdout).strip()
        refusals.insert(
            0,
            GateRefusal(
                REGISTRY_UNREADABLE, f"exploit-registry exited {produced.returncode}: {detail}"
            ),
        )
    if refusals:
        raise ReleaseError(
            "frozen exploit registry gate refused:\n" + "\n".join(str(r) for r in refusals)
        )


def prepare_changelog(root: Path, current: str, target: str) -> None:
    path = root / "CHANGELOG.md"
    text = path.read_text(encoding="utf-8")
    heading = "## [Unreleased]\n"
    if text.count(heading) != 1:
        raise ReleaseError("CHANGELOG.md must contain exactly one Unreleased heading")
    # Fold changelog.d into [Unreleased] first, so the promotion below moves the
    # fragments with the entries already there, and the same commit deletes them.
    module = load_fragments_module()
    try:
        fragments = module.read_fragments(root)
        text = module.assemble(text, fragments)
    except module.FragmentError as error:
        raise ReleaseError(f"changelog fragment refused: {error}") from error
    fragment_files = [f"{module.DIRECTORY}/{name}" for name, _, _ in fragments]
    if not unreleased_entries(text):
        raise ReleaseError("CHANGELOG.md [Unreleased] contains no release entries")
    compare = (
        "[Unreleased]: https://github.com/general-liquidity/sharpebench/compare/"
        f"v{target}...HEAD"
    )
    text, replaced = re.subn(r"(?m)^\[Unreleased\]: .+$", compare, text, count=1)
    if replaced != 1:
        raise ReleaseError("CHANGELOG.md has no Unreleased comparison link")
    text = text.replace(
        heading,
        f"{heading}\n## [{target}] - {datetime.now(UTC).date().isoformat()}\n",
        1,
    )
    release_link = (
        f"[{target}]: https://github.com/general-liquidity/sharpebench/compare/"
        f"v{current}...v{target}\n"
    )
    marker = f"[{current}]:"
    index = text.find(marker)
    if index < 0:
        raise ReleaseError(f"CHANGELOG.md has no link definition for {current}")
    text = text[:index] + release_link + text[index:]
    path.write_text(text, encoding="utf-8", newline="\n")
    git(root, "add", "--", "CHANGELOG.md")
    if fragment_files:
        git(root, "rm", "--quiet", "--", *fragment_files)
    git(
        root,
        "commit",
        "-m",
        f"docs(changelog): prepare v{target}",
        "--",
        "CHANGELOG.md",
        *fragment_files,
    )


def safe_to_delete(path: Path, parent: Path) -> bool:
    return bool(str(path)) and path != parent and parent in path.parents and not path.is_symlink()


def cleanup_worktree(
    *,
    is_present: Callable[[], bool],
    remove: Callable[[], None],
    deregister: Callable[[], None],
) -> tuple[str, ...]:
    if not is_present():
        deregister()
        return ("deregister",)
    try:
        remove()
    except OSError:
        return ("remove-failed",)
    if is_present():
        return ("remove-failed",)
    deregister()
    return ("remove", "deregister")


def remove_worktree(root: Path, parent: Path, tree: Path) -> None:
    if not safe_to_delete(tree, parent):
        raise ReleaseError(f"refusing to remove unsafe worktree path {tree}")
    steps = cleanup_worktree(
        is_present=tree.exists,
        remove=lambda: shutil.rmtree(tree),
        deregister=lambda: run(root, "git", "worktree", "prune", check=False),
    )
    if steps == ("remove-failed",):
        raise ReleaseError(f"release worktree remains at {tree}")
    if parent.exists() and not any(parent.iterdir()):
        parent.rmdir()


def resolve_base(root: Path, base_ref: str) -> str:
    completed = run(
        root, "git", "rev-parse", "--verify", f"{base_ref}^{{commit}}", check=False
    )
    if completed.returncode != 0:
        raise ReleaseError(f"release base {base_ref} does not resolve to a commit")
    return completed.stdout.strip()


def bundle_version(root: Path) -> str:
    """Ask the committed module for the methodology version compiled into it.

    This kernel exposes no `crate_version` export; the version it reports rides
    on a scored result, which is how `scripts/check-wasm-bundle.mjs` reads it.
    The first version of this function assumed the sibling product's API and
    read an empty string back, so it is taken from the same place the gate takes
    it rather than from a second guess about the surface.
    """
    entry = root / "npm" / "pkg" / "sharpebench.js"
    script = (
        "const k = require(process.argv[1]);"
        "const r = JSON.parse(k.is_my_sharpe_real("
        "JSON.stringify([0.01,-0.02,0.03,0.005,-0.01,0.02,0.015,-0.005]),"
        "'{\"n_trials\":2}'));"
        "process.stdout.write(String(r.methodology_version ?? ''));"
    )
    completed = subprocess.run(
        ["node", "-e", script, str(entry)],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        detail = (completed.stderr or completed.stdout).strip().splitlines()
        raise ReleaseError(
            "could not read the rebuilt bundle's version: "
            + (detail[-1] if detail else "no output")
        )
    return completed.stdout.strip()


def rebuild_committed_bundle(root: Path, target: str) -> None:
    """Rebuild the committed wasm bundle so it names the version being released.

    The bundle carries its own version, compiled in from `CARGO_PKG_VERSION`, and
    the version bump cannot rewrite it the way it rewrites a literal in a
    manifest. v0.25.0 was published correctly because this release builds a fresh
    bundle before publishing to npm, so the stale committed one never shipped,
    but it left the committed bundle reporting 0.24.0 and the npm workflow went
    red on main at the release commit.

    A pre-tag check cannot close this: before the bump there is no version for
    the bundle to name, so checking alone refuses every release. The rebuild has
    to happen after the bump and inside the release tree, which is here. It is
    folded into the version-bump commit so the tag still points at a
    provenance-only rebind.
    """
    pkg = root / "npm" / "pkg"
    if not (pkg / "sharpebench.js").is_file():
        return
    if shutil.which("wasm-pack") is None:
        raise ReleaseError(
            "wasm-pack is required to cut a release: the committed wasm bundle "
            "must be rebuilt for the release version or main goes red behind it"
        )
    run(
        root,
        "wasm-pack",
        "build",
        "crates/sharpebench-wasm",
        "--target",
        "nodejs",
        "--out-dir",
        "../../npm/pkg",
        "--out-name",
        "sharpebench",
    )
    reported = bundle_version(root)
    # The stamp is a qualified name, `sharpebench-stats/0.25.0`, not a bare
    # version. Compare the version it carries rather than the whole string.
    carried = reported.rsplit("/", 1)[-1] if reported else ""
    if carried != target:
        raise ReleaseError(
            f"the rebuilt wasm bundle reports {reported!r}, expected {target}"
        )
    if not git(root, "status", "--porcelain", "--", str(pkg)).strip():
        return
    git(root, "add", "--", str(pkg))
    git(root, "commit", "--amend", "--no-edit")


def push_release(tree: Path, tag: str) -> None:
    """Publish the release commits and their tag together, or neither.

    The daily arena clock pushes to main on its own schedule, so main can move
    between the fetch and this push. That loses the race rather than damaging the
    candidate: the non-force update is refused, and `--atomic` keeps the tag off
    origin with it, so a rerun cuts a fresh tag from the new base.
    """
    run(
        tree,
        "git",
        "push",
        "--atomic",
        "origin",
        "HEAD:refs/heads/main",
        f"refs/tags/{tag}",
    )


def cut_release(root: Path, bump: str, current: str, target: str, branch: str) -> str:
    prepare_changelog(root, current, target)
    run(
        root,
        "cargo",
        "release",
        bump,
        "--execute",
        "--no-confirm",
        "--no-push",
        "--allow-branch",
        branch,
    )
    actual = workspace_version((root / "Cargo.toml").read_bytes())
    if actual != target:
        raise ReleaseError(f"cargo-release produced {actual}, expected {target}")

    rebuild_committed_bundle(root, target)

    run(root, sys.executable, "paper/src/make-provenance.py")
    git(root, "add", "--", "paper/evidence/provenance.json")
    git(
        root,
        "commit",
        "-m",
        f"chore(provenance): rebind after the {target} version bump",
        "--",
        "paper/evidence/provenance.json",
    )
    run(root, sys.executable, "paper/src/check-provenance.py")
    if git(root, "status", "--porcelain"):
        raise ReleaseError("release worktree is dirty after the provenance rebind")
    return git(root, "rev-parse", "HEAD")


def release(
    root: Path, bump: str, *, push: bool, base_ref: str, fetch: bool
) -> tuple[str, str]:
    if fetch:
        run(root, "git", "fetch", "--quiet", "origin", "main", "--tags")
    base = resolve_base(root, base_ref)
    # CI rehearses an exact event tree. A later push to main may have advanced
    # past the event's base by the time the runner checks out the tree. Anchor
    # the rehearsal to the candidate's common history with main; an actual
    # release still has to extend the fetched main and win the atomic push.
    lineage_ref = BASE_REF if push else git(root, "merge-base", base, BASE_REF)
    require_pushed_changelog(root, base)
    current = workspace_version(git_bytes(root, f"{base}:Cargo.toml"))
    target = next_version(current, bump)
    tag = f"v{target}"
    if run(root, "git", "rev-parse", "--verify", tag, check=False).returncode == 0:
        raise ReleaseError(f"tag {tag} already exists")
    if push and run(root, "git", "ls-remote", "--exit-code", "--tags", "origin", tag, check=False).returncode == 0:
        raise ReleaseError(f"tag {tag} already exists on origin")

    branch = f"release-{tag}-{os.getpid()}"
    parent = Path(tempfile.mkdtemp(prefix=WORKTREE_PREFIX))
    tree = parent / tag
    tag_created = False
    tag_pushed = False
    try:
        # Include creation in the cleanup boundary. `git worktree add` can leave a
        # directory, registration, or branch behind when checkout fails midway.
        run(root, "git", "worktree", "add", "--quiet", "-b", branch, str(tree), base)
        require_exploit_registry_clear(tree, parent, target)
        head = cut_release(tree, bump, current, target, branch)
        git(tree, "tag", "-a", tag, "-m", f"SharpeBench {tag}")
        tag_created = True
        problems, verified = verify_tag(
            tree, tag, allow_prospective=True, lineage_ref=lineage_ref
        )
        if problems:
            raise ReleaseError("release tag validation failed:\n" + "\n".join(problems))
        if verified != head:
            raise ReleaseError(f"release tag resolved to {verified}, expected {head}")
        if push:
            push_release(tree, tag)
            tag_pushed = True
        return head, target
    finally:
        if tag_created and not tag_pushed:
            run(root, "git", "tag", "-d", tag, check=False)
        remove_worktree(root, parent, tree)
        run(root, "git", "branch", "-D", branch, check=False)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    for command in ("rehearse", "execute"):
        child = subparsers.add_parser(command)
        child.add_argument("bump")
        child.add_argument("--base-ref", default=BASE_REF)
        child.add_argument("--no-fetch", action="store_true")
    verify = subparsers.add_parser("verify-tag")
    verify.add_argument("tag")
    verify.add_argument("--github-output", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "verify-tag":
            problems, commit = verify_tag(ROOT, args.tag)
            if problems:
                raise ReleaseError("\n".join(problems))
            assert commit is not None
            if args.github_output is not None:
                with args.github_output.open("a", encoding="utf-8", newline="\n") as handle:
                    handle.write(f"validated_commit={commit}\n")
            print(f"OK: release tag {args.tag} is bound to its exact in-scope tree")
            return 0
        head, target = release(
            ROOT,
            args.bump,
            push=args.command == "execute",
            base_ref=args.base_ref,
            fetch=not args.no_fetch,
        )
    except ReleaseError as error:
        print(f"release refused: {error}", file=sys.stderr)
        return 2
    verb = "created and pushed" if args.command == "execute" else "rehearsed"
    print(f"OK: {verb} v{target} from isolated tree {head[:12]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
