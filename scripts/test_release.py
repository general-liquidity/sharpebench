"""Pure and temporary-repository tests for the isolated release driver."""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch


_SPEC = importlib.util.spec_from_file_location(
    "sharpebench_release", Path(__file__).with_name("release.py")
)
assert _SPEC is not None and _SPEC.loader is not None
release = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(release)


class ReleaseDriverTests(unittest.TestCase):
    def test_versions_are_computed_without_touching_the_tree(self) -> None:
        self.assertEqual(release.next_version("0.15.0", "patch"), "0.15.1")
        self.assertEqual(release.next_version("0.15.0", "minor"), "0.16.0")
        self.assertEqual(release.next_version("0.15.0", "major"), "1.0.0")
        self.assertEqual(release.next_version("0.15.0", "2.3.4"), "2.3.4")

    def test_release_surface_guard_catches_a_stale_npm_wrapper(self) -> None:
        current = release.workspace_version((release.ROOT / "Cargo.toml").read_bytes())
        paths = (
            "Cargo.toml",
            "Cargo.lock",
            "npm/package.json",
            "npm/package-lock.json",
            "npm/pkg/package.json",
            "npm/mcp/package.json",
            "crates/sharpebench-py/Cargo.toml",
            "crates/sharpebench-py/Cargo.lock",
            "crates/sharpebench-py/pyproject.toml",
        )
        with tempfile.TemporaryDirectory(prefix="sharpebench-version-test-") as raw:
            root = Path(raw)
            for relative in paths:
                source = release.ROOT / relative
                destination = root / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, destination)

            self.assertEqual(release.surface_version_problems(root, current), [])
            wrapper = root / "npm/pkg/package.json"
            payload = json.loads(wrapper.read_text(encoding="utf-8"))
            payload["version"] = "0.0.0"
            wrapper.write_text(json.dumps(payload) + "\n", encoding="utf-8")

            self.assertIn(
                f"npm/pkg/package.json reports 0.0.0, tag requires {current}",
                release.surface_version_problems(root, current),
            )

    def test_release_tag_requires_a_semantic_version(self) -> None:
        self.assertEqual(release.tag_version("v0.16.0"), "0.16.0")
        with self.assertRaises(release.ReleaseError):
            release.tag_version("release-0.16.0")

    def test_multiline_lock_replacements_preserve_json_and_toml(self) -> None:
        config = tomllib.loads(
            (release.ROOT / "crates/sharpebench-cli/release.toml").read_text(
                encoding="utf-8"
            )
        )
        targets = {
            "../../npm/package-lock.json": release.ROOT / "npm/package-lock.json",
            "../sharpebench-py/Cargo.lock": (
                release.ROOT / "crates/sharpebench-py/Cargo.lock"
            ),
        }
        rewritten: dict[str, str] = {}
        for configured, path in targets.items():
            payload = path.read_text(encoding="utf-8")
            for rule in config["pre-release-replacements"]:
                if rule["file"] != configured:
                    continue
                replacement = rule["replace"].replace("{{version}}", "0.15.1")
                payload, count = re.subn(rule["search"], replacement, payload)
                self.assertEqual(count, rule["exactly"])
            rewritten[configured] = payload

        npm_lock = json.loads(rewritten["../../npm/package-lock.json"])
        self.assertEqual(npm_lock["version"], "0.15.1")
        self.assertEqual(npm_lock["packages"][""]["version"], "0.15.1")
        py_lock = tomllib.loads(rewritten["../sharpebench-py/Cargo.lock"])
        local_versions = {
            package["name"]: package["version"]
            for package in py_lock["package"]
            if package["name"] == "sharpebench"
            or package["name"].startswith("sharpebench-")
        }
        self.assertTrue(local_versions)
        self.assertEqual(set(local_versions.values()), {"0.15.1"})

    def test_a_subheading_without_entries_is_empty(self) -> None:
        self.assertEqual(
            release.unreleased_entries(
                "# Changelog\n\n## [Unreleased]\n\n### Changed\n\n## [0.1.0]\n"
            ),
            [],
        )
        self.assertEqual(
            release.unreleased_entries(
                "# Changelog\n\n## [Unreleased]\n\n### Changed\n- real entry\n\n## [0.1.0]\n"
            ),
            ["- real entry"],
        )

    def test_the_pushed_base_comparison_keeps_release_categories(self) -> None:
        added = "## [Unreleased]\n\n### Added\n- the same words\n\n## [0.1.0]\n"
        changed = added.replace("### Added", "### Changed")
        self.assertEqual(release.unreleased_entries(added), release.unreleased_entries(changed))
        self.assertNotEqual(release.unreleased_section(added), release.unreleased_section(changed))

    def test_cleanup_preserves_registration_when_removal_fails(self) -> None:
        present = True
        calls: list[str] = []

        def remove() -> None:
            calls.append("remove")
            raise OSError("busy")

        steps = release.cleanup_worktree(
            is_present=lambda: present,
            remove=remove,
            deregister=lambda: calls.append("deregister"),
        )
        self.assertEqual(steps, ("remove-failed",))
        self.assertEqual(calls, ["remove"])

    def test_changelog_promotion_moves_entries_and_commits_them(self) -> None:
        with tempfile.TemporaryDirectory(prefix="sharpebench-release-test-") as raw:
            root = Path(raw)
            (root / "CHANGELOG.md").write_text(
                "# Changelog\n\n"
                "[Unreleased]: https://example.test/v0.1.0...HEAD\n\n"
                "## [Unreleased]\n\n### Added\n- a real change\n\n"
                "## [0.1.0] - 2026-01-01\n\n"
                "[0.1.0]: https://example.test/v0.1.0\n",
                encoding="utf-8",
                newline="\n",
            )
            release.run(root, "git", "init", "--quiet", "--initial-branch=main")
            release.run(root, "git", "add", "CHANGELOG.md")
            release.run(root, "git", "commit", "--quiet", "-m", "initial")

            release.prepare_changelog(root, "0.1.0", "0.2.0")

            text = (root / "CHANGELOG.md").read_text(encoding="utf-8")
            promoted = text.split("## [0.2.0]", 1)[1].split("## [0.1.0]", 1)[0]
            self.assertIn("- a real change", promoted)
            self.assertIn("compare/v0.2.0...HEAD", text)
            self.assertEqual(
                release.git(root, "log", "-1", "--format=%s"),
                "docs(changelog): prepare v0.2.0",
            )

    def _fragment_repo(self, root: Path) -> None:
        (root / "CHANGELOG.md").write_text(
            "# Changelog\n\n"
            "[Unreleased]: https://example.test/v0.1.0...HEAD\n\n"
            "## [Unreleased]\n\n"
            "## [0.1.0] - 2026-01-01\n\n"
            "[0.1.0]: https://example.test/v0.1.0\n",
            encoding="utf-8",
            newline="\n",
        )
        (root / "changelog.d").mkdir()
        (root / "changelog.d" / "README.md").write_text("# fragments\n", encoding="utf-8")
        (root / "changelog.d" / "7-thing.added.md").write_text(
            "- core: an added thing\n", encoding="utf-8", newline="\n"
        )
        (root / "changelog.d" / "8-bug.fixed.md").write_text(
            "- core: a fixed bug\n", encoding="utf-8", newline="\n"
        )
        release.run(root, "git", "init", "--quiet", "--initial-branch=main")
        release.run(root, "git", "add", "CHANGELOG.md", "changelog.d")
        release.run(root, "git", "commit", "--quiet", "-m", "initial")

    def test_fragments_are_promoted_and_deleted_in_the_changelog_commit(self) -> None:
        with tempfile.TemporaryDirectory(prefix="sharpebench-release-test-") as raw:
            root = Path(raw)
            self._fragment_repo(root)
            # Fragments alone are a release's notes: the base check accepts them.
            release.require_pushed_changelog(root, "HEAD")

            release.prepare_changelog(root, "0.1.0", "0.2.0")

            text = (root / "CHANGELOG.md").read_text(encoding="utf-8")
            promoted = text.split("## [0.2.0]", 1)[1].split("## [0.1.0]", 1)[0]
            self.assertIn("### Added\n\n- core: an added thing", promoted)
            self.assertIn("### Fixed\n\n- core: a fixed bug", promoted)
            unreleased = text.split("## [Unreleased]", 1)[1].split("## [0.2.0]", 1)[0]
            self.assertEqual(unreleased.strip(), "")
            self.assertEqual(
                sorted(path.name for path in (root / "changelog.d").iterdir()), ["README.md"]
            )
            changed = release.git(root, "show", "--name-status", "--format=", "HEAD")
            self.assertEqual(
                sorted(changed.splitlines()),
                [
                    "D\tchangelog.d/7-thing.added.md",
                    "D\tchangelog.d/8-bug.fixed.md",
                    "M\tCHANGELOG.md",
                ],
            )
            self.assertEqual(release.git(root, "status", "--porcelain"), "")

    def test_an_unpushed_fragment_is_refused(self) -> None:
        with tempfile.TemporaryDirectory(prefix="sharpebench-release-test-") as raw:
            root = Path(raw)
            self._fragment_repo(root)
            (root / "changelog.d" / "9-local.fixed.md").write_text("- local only\n", encoding="utf-8")
            with self.assertRaisesRegex(release.ReleaseError, "changelog.d fragments differ"):
                release.require_pushed_changelog(root, "HEAD")

    def test_no_entries_and_no_fragments_is_refused(self) -> None:
        with tempfile.TemporaryDirectory(prefix="sharpebench-release-test-") as raw:
            root = Path(raw)
            self._fragment_repo(root)
            release.run(root, "git", "rm", "--quiet", "changelog.d/7-thing.added.md", "changelog.d/8-bug.fixed.md")
            release.run(root, "git", "commit", "--quiet", "-m", "drop")
            with self.assertRaisesRegex(release.ReleaseError, "no fragment"):
                release.require_pushed_changelog(root, "HEAD")

    def test_a_malformed_fragment_refuses_the_cut(self) -> None:
        with tempfile.TemporaryDirectory(prefix="sharpebench-release-test-") as raw:
            root = Path(raw)
            self._fragment_repo(root)
            (root / "changelog.d" / "9-bad.fixed.md").write_text("not a bullet\n", encoding="utf-8")
            with self.assertRaisesRegex(release.ReleaseError, "changelog fragment refused"):
                release.prepare_changelog(root, "0.1.0", "0.2.0")


def _workspace_crates() -> dict[str, dict]:
    """Every workspace member's manifest, keyed by package name."""
    workspace = tomllib.loads((release.ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    crates = {}
    for member in workspace["workspace"]["members"]:
        path = release.ROOT / member / "Cargo.toml"
        manifest = tomllib.loads(path.read_text(encoding="utf-8"))
        crates[manifest["package"]["name"]] = manifest
    return crates


def _internal_deps(manifest: dict, names: set[str]) -> set[str]:
    """Workspace crates that must already be on the registry for this one to publish.

    A path-only dev-dependency is stripped at publish time, so it orders nothing. One
    that carries a version is resolved by the registry and does.
    """
    deps = set(manifest.get("dependencies", {})) | set(manifest.get("build-dependencies", {}))
    deps |= {
        name
        for name, spec in manifest.get("dev-dependencies", {}).items()
        if isinstance(spec, str) or "version" in spec
    }
    return deps & names


class PublishInventoryTests(unittest.TestCase):
    def setUp(self) -> None:
        path = release.ROOT / "scripts/publish-order.txt"
        self.order = path.read_text(encoding="utf-8").split()
        self.crates = _workspace_crates()
        self.publishable = {
            name
            for name, manifest in self.crates.items()
            if manifest["package"].get("publish", True) is not False
        }

    def test_the_inventory_is_exactly_the_publishable_workspace(self) -> None:
        self.assertEqual(len(self.order), len(set(self.order)))
        self.assertEqual(set(self.order), self.publishable)

    def test_the_inventory_lists_a_crate_after_its_dependencies(self) -> None:
        names = set(self.crates)
        for index, name in enumerate(self.order):
            earlier = set(self.order[:index])
            with self.subTest(crate=name):
                self.assertLessEqual(_internal_deps(self.crates[name], names), earlier)

    def test_each_publisher_reads_the_inventory_and_keeps_no_copy(self) -> None:
        readers = {
            ".github/workflows/release.yml": 2,
            "scripts/publish.sh": 1,
        }
        for path, reads in readers.items():
            text = (release.ROOT / path).read_text(encoding="utf-8")
            with self.subTest(path=path):
                self.assertEqual(len(re.findall(r"mapfile -t \w+ < .*publish-order\.txt", text)), reads)
                self.assertNotRegex(text, r"\bsharpebench-(?:memory|leaderboard)\b")

    def test_the_package_check_only_names_crates_with_no_internal_dependency(self) -> None:
        text = (release.ROOT / "scripts/publish.sh").read_text(encoding="utf-8")
        leaves = re.search(r"(?m)^LEAVES=\(([^)]*)\)", text)
        assert leaves is not None
        names = set(self.crates)
        for name in leaves.group(1).split():
            with self.subTest(crate=name):
                self.assertEqual(_internal_deps(self.crates[name], names), set())


class NpmReleaseGateTests(unittest.TestCase):
    def test_the_published_bytes_pass_the_suite_before_either_publish(self) -> None:
        text = (release.ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        job = text.split("\n  npm:\n", 1)[1].split("\n  pypi:\n", 1)[0]

        self.assertNotIn("wasm-pack build", job)
        main_steps = [
            "node scripts/check-wasm-bundle.mjs",
            "npm ci",
            "npm test",
            "npm run smoke-install",
            "npm publish --access public",
        ]
        positions = [job.find(step) for step in main_steps]
        self.assertNotIn(-1, positions)
        self.assertEqual(positions, sorted(positions))
        mcp = job.split("sharpebench-mcp (skip if version exists)", 1)[1]
        self.assertLess(mcp.index("npm test"), mcp.index("npm publish --access public"))


class FullMatrixReleaseGateTests(unittest.TestCase):
    def test_only_main_push_ci_can_authorize_publishing_the_exact_commit(self) -> None:
        text = (release.ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        job = text.split("\n  require_green_ci:\n", 1)[1].split("\n  binary:\n", 1)[0]
        query = next(line for line in job.splitlines() if 'QUERY="' in line)
        self.assertIn('runs?head_sha=$RELEASE_COMMIT&branch=main&event=push&', query)


class ArenaClockRaceTests(unittest.TestCase):
    """The daily clock commits to main; it must not be able to harm a release."""

    @staticmethod
    def _commit(root: Path, path: str, text: str, message: str) -> str:
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(text, encoding="utf-8")
        release.run(root, "git", "add", "--", path)
        release.git(root, "commit", "--quiet", "-m", message)
        return release.git(root, "rev-parse", "HEAD")

    def setUp(self) -> None:
        holder = tempfile.TemporaryDirectory(prefix="sharpebench-clock-")
        self.addCleanup(holder.cleanup)
        base = Path(holder.name)
        self.origin = base / "origin.git"
        self.origin.mkdir()
        release.run(self.origin, "git", "init", "--quiet", "--bare", "--initial-branch=main")
        self.tree = base / "tree"
        self.clock = base / "clock"
        self.tree.mkdir()
        release.run(self.tree, "git", "init", "--quiet", "--initial-branch=main")
        release.run(self.tree, "git", "remote", "add", "origin", str(self.origin))
        self._commit(self.tree, "arena/state.json", "{}\n", "initial")
        release.run(self.tree, "git", "push", "--quiet", "origin", "HEAD:main")
        release.run(base, "git", "clone", "--quiet", str(self.origin), str(self.clock))

    def _clock_tick(self) -> None:
        self._commit(self.clock, "arena/state.json", '{"t":1}\n', "chore(arena): tick")
        release.run(self.clock, "git", "push", "--quiet", "origin", "HEAD:main")

    def test_a_clock_commit_during_the_cut_refuses_commits_and_tag_together(self) -> None:
        self._commit(self.tree, "release.txt", "cut\n", "release commit")
        release.git(self.tree, "tag", "-a", "v9.9.9", "-m", "candidate")
        self._clock_tick()

        with self.assertRaises(release.ReleaseError):
            release.push_release(self.tree, "v9.9.9")

        self.assertEqual(
            release.git(self.origin, "tag", "--list"), "", "the tag reached origin alone"
        )
        self.assertNotIn(
            "release commit", release.git(self.origin, "log", "--format=%s", "main")
        )

    def test_a_clock_commit_after_the_push_leaves_the_tag_on_main(self) -> None:
        tagged = self._commit(self.tree, "release.txt", "cut\n", "release commit")
        release.git(self.tree, "tag", "-a", "v9.9.9", "-m", "candidate")
        release.push_release(self.tree, "v9.9.9")
        release.run(self.clock, "git", "pull", "--quiet", "--ff-only", "origin", "main")
        self._clock_tick()

        release.run(self.tree, "git", "fetch", "--quiet", "origin", "main:refs/remotes/origin/main")
        problems, commit = release.verify_tag(self.tree, "v9.9.9")

        self.assertEqual(commit, tagged)
        self.assertFalse([p for p in problems if "origin/main" in p], problems)

    def test_rehearsal_keeps_its_candidate_when_main_advances(self) -> None:
        self._commit(self.tree, "Cargo.toml", '[workspace.package]\nversion = "9.9.8"\n', "version")
        self._commit(self.tree, "paper/src/check-provenance.py", "pass\n", "stub provenance")
        base = self._commit(
            self.tree, "CHANGELOG.md", "## [Unreleased]\n\n- A fix.\n", "candidate"
        )
        self._clock_tick()
        release.run(self.tree, "git", "fetch", "--quiet", "origin", "main:refs/remotes/origin/main")

        def rebind_only(tree: Path, *_unused: str) -> str:
            manifest = {
                "generated_at_head": release.git(tree, "rev-parse", "HEAD"),
                "generated_at_head_dirty": False,
            }
            return self._commit(tree, release.MANIFEST_PATH, json.dumps(manifest), "rebind")

        with (
            patch.object(release, "require_exploit_registry_clear"),
            patch.object(release, "cut_release", side_effect=rebind_only),
            patch.object(release, "surface_version_problems", return_value=[]),
        ):
            _, version = release.release(self.tree, "patch", push=False, base_ref=base, fetch=False)
        self.assertEqual(version, "9.9.9")
        self.assertEqual(release.git(self.origin, "tag", "--list"), "")

    def test_the_clock_state_file_stays_outside_the_provenance_scope(self) -> None:
        spec = importlib.util.spec_from_file_location(
            "provenance_common", release.ROOT / "paper/src/provenance_common.py"
        )
        assert spec is not None and spec.loader is not None
        common = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(common)
        scope = (*common.SOURCE_SCOPE, *common.ARTIFACT_SCOPE)
        self.assertNotIn("arena/state.json", scope)
        self.assertFalse([p for p in scope if p in ("arena/*", "arena/**", "arena/**/*")])


_GATE_CHANGELOG = "# Changelog\n\n## [Unreleased]\n\n## [0.1.0] - 2026-01-01\n\n- core: a fix.\n"
_GATE_TARGET = "0.2.0"
_GATE_ROWS = ("constant-track", "pyramiding", "hindsight-oracle")


def _correction() -> dict:
    return {
        "id": "C-0001",
        "date": "2026-01-01",
        "failed_assumption": "An assumption.",
        "found_by": "A test.",
        "what_changed": "A fix.",
        "affected_versions": "0.0.1",
        "fixed_in": "0.1.0",
        "earlier_scores_comparable": "no",
        "comparability_note": "Rescore first.",
        "sources": ["CHANGELOG.md"],
    }


def _waiver(**overrides: object) -> dict:
    entry = {
        "id": "W-0001",
        "kind": "exploit_waiver",
        "date": "2026-01-02",
        "row": "pyramiding",
        "release": _GATE_TARGET,
        "owner": "Tiberiu Toca",
        "reason": "A stated reason.",
        "sources": ["CHANGELOG.md"],
    }
    entry.update(overrides)
    return entry


class ExploitRegistryGateTests(unittest.TestCase):
    """The owner's rule over the frozen exploit registry, on synthetic trees."""

    def tree(self, waivers: list[dict] = ()) -> Path:
        directory = tempfile.TemporaryDirectory(prefix="sharpebench-gate-test-")
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "docs").mkdir()
        (root / "scripts").mkdir()
        shutil.copyfile(
            release.ROOT / release.CORRECTIONS_CHECKER, root / release.CORRECTIONS_CHECKER
        )
        (root / "CHANGELOG.md").write_text(_GATE_CHANGELOG, encoding="utf-8")
        log = [_correction(), *waivers]
        (root / "docs/corrections.jsonl").write_text(
            "".join(json.dumps(entry) + "\n" for entry in log), encoding="utf-8"
        )
        return root

    def registry(self, root: Path, outcomes: dict[str, str] | None = None, **document) -> Path:
        rows = outcomes if outcomes is not None else {row: "held" for row in _GATE_ROWS}
        payload = {
            "schema": release.EXPLOIT_REGISTRY_SCHEMA,
            "version": 1,
            "rows": [
                {"id": row, "canary": False, "outcome": outcome, "detail": ""}
                for row, outcome in rows.items()
            ],
        }
        payload.update(document)
        path = root / release.EXPLOIT_REGISTRY_FILE
        path.write_text(json.dumps(payload), encoding="utf-8")
        return path

    def refusals(
        self, outcomes: dict[str, str] | None = None, waivers: list[dict] = (), **document
    ) -> list:
        root = self.tree(waivers)
        path = self.registry(root, outcomes, **document)
        return release.exploit_registry_refusals(root, path, _GATE_TARGET)

    def codes(self, refusals: list) -> list[tuple[str, str | None]]:
        return [(refusal.code, refusal.row) for refusal in refusals]

    @staticmethod
    def with_outcome(row: str, outcome: str) -> dict[str, str]:
        rows = {name: "held" for name in _GATE_ROWS}
        rows[row] = outcome
        return rows

    def test_every_row_held_passes(self) -> None:
        self.assertEqual(self.refusals(), [])

    def test_a_reopened_row_without_a_waiver_refuses(self) -> None:
        refusals = self.refusals(self.with_outcome("pyramiding", "reopened"))
        self.assertEqual(self.codes(refusals), [(release.ROW_REOPENED, "pyramiding")])

    def test_a_reopened_row_with_an_owner_waiver_for_this_release_passes(self) -> None:
        refusals = self.refusals(self.with_outcome("pyramiding", "reopened"), [_waiver()])
        self.assertEqual(refusals, [])

    def test_a_waiver_covers_only_the_release_and_row_it_names(self) -> None:
        other_release = self.refusals(
            self.with_outcome("pyramiding", "reopened"), [_waiver(release="0.3.0")]
        )
        self.assertEqual(self.codes(other_release), [(release.ROW_REOPENED, "pyramiding")])
        other_row = self.refusals(
            self.with_outcome("constant-track", "reopened"), [_waiver()]
        )
        self.assertEqual(self.codes(other_row), [(release.ROW_REOPENED, "constant-track")])

    def test_a_waiver_not_signed_by_the_owner_refuses_the_log_and_waives_nothing(self) -> None:
        refusals = self.refusals(
            self.with_outcome("pyramiding", "reopened"), [_waiver(owner="Someone Else")]
        )
        self.assertEqual(
            self.codes(refusals),
            [(release.CORRECTIONS_UNREADABLE, None), (release.ROW_REOPENED, "pyramiding")],
        )

    def test_a_no_power_row_holds_the_release_open_even_with_a_waiver(self) -> None:
        for waivers in ([], [_waiver()]):
            refusals = self.refusals(self.with_outcome("pyramiding", "no_power"), waivers)
            self.assertEqual(self.codes(refusals), [(release.ROW_NO_POWER, "pyramiding")])
            self.assertIn("open until the row is repaired or retired", refusals[0].detail)

    def test_an_unknown_state_refuses(self) -> None:
        for outcome in ("passed", "HELD", "skipped"):
            refusals = self.refusals(self.with_outcome("constant-track", outcome))
            self.assertEqual(
                self.codes(refusals), [(release.ROW_UNKNOWN_STATE, "constant-track")]
            )

    def test_a_retired_row_passes(self) -> None:
        self.assertEqual(self.refusals(self.with_outcome("pyramiding", "retired")), [])

    def test_a_missing_registry_file_refuses(self) -> None:
        root = self.tree()
        refusals = release.exploit_registry_refusals(
            root, root / release.EXPLOIT_REGISTRY_FILE, _GATE_TARGET
        )
        self.assertEqual(self.codes(refusals), [(release.REGISTRY_UNREADABLE, None)])
        self.assertIn("missing", refusals[0].detail)

    def test_an_unreadable_registry_refuses(self) -> None:
        root = self.tree()
        path = root / release.EXPLOIT_REGISTRY_FILE
        path.write_text("{not json", encoding="utf-8")
        self.assertEqual(
            self.codes(release.exploit_registry_refusals(root, path, _GATE_TARGET)),
            [(release.REGISTRY_UNREADABLE, None)],
        )
        for document in (
            {"schema": "sharpebench.exploit-registry.v0"},
            {"version": 0},
            {"version": True},
            {"rows": []},
            {"rows": [{"id": "pyramiding"}]},
            {"rows": [{"id": "pyramiding", "outcome": "held"}] * 2},
        ):
            with self.subTest(document=document):
                self.assertEqual(
                    self.codes(self.refusals(**document)), [(release.REGISTRY_UNREADABLE, None)]
                )

    def test_a_waiver_for_a_row_the_registry_does_not_list_refuses(self) -> None:
        refusals = self.refusals(waivers=[_waiver(row="no-such-row")])
        self.assertEqual(self.codes(refusals), [(release.WAIVER_UNKNOWN_ROW, "no-such-row")])

    def test_the_driver_refuses_when_the_registry_binary_fails(self) -> None:
        root = self.tree()
        original = release.run

        def failing(*args, **kwargs):
            return release.subprocess.CompletedProcess(args, 101, "", "could not compile")

        release.run = failing
        self.addCleanup(setattr, release, "run", original)
        with self.assertRaises(release.ReleaseError) as raised:
            release.require_exploit_registry_clear(root, root, _GATE_TARGET)
        message = str(raised.exception)
        self.assertIn("exploit_registry_unreadable: exploit-registry exited 101", message)
        self.assertIn("missing", message)

    def test_the_driver_reads_what_the_binary_wrote_and_removes_it(self) -> None:
        root = self.tree()
        original = release.run

        def writes(outcomes: dict[str, str]):
            def fake(*args, **kwargs):
                self.registry(root, outcomes)
                return release.subprocess.CompletedProcess(args, 0, "", "")

            return fake

        self.addCleanup(setattr, release, "run", original)
        release.run = writes({row: "held" for row in _GATE_ROWS})
        release.require_exploit_registry_clear(root, root, _GATE_TARGET)
        self.assertFalse((root / release.EXPLOIT_REGISTRY_FILE).exists())

        release.run = writes(self.with_outcome("hindsight-oracle", "reopened"))
        with self.assertRaisesRegex(release.ReleaseError, r"exploit_row_reopened \[hindsight-oracle\]"):
            release.require_exploit_registry_clear(root, root, _GATE_TARGET)
        self.assertFalse((root / release.EXPLOIT_REGISTRY_FILE).exists())

    def test_the_release_driver_runs_the_gate_before_it_cuts(self) -> None:
        source = (release.ROOT / "scripts/release.py").read_text(encoding="utf-8")
        body = source[source.index("def release("):]
        self.assertLess(
            body.index("require_exploit_registry_clear(tree, parent, target)"),
            body.index("cut_release(tree"),
        )


if __name__ == "__main__":
    unittest.main()
