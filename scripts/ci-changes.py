"""Decide which CI legs a pull request needs from the files it changes.

Printed and written to $GITHUB_OUTPUT as `key=true|false`:

- `code`: anything other than documentation changed, so the Rust, Python, Lean
  and packaging jobs run. A documentation-only pull request skips them and
  still runs the docs build and the repository lints.
- `mutation`: Rust source in one of the four crates cargo-mutants covers
  changed. `cargo mutants --in-diff` has nothing to mutate otherwise.

Fails open towards running: an event other than `pull_request`, a diff Git
cannot produce, or an empty diff all answer `true` for every key, so push,
schedule and manual runs always run everything.

Documentation means a Markdown file outside crates/ and npm/, anything under
docs/book/, and changelog.d fragments, except the files in READ_BY_TESTS: a
test, the release driver or a packaged artifact reads those, so a change to
one is a code change.

    python scripts/ci-changes.py --event pull_request   # diffs HEAD^1..HEAD
    python scripts/ci-changes.py --self-test
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
# Markdown that code reads. Rust tests include or open these (the guard test
# below rescans the crates for new ones); the release driver rewrites
# CHANGELOG.md.
READ_BY_TESTS = frozenset(
    {
        "README.md",
        "CHANGELOG.md",
        "docs/CORRECTIONS.md",
        "docs/GOVERNANCE.md",
        "docs/book/src/methodology-pass-k.md",
        "docs/book/src/model-gateway.md",
    }
)
CODE_ROOTS = ("crates/", "npm/")
MUTATED_CRATES = (
    "crates/sharpebench-core/",
    "crates/sharpebench-stats/",
    "crates/sharpebench-protocol/",
    "crates/sharpebench-attest/",
)


def is_documentation(path: str) -> bool:
    if path in READ_BY_TESTS:
        return False
    if path.startswith("changelog.d/") or path.startswith("docs/book/"):
        return True
    return path.endswith(".md") and not path.startswith(CODE_ROOTS)


def is_mutation_target(path: str) -> bool:
    return path.endswith(".rs") and path.startswith(MUTATED_CRATES)


def decide(paths: list[str] | None) -> dict[str, bool]:
    """The legs to run for these changed paths; None means unknown, so all."""
    if not paths:
        return {"code": True, "mutation": True}
    return {
        "code": not all(is_documentation(path) for path in paths),
        "mutation": any(is_mutation_target(path) for path in paths),
    }


def changed_paths(event: str) -> list[str] | None:
    """Files the pull request changes, or None when that is not knowable here.

    On `pull_request` the checkout is GitHub's merge commit, whose first parent
    is the base branch tip, so HEAD^1..HEAD is exactly what merging would add.
    """
    if event != "pull_request":
        return None
    completed = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", "HEAD^1", "HEAD"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        print(f"git diff failed, running everything: {completed.stderr.strip()}")
        return None
    return [line for line in completed.stdout.splitlines() if line]


class DecideTests(unittest.TestCase):
    def test_unknown_or_empty_changes_run_everything(self) -> None:
        self.assertEqual(decide(None), {"code": True, "mutation": True})
        self.assertEqual(decide([]), {"code": True, "mutation": True})

    def test_documentation_only(self) -> None:
        for paths in (
            ["docs/PLAN.md"],
            ["docs/book/src/intro.md", "docs/book/book.toml"],
            ["changelog.d/212-x.added.md", "RELEASING.md", "CONTRIBUTING.md"],
            ["arena/README.md", "paper/PLAN.md"],
        ):
            with self.subTest(paths=paths):
                self.assertEqual(decide(paths), {"code": False, "mutation": False})

    def test_markdown_that_code_reads_is_code(self) -> None:
        for path in sorted(READ_BY_TESTS):
            with self.subTest(path=path):
                self.assertTrue(decide([path])["code"])

    def test_anything_else_is_code(self) -> None:
        for path in (
            "crates/sharpebench-cli/README.md",
            "npm/README.md",
            "docs/studies/joint-gate/campaign.json",
            "docs/evidence-drift.json",
            "paper/sections/08-reproducibility.tex",
            ".github/workflows/ci.yml",
            "scripts/release.py",
            "Cargo.lock",
        ):
            with self.subTest(path=path):
                self.assertTrue(decide(["docs/PLAN.md", path])["code"])

    def test_mutation_follows_rust_in_the_four_pure_crates(self) -> None:
        self.assertTrue(decide(["crates/sharpebench-stats/src/lib.rs"])["mutation"])
        self.assertTrue(decide(["crates/sharpebench-attest/tests/x.rs"])["mutation"])
        self.assertFalse(decide(["crates/sharpebench-harness/src/lib.rs"])["mutation"])
        self.assertFalse(decide(["crates/sharpebench-core/Cargo.toml"])["mutation"])

    def test_every_markdown_file_rust_code_names_is_read_by_tests(self) -> None:
        # A Rust test that opens or includes a Markdown file makes that file
        # code. This rescans the crates so a new one cannot be missed here.
        named = re.compile(
            r"\"(?:[^\"]*/)?((?:docs/[\w./-]+|README|CHANGELOG|CONTRIBUTING|RELEASING)\.md)\""
        )
        found: set[str] = set()
        for source in (ROOT / "crates").rglob("*.rs"):
            if "target" in source.parts:
                continue
            for match in named.finditer(source.read_text(encoding="utf-8")):
                path = match.group(1)
                if path.startswith("docs/") or "/" not in path:
                    found.add(path)
        self.assertTrue(found)
        self.assertEqual(sorted(found - READ_BY_TESTS), [])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--event", default=os.environ.get("GITHUB_EVENT_NAME", ""))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        unittest.main(argv=[sys.argv[0]])
    paths = changed_paths(args.event)
    legs = decide(paths)
    print(
        f"event {args.event or 'unknown'}: "
        + ("every leg runs" if paths is None else f"{len(paths)} changed file(s)")
    )
    lines = [f"{key}={'true' if value else 'false'}" for key, value in legs.items()]
    print("\n".join(lines))
    output = os.environ.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8", newline="\n") as handle:
            handle.write("\n".join(lines) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
