"""Changelog fragments: one file per change in changelog.d/, assembled at release.

Every pull request used to edit the `[Unreleased]` section of CHANGELOG.md, so
any two open pull requests conflicted there and each merge forced the next one
to merge main and rerun CI. A pull request now adds its own file instead:

    changelog.d/<name>.<section>.md

`<name>` is the PR number or branch slug (lowercase letters, digits, `.`, `_`
and `-`), and `<section>` is one of the keys of SECTIONS. The body is one or
more Markdown bullets, written exactly as they would read in CHANGELOG.md. The
release driver (scripts/release.py) folds every fragment into `[Unreleased]`,
deletes the files, and commits both in its changelog commit, before it promotes
`[Unreleased]` to the new version.

    python scripts/changelog_fragments.py check     # every fragment parses
    python scripts/changelog_fragments.py preview   # the assembled [Unreleased]
"""

from __future__ import annotations

import re
import sys
from pathlib import Path


DIRECTORY = "changelog.d"
README = "README.md"
# File suffix -> CHANGELOG heading, in the order headings appear in a release.
SECTIONS = {
    "breaking-scoring": "Breaking (scoring)",
    "breaking": "Breaking",
    "security": "Security",
    "added": "Added",
    "changed": "Changed",
    "fixed": "Fixed",
    "documentation": "Documentation",
    "tests": "Tests",
}
NAME = re.compile(
    r"^(?P<name>[a-z0-9][a-z0-9._-]*)\.(?P<section>" + "|".join(SECTIONS) + r")\.md$"
)
UNRELEASED = "## [Unreleased]\n"


class FragmentError(ValueError):
    """A fragment or the changelog it is folded into cannot be read as written."""


def fragment_paths(root: Path) -> list[Path]:
    """Every fragment file, sorted by name, without the directory's README."""
    directory = root / DIRECTORY
    if not directory.is_dir():
        return []
    return sorted(
        (path for path in directory.iterdir() if path.is_file() and path.name != README),
        key=lambda path: path.name,
    )


def parse(name: str, text: str) -> tuple[str, list[str]]:
    """Return (CHANGELOG heading, bullet lines) for one fragment, or refuse it."""
    match = NAME.fullmatch(name)
    if match is None:
        raise FragmentError(
            f"{DIRECTORY}/{name}: name must be <pr-or-branch>.<section>.md with "
            f"section one of {', '.join(SECTIONS)}"
        )
    lines = text.replace("\r\n", "\n").strip("\n").splitlines()
    if not any(line.strip() for line in lines):
        raise FragmentError(f"{DIRECTORY}/{name}: empty fragment")
    if not lines[0].startswith("- "):
        raise FragmentError(f"{DIRECTORY}/{name}: must start with a '- ' bullet")
    for number, line in enumerate(lines, 1):
        if line.lstrip().startswith("#"):
            raise FragmentError(
                f"{DIRECTORY}/{name}:{number}: no headings; the file name sets the section"
            )
        if re.match(r"^\[[^\]]+\]: \S", line):
            raise FragmentError(
                f"{DIRECTORY}/{name}:{number}: no link definitions; the release adds them"
            )
        if "—" in line:
            raise FragmentError(f"{DIRECTORY}/{name}:{number}: no em dashes in Markdown")
    return SECTIONS[match.group("section")], lines


def read_fragments(root: Path) -> list[tuple[str, str, list[str]]]:
    """(file name, heading, bullet lines) for every fragment, or refuse the set."""
    fragments = []
    for path in fragment_paths(root):
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError as error:
            raise FragmentError(f"{DIRECTORY}/{path.name}: not UTF-8: {error}") from error
        heading, lines = parse(path.name, text)
        fragments.append((path.name, heading, lines))
    return fragments


def problems(root: Path) -> list[str]:
    """Every fragment that does not parse, one message each."""
    found = []
    for path in fragment_paths(root):
        try:
            parse(path.name, path.read_text(encoding="utf-8"))
        except (FragmentError, UnicodeDecodeError) as error:
            found.append(str(error))
    return found


def assemble(changelog: str, fragments: list[tuple[str, str, list[str]]]) -> str:
    """Fold fragments into the `[Unreleased]` section of `changelog`.

    Entries already in `[Unreleased]` stay first. A fragment joins the end of
    its section's existing `### heading` there, or opens that heading after the
    section's other headings when it is absent. Fragments enter in file-name
    order, so the result depends only on the files, not on when they merged.
    """
    if changelog.count(UNRELEASED) != 1:
        raise FragmentError("CHANGELOG.md must contain exactly one Unreleased heading")
    if not fragments:
        return changelog
    before, rest = changelog.split(UNRELEASED, 1)
    end = rest.find("\n## [")
    body, after = (rest, "") if end < 0 else (rest[: end + 1], rest[end + 1 :])

    # Split the Unreleased body into its preamble and its `### ` subsections.
    blocks: list[tuple[str | None, list[str]]] = [(None, [])]
    for line in body.strip("\n").splitlines():
        if line.startswith("### "):
            blocks.append((line[4:].strip(), []))
        else:
            blocks[-1][1].append(line)

    by_heading: dict[str, list[str]] = {}
    for _, heading, lines in fragments:
        by_heading.setdefault(heading, []).extend(lines)
    present = {heading for heading, _ in blocks if heading is not None}
    for heading, lines in blocks:
        if heading in by_heading:
            while lines and not lines[-1].strip():
                lines.pop()
            lines.extend(by_heading[heading])
    for heading in SECTIONS.values():
        if heading in by_heading and heading not in present:
            blocks.append((heading, list(by_heading[heading])))

    out: list[str] = []
    for heading, lines in blocks:
        content = list(lines)
        while content and not content[0].strip():
            content.pop(0)
        while content and not content[-1].strip():
            content.pop()
        if heading is not None:
            out.extend([f"### {heading}", ""])
        if content:
            out.extend(content)
            out.append("")
    assembled = "\n".join(out)
    return before + UNRELEASED + "\n" + assembled + ("\n" if after else "") + after


def main(argv: list[str]) -> int:
    root = Path(__file__).resolve().parents[1]
    if argv == ["check"]:
        found = problems(root)
        if found:
            print("\n".join(found))
            print(f"\nFAIL: {len(found)} changelog fragment problem(s)")
            return 1
        print(f"OK: {len(fragment_paths(root))} changelog fragment(s) parse")
        return 0
    if argv == ["preview"]:
        try:
            text = assemble(
                (root / "CHANGELOG.md").read_text(encoding="utf-8"), read_fragments(root)
            )
        except FragmentError as error:
            print(error, file=sys.stderr)
            return 1
        section = text.split(UNRELEASED, 1)[1]
        end = section.find("\n## [")
        print(UNRELEASED + (section if end < 0 else section[:end]))
        return 0
    print("usage: changelog_fragments.py check|preview", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
