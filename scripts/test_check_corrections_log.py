#!/usr/bin/env python3
"""Tests for scripts/check-corrections-log.py.

Each rule fails on a minimal tree built in a temporary directory, and the last
test runs the checker over the committed log.
"""

from __future__ import annotations

import importlib.util
import json
import pathlib
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]


def load_checker():
    spec = importlib.util.spec_from_file_location(
        "check_corrections_log", ROOT / "scripts" / "check-corrections-log.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CHECK = load_checker()

CHANGELOG = """# Changelog

## [Unreleased]

## [0.2.0] - 2026-02-01

### Breaking (scoring)

- core: a refusal that used to score.

## [0.1.0] - 2026-01-01

### Fixed

- core: something else.
"""


def entry(**overrides):
    base = {
        "id": "C-0001",
        "date": "2026-02-01",
        "failed_assumption": "An assumption.",
        "found_by": "A test.",
        "what_changed": "A fix.",
        "affected_versions": "0.1.0",
        "fixed_in": "0.2.0",
        "earlier_scores_comparable": "no",
        "comparability_note": "Rescore first.",
        "sources": ["CHANGELOG.md"],
    }
    base.update(overrides)
    return base


class LogTree(unittest.TestCase):
    """Builds a minimal tree; holds no tests of its own."""

    def tree(self, entries, changelog=CHANGELOG, raw=None):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = pathlib.Path(directory.name)
        (root / "docs").mkdir()
        (root / "CHANGELOG.md").write_text(changelog, encoding="utf-8")
        if entries is not None or raw is not None:
            text = raw if raw is not None else "".join(json.dumps(e) + "\n" for e in entries)
            (root / "docs" / "corrections.jsonl").write_text(text, encoding="utf-8")
        return root

    def problems(self, entries, **kwargs):
        return CHECK.check(self.tree(entries, **kwargs))

    def assert_one(self, problems, fragment):
        self.assertTrue(
            any(fragment in problem for problem in problems),
            f"no problem mentions {fragment!r}: {problems}",
        )


class CorrectionsLog(LogTree):
    def test_a_complete_log_is_consistent(self):
        self.assertEqual(self.problems([entry()]), [])

    def test_a_missing_log_fails(self):
        self.assert_one(self.problems(None), "is missing")

    def test_an_empty_log_fails_instead_of_passing(self):
        self.assert_one(self.problems([]), "has no entries")
        self.assert_one(self.problems(None, raw="\n\n"), "has no entries")

    def test_a_line_that_is_not_json_fails(self):
        self.assert_one(self.problems(None, raw="{not json\n"), "not valid JSON")

    def test_a_line_that_is_not_an_object_fails(self):
        self.assert_one(self.problems(None, raw="[1, 2]\n"), "not a JSON object")

    def test_each_required_field_is_required(self):
        for field in CHECK.STRING_FIELDS:
            with self.subTest(field=field):
                broken = entry()
                del broken[field]
                self.assert_one(self.problems([broken]), f"{field} is missing or empty")
                self.assert_one(
                    self.problems([entry(**{field: "  "})]), f"{field} is missing or empty"
                )
                self.assert_one(
                    self.problems([entry(**{field: 3})]), f"{field} is missing or empty"
                )

    def test_an_unknown_field_fails(self):
        self.assert_one(self.problems([entry(severity="high")]), "unknown field 'severity'")

    def test_comparability_takes_three_values_only(self):
        for value in CHECK.COMPARABLE:
            self.assertEqual(self.problems([entry(earlier_scores_comparable=value)]), [])
        self.assert_one(
            self.problems([entry(earlier_scores_comparable="mostly")]),
            "earlier_scores_comparable is 'mostly'",
        )

    def test_a_date_must_be_a_real_calendar_date(self):
        self.assert_one(self.problems([entry(date="1 Feb 2026")]), "is not YYYY-MM-DD")
        self.assert_one(self.problems([entry(date="2026-02-30")]), "is not a calendar date")

    def test_ids_are_well_formed_unique_and_ascending(self):
        self.assert_one(self.problems([entry(id="C-1")]), "is not C- and four digits")
        self.assert_one(self.problems([entry(), entry()]), "is repeated")
        self.assert_one(
            self.problems([entry(id="C-0002"), entry(id="C-0001")]),
            "is not above the one before it",
        )

    def test_fixed_in_names_a_changelog_release_or_unreleased(self):
        self.assert_one(self.problems([entry(fixed_in="9.9.9")]), "has no heading")
        log = [entry(), entry(id="C-0002", fixed_in="unreleased")]
        self.assertEqual(self.problems(log), [])

    def test_a_source_must_exist_inside_the_repository(self):
        self.assert_one(self.problems([entry(sources=[])]), "sources is missing or empty")
        self.assert_one(self.problems([entry(sources=["docs/absent.md"])]), "does not exist")
        self.assert_one(
            self.problems([entry(sources=["../CHANGELOG.md"])]),
            "is not a path inside the repository",
        )
        self.assert_one(self.problems([entry(sources=[7])]), "a source is not a path")

    def test_a_scoring_breaking_release_needs_an_entry(self):
        self.assert_one(
            self.problems([entry(fixed_in="0.1.0")]),
            "release 0.2.0 has a 'Breaking (scoring)' section",
        )

    def test_a_release_without_a_scoring_section_needs_none(self):
        versions, scoring = CHECK.changelog_releases(CHANGELOG)
        self.assertEqual(versions, {"Unreleased", "0.2.0", "0.1.0"})
        self.assertEqual(scoring, {"0.2.0"})

    def test_the_committed_log_is_consistent(self):
        self.assertEqual(CHECK.check(ROOT), [])


def waiver(**overrides):
    base = {
        "id": "W-0001",
        "kind": "exploit_waiver",
        "date": "2026-02-02",
        "row": "pyramiding",
        "release": "0.3.0",
        "owner": CHECK.OWNER,
        "reason": "A stated reason.",
        "sources": ["CHANGELOG.md"],
    }
    base.update(overrides)
    return base


class ExploitWaivers(LogTree):
    def test_a_complete_waiver_is_consistent_and_returned(self):
        root = self.tree([entry(), waiver()])
        self.assertEqual(CHECK.check(root), [])
        self.assertEqual(CHECK.waivers(root), [waiver()])

    def test_each_waiver_field_is_required(self):
        for field in CHECK.WAIVER_STRING_FIELDS:
            if field == "kind":
                continue
            broken = waiver()
            del broken[field]
            self.assert_one(self.problems([entry(), broken]), f"{field} is missing or empty")

    def test_a_waiver_takes_no_correction_field(self):
        self.assert_one(
            self.problems([entry(), waiver(fixed_in="0.2.0")]), "unknown field 'fixed_in'"
        )

    def test_the_owner_must_be_the_governance_owner(self):
        self.assert_one(
            self.problems([entry(), waiver(owner="Someone Else")]),
            "is not the owner named in docs/GOVERNANCE.md",
        )

    def test_the_named_owner_is_the_one_governance_names(self):
        governance = " ".join(
            (ROOT / "docs" / "GOVERNANCE.md").read_text(encoding="utf-8").split()
        )
        self.assertIn(f"The responsible person is the paper's author, {CHECK.OWNER},", governance)

    def test_a_waiver_names_one_release_version(self):
        self.assert_one(
            self.problems([entry(), waiver(release="next")]), "is not a version such as"
        )

    def test_waiver_ids_form_their_own_ascending_series(self):
        log = [entry(), waiver(id="W-0002"), entry(id="C-0002"), waiver(id="W-0001")]
        self.assert_one(self.problems(log), "id 'W-0001' is not above the one before it")
        self.assert_one(self.problems([entry(), waiver(id="C-0009")]), "is not W- and four digits")

    def test_a_log_of_waivers_alone_still_has_no_entries(self):
        self.assert_one(self.problems([waiver()]), "has no entries")


if __name__ == "__main__":
    unittest.main()
