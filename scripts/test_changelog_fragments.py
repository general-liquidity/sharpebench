"""Tests for changelog fragment parsing and assembly."""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path


_SPEC = importlib.util.spec_from_file_location(
    "sharpebench_changelog_fragments", Path(__file__).with_name("changelog_fragments.py")
)
assert _SPEC is not None and _SPEC.loader is not None
fragments = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(fragments)


CHANGELOG = (
    "# Changelog\n\n"
    "[Unreleased]: https://example.test/v0.1.0...HEAD\n\n"
    "## [Unreleased]\n\n"
    "### Fixed\n\n"
    "- core: an existing fix.\n\n"
    "## [0.1.0] - 2026-01-01\n\n"
    "### Added\n\n"
    "- core: released.\n\n"
    "[0.1.0]: https://example.test/v0.1.0\n"
)


class ParseTests(unittest.TestCase):
    def test_a_bullet_fragment_parses_to_its_heading(self) -> None:
        self.assertEqual(
            fragments.parse("212-case-retirement.added.md", "- harness: a thing.\n"),
            ("Added", ["- harness: a thing."]),
        )

    def test_continuation_lines_and_several_bullets_are_kept(self) -> None:
        heading, lines = fragments.parse(
            "ci-fast.documentation.md", "- one\n  wrapped\n- two\n"
        )
        self.assertEqual((heading, lines), ("Documentation", ["- one", "  wrapped", "- two"]))

    def test_every_documented_section_parses(self) -> None:
        for key, heading in fragments.SECTIONS.items():
            with self.subTest(key=key):
                self.assertEqual(fragments.parse(f"1.{key}.md", "- x\n")[0], heading)

    def test_bad_names_and_bodies_are_refused(self) -> None:
        cases = {
            ("212.unknown.md", "- x\n"): "section one of",
            ("212.added.txt", "- x\n"): "name must be",
            ("Upper.added.md", "- x\n"): "name must be",
            ("212.added.md", "\n\n"): "empty fragment",
            ("212.added.md", "prose, not a bullet\n"): "'- ' bullet",
            ("212.added.md", "- x\n### Added\n"): "no headings",
            ("212.added.md", "- x\n[0.1.0]: https://x.test\n"): "no link definitions",
            ("212.added.md", "- a — b\n"): "em dashes",
        }
        for (name, text), message in cases.items():
            with self.subTest(name=name, text=text):
                with self.assertRaisesRegex(fragments.FragmentError, message):
                    fragments.parse(name, text)

    def test_the_directory_readme_is_not_a_fragment(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            (root / "changelog.d").mkdir()
            (root / "changelog.d" / "README.md").write_text("# not a fragment\n", encoding="utf-8")
            (root / "changelog.d" / "9.fixed.md").write_text("- a fix\n", encoding="utf-8")
            (root / "changelog.d" / "bad.md").write_text("- x\n", encoding="utf-8")
            self.assertEqual(
                [path.name for path in fragments.fragment_paths(root)], ["9.fixed.md", "bad.md"]
            )
            found = fragments.problems(root)
            self.assertEqual(len(found), 1)
            self.assertIn("bad.md", found[0])


class AssembleTests(unittest.TestCase):
    def test_no_fragments_leaves_the_changelog_byte_identical(self) -> None:
        self.assertEqual(fragments.assemble(CHANGELOG, []), CHANGELOG)

    def test_fragments_join_existing_sections_and_open_missing_ones_in_order(self) -> None:
        text = fragments.assemble(
            CHANGELOG,
            [
                ("10.tests.md", "Tests", ["- a test"]),
                ("11.fixed.md", "Fixed", ["- a second fix"]),
                ("12.added.md", "Added", ["- an addition"]),
            ],
        )
        unreleased = text.split("## [Unreleased]\n", 1)[1].split("## [0.1.0]", 1)[0]
        self.assertEqual(
            unreleased,
            "\n### Fixed\n\n- core: an existing fix.\n- a second fix\n\n"
            "### Added\n\n- an addition\n\n### Tests\n\n- a test\n\n",
        )
        released = CHANGELOG.split("## [0.1.0]", 1)[1]
        self.assertEqual(text.split("## [0.1.0]", 1)[1], released)

    def test_an_empty_unreleased_section_takes_the_fragments(self) -> None:
        empty = CHANGELOG.replace("### Fixed\n\n- core: an existing fix.\n\n", "")
        text = fragments.assemble(empty, [("1.changed.md", "Changed", ["- moved"])])
        self.assertIn("## [Unreleased]\n\n### Changed\n\n- moved\n\n## [0.1.0]", text)

    def test_a_changelog_without_one_unreleased_heading_is_refused(self) -> None:
        with self.assertRaisesRegex(fragments.FragmentError, "exactly one Unreleased"):
            fragments.assemble("# Changelog\n", [("1.added.md", "Added", ["- x"])])


class RepositoryTests(unittest.TestCase):
    def test_the_committed_fragments_parse(self) -> None:
        root = Path(__file__).resolve().parents[1]
        self.assertEqual(fragments.problems(root), [])


if __name__ == "__main__":
    unittest.main()
