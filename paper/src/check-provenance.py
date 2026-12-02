"""Validate the paper evidence manifest against the complete recorded scope.

With no argument the committed paper/evidence/provenance.json must describe
this tree exactly; the release driver and the release workflow require that.
With --tree, the pull-request mode, a manifest regenerated from this tree must
validate, and the committed manifest must still match the frozen artifacts.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from provenance_common import (
    ARTIFACT_SCOPE,
    EXCLUDED_ARTIFACT_PREFIXES,
    EXCLUDED_DIR_NAMES,
    SOURCE_SCOPE,
    digest_bytes,
    manifest_rule_problems,
    matching_files,
    snapshot_digest,
)


ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "paper" / "evidence" / "provenance.json"


def sha256(path: Path, *, canonical_text: bool = False) -> str:
    return digest_bytes(path.read_bytes(), canonical_text=canonical_text)


def match(pattern: str, excludes: frozenset[str]) -> list[Path]:
    return matching_files(ROOT, pattern, excludes)


def expand(patterns: list[str], excludes: frozenset[str]) -> list[str]:
    found: set[Path] = set()
    for pattern in patterns:
        found.update(match(pattern, excludes))
    return sorted(path.relative_to(ROOT).as_posix() for path in found)


def check_scope_is_live(name: str, patterns: list[str], excludes: frozenset[str]) -> list[str]:
    """A recorded pattern that now matches nothing has stopped guarding anything.

    The digest and unrecorded-file legs below are both driven by these
    expansions, so a pattern that goes empty removes files from the checked set
    without removing anything from the manifest, and the run still reports OK.
    A whole scope could be emptied by one renamed directory and this validator
    would pass on a tree it had checked nothing in.
    """
    return [
        f"{name}: DEAD PATTERN {pattern} matches no file, so it guards nothing. "
        "Either the path moved (fix it) or the pattern is dead (drop it and "
        "regenerate with paper/src/make-provenance.py)."
        for pattern in patterns
        if not match(pattern, excludes)
    ]


def check_group(
    name: str, records: list[dict[str, str]], *, canonical_text: bool = False
) -> list[str]:
    problems: list[str] = []
    for record in records:
        path = ROOT / record["path"]
        if not path.is_file():
            problems.append(f"{name}: MISSING {record['path']}")
            continue
        actual = sha256(path, canonical_text=canonical_text)
        if actual != record["sha256"]:
            problems.append(
                f"{name}: DIGEST {record['path']}\n"
                f"    recorded {record['sha256']}\n"
                f"    actual   {actual}"
            )
    return problems


def git(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", *args], cwd=ROOT, capture_output=True, text=True, check=False
    )


def git_blobs(commit: str, paths: list[str]) -> dict[str, bytes | None]:
    if not paths:
        return {}
    request = "".join(f"{commit}:{path}\n" for path in paths).encode()
    completed = subprocess.run(
        ["git", "cat-file", "--batch"],
        cwd=ROOT,
        input=request,
        capture_output=True,
        check=False,
    )
    if completed.returncode != 0:
        return {path: None for path in paths}
    result: dict[str, bytes | None] = {}
    output = completed.stdout
    offset = 0
    for path in paths:
        newline = output.find(b"\n", offset)
        if newline < 0:
            result[path] = None
            continue
        header = output[offset:newline].split(b" ")
        if header[-1] in (b"missing", b"ambiguous") or len(header) != 3:
            result[path] = None
            offset = newline + 1
            continue
        size = int(header[2])
        result[path] = output[newline + 1 : newline + 1 + size]
        offset = newline + 1 + size + 1
    return result


def check_committed_group(
    name: str,
    records: list[dict[str, str]],
    commit: str,
    *,
    canonical_text: bool = False,
) -> list[str]:
    blobs = git_blobs(commit, [record["path"] for record in records])
    problems: list[str] = []
    for record in records:
        path = record["path"]
        blob = blobs.get(path)
        if blob is None:
            problems.append(f"{name}: MISSING {path} from generated_at_head")
            continue
        actual = digest_bytes(blob, canonical_text=canonical_text)
        if actual != record["sha256"]:
            problems.append(
                f"{name}: COMMITTED DIGEST {path}\n"
                f"    recorded {record['sha256']}\n"
                f"    commit   {actual}"
            )
    return problems


def check_generation(manifest: dict) -> list[str]:
    """Validate the two fields that bind the manifest to a commit.

    `generated_at_head_dirty` is a property of the generation, not of the tree
    the validator is run against, so it is enforced unconditionally: a manifest
    generated from a dirty worktree describes source bytes that are in no
    commit, and accepting it would let uncommitted work pass as recorded.

    `generated_at_head` cannot equal the commit that contains the manifest -
    that would be self-referential - so the strongest available check is
    ancestry: the recorded commit must be reachable from HEAD. Enforcing that
    needs the recorded object, which a shallow clone does not have, so the
    paper-provenance job checks out full history. Outside a Git worktree the
    ancestry leg is reported as unenforced rather than silently passed.
    """
    problems: list[str] = []

    if manifest.get("generated_at_head_dirty") is not False:
        problems.append(
            "generation: DIRTY generated_at_head_dirty is "
            f"{manifest.get('generated_at_head_dirty')!r}, expected false. The "
            "manifest was generated from a worktree with uncommitted changes, so "
            "its source digests correspond to no commit. Commit the sources, then "
            "regenerate with paper/src/make-provenance.py."
        )

    recorded = manifest.get("generated_at_head")
    if not isinstance(recorded, str) or not re.fullmatch(r"[0-9a-f]{40}", recorded):
        problems.append(f"generation: HEAD generated_at_head is not a commit id: {recorded!r}")
        return problems

    if git("rev-parse", "--git-dir").returncode != 0:
        print(
            "generation: not a Git worktree, so generated_at_head ancestry is NOT "
            f"enforced here (recorded {recorded}); the dirty flag is enforced."
        )
        return problems

    if git("cat-file", "-e", f"{recorded}^{{commit}}").returncode != 0:
        shallow = git("rev-parse", "--is-shallow-repository").stdout.strip() == "true"
        problems.append(
            f"generation: HEAD generated_at_head {recorded} is not a commit in this "
            + (
                "repository, and the clone is shallow. Fetch full history "
                "(fetch-depth: 0) before validating."
                if shallow
                else "repository."
            )
        )
        return problems

    if git("merge-base", "--is-ancestor", recorded, "HEAD").returncode != 0:
        head = git("rev-parse", "HEAD").stdout.strip()
        problems.append(
            f"generation: HEAD generated_at_head {recorded} is not an ancestor of "
            f"HEAD {head}. The manifest was generated on a commit this one does not "
            "build on, so it does not describe this history."
        )

    return problems


def check_produced_at(artifacts: list[dict[str, str]]) -> list[str]:
    """Every artifact's producing commit is in this history and holds its bytes.

    `produced_at` is what the manifest claims about where each artifact came
    from, so it is checked against Git rather than trusted: the commit must be
    an ancestor of HEAD and must contain the artifact at exactly the recorded
    digest. Outside a Git worktree the leg is reported as unenforced.
    """
    if git("rev-parse", "--git-dir").returncode != 0:
        print("produced_at: not a Git worktree, so producing commits are NOT enforced here.")
        return []
    problems: list[str] = []
    by_commit: dict[str, list[dict[str, str]]] = {}
    for record in artifacts:
        by_commit.setdefault(record["produced_at"], []).append(record)
    for commit, records in sorted(by_commit.items()):
        if git("cat-file", "-e", f"{commit}^{{commit}}").returncode != 0:
            problems.append(f"produced_at: {commit} is not a commit in this repository")
            continue
        if git("merge-base", "--is-ancestor", commit, "HEAD").returncode != 0:
            problems.append(f"produced_at: {commit} is not an ancestor of HEAD")
            continue
        blobs = git_blobs(commit, [record["path"] for record in records])
        for record in records:
            blob = blobs.get(record["path"])
            if blob is None:
                problems.append(f"produced_at: {record['path']} is absent from {commit}")
            elif digest_bytes(blob) != record["sha256"]:
                problems.append(
                    f"produced_at: {record['path']} at {commit} is not the recorded bytes"
                )
    return problems


def check_artifact_scope(recorded: list[str], excludes: frozenset[str]) -> list[str]:
    actual = [
        path
        for path in expand(list(ARTIFACT_SCOPE), excludes)
        if not Path(path).name.startswith(EXCLUDED_ARTIFACT_PREFIXES)
    ]
    if recorded == actual:
        return []
    missing = sorted(set(actual) - set(recorded))
    extra = sorted(set(recorded) - set(actual))
    return [f"artifact: scope mismatch; missing={missing}, extra={extra}"]


def validate(manifest: dict) -> list[str]:
    """Every check a manifest must pass to describe this tree exactly.

    The manifest's own policy fields, its generation (clean, an ancestor of
    HEAD), every recorded digest against the tree and against the generating
    commit, every artifact's producing commit, live scope patterns, scope
    equality in both directions, and the snapshot digest.
    """
    problems = manifest_rule_problems(manifest)
    if problems:
        return problems

    problems = check_generation(manifest)
    problems += check_group("source", manifest["source_files"], canonical_text=True)
    problems += check_group("artifact", manifest["artifacts"])
    problems += check_produced_at(manifest["artifacts"])
    recorded_head = manifest["generated_at_head"]
    if git("cat-file", "-e", f"{recorded_head}^{{commit}}").returncode == 0:
        problems += check_committed_group(
            "source",
            manifest["source_files"],
            recorded_head,
            canonical_text=True,
        )
        problems += check_committed_group(
            "artifact", manifest["artifacts"], recorded_head
        )

    excludes = frozenset(EXCLUDED_DIR_NAMES)
    problems += check_scope_is_live("source", list(SOURCE_SCOPE), excludes)
    problems += check_scope_is_live("artifact", list(ARTIFACT_SCOPE), excludes)

    recorded_sources = [item["path"] for item in manifest["source_files"]]
    actual_sources = expand(list(SOURCE_SCOPE), excludes)
    if recorded_sources != actual_sources:
        missing = sorted(set(actual_sources) - set(recorded_sources))
        extra = sorted(set(recorded_sources) - set(actual_sources))
        problems.append(
            f"source: scope mismatch; missing={missing}, extra={extra}"
        )

    problems += check_artifact_scope(
        [item["path"] for item in manifest["artifacts"]], excludes
    )

    snapshot = snapshot_digest(manifest["source_files"])
    if snapshot != manifest["source_snapshot_sha256"]:
        problems.append(
            "snapshot: DIGEST source_snapshot_sha256\n"
            f"    recorded {manifest['source_snapshot_sha256']}\n"
            f"    actual   {snapshot}"
        )
    return problems


def validate_committed_evidence(manifest: dict) -> list[str]:
    """What a pull request must keep true of the committed manifest.

    Its policy fields and generation stay valid, and the frozen evidence it
    records (the artifacts) still matches the tree byte for byte, with the same
    artifact set. Source digests are left to the regenerated manifest: sources
    change in almost every pull request, and the committed record of them is
    rebound once per release by scripts/release.py.
    """
    problems = manifest_rule_problems(manifest)
    if problems:
        return problems
    problems = check_generation(manifest)
    problems += check_group("artifact", manifest["artifacts"])
    problems += check_produced_at(manifest["artifacts"])
    problems += check_artifact_scope(
        [item["path"] for item in manifest["artifacts"]],
        frozenset(EXCLUDED_DIR_NAMES),
    )
    if any(problem.startswith("artifact") for problem in problems):
        problems.append(
            "artifact: frozen evidence changed. Regenerating an artifact is a "
            "deliberate act: rebind the committed manifest in the same pull request "
            "with `python paper/src/make-provenance.py` on a clean checkout."
        )
    return problems


def regenerated_manifest() -> tuple[dict | None, str]:
    """Write a fresh manifest for this tree into a temporary file and read it."""
    with tempfile.TemporaryDirectory(prefix="sharpebench-provenance-") as raw:
        out = Path(raw) / "provenance.json"
        completed = subprocess.run(
            [sys.executable, str(Path(__file__).with_name("make-provenance.py")), "--out", str(out)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        if completed.returncode != 0 or not out.is_file():
            return None, (completed.stderr or completed.stdout).strip()
        return json.loads(out.read_text(encoding="utf-8")), completed.stdout.strip()


def lag(committed: dict, fresh: dict) -> str:
    """How far the committed source record trails the tree, for the log only."""
    before = {item["path"]: item["sha256"] for item in committed.get("source_files", [])}
    after = {item["path"]: item["sha256"] for item in fresh["source_files"]}
    changed = sum(1 for path in after if path in before and before[path] != after[path])
    added = len(set(after) - set(before))
    removed = len(set(before) - set(after))
    return (
        f"the committed manifest's source record trails this tree by {changed} changed, "
        f"{added} added and {removed} removed file(s); the release rebinds it"
    )


def report(problems: list[str], ok: str) -> int:
    if problems:
        print("\n".join(problems))
        print(f"\nFAIL: {len(problems)} provenance problem(s)")
        return 1
    print(ok)
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--tree",
        action="store_true",
        help=(
            "pull-request mode: regenerate the manifest for this tree in a temporary "
            "file and validate it, and require the committed manifest's frozen "
            "artifacts to match. Without it, the committed manifest must describe "
            "this tree exactly, which the release path requires."
        ),
    )
    args = parser.parse_args(argv)
    if not MANIFEST.is_file():
        print(f"missing manifest: {MANIFEST}", file=sys.stderr)
        return 2
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))

    if not args.tree:
        return report(
            validate(manifest),
            f"OK: {len(manifest['source_files'])} sources and "
            f"{len(manifest['artifacts'])} artifacts match the tree",
        )

    problems = [f"committed: {problem}" for problem in validate_committed_evidence(manifest)]
    fresh, log = regenerated_manifest()
    if fresh is None:
        problems.append(f"regenerated: make-provenance.py refused this tree: {log}")
        return report(problems, "")
    problems += [f"regenerated: {problem}" for problem in validate(fresh)]
    if not problems:
        print(lag(manifest, fresh))
    return report(
        problems,
        f"OK: a manifest regenerated from this tree validates "
        f"({len(fresh['source_files'])} sources, {len(fresh['artifacts'])} artifacts), "
        "and the committed manifest's frozen artifacts match",
    )


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
