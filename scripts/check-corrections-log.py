#!/usr/bin/env python3
"""Validate the scoring corrections log (docs/corrections.jsonl).

The log says, for each scoring correction, which released versions carry the
defect and whether a score from one of them may still be compared with a later
one. docs/CORRECTIONS.md states the format and the rules. This check fails when:

* a line is not a JSON object, or carries a missing, empty, unknown or
  wrongly typed field;
* an id is malformed, repeated or out of ascending order;
* a date is not a real calendar date written YYYY-MM-DD;
* ``earlier_scores_comparable`` is not one of ``yes``, ``no`` or ``partly``;
* ``fixed_in`` is neither ``unreleased`` nor a version with a heading in
  CHANGELOG.md;
* a path under ``sources`` does not exist in the repository;
* a changelog release has a ``### Breaking (scoring)`` subsection and no entry
  names that release as ``fixed_in``.

A missing or empty log is a failure, never a pass: a log with no entries says
nothing about comparability.

Exit 0 when the log is consistent, 1 otherwise.
"""

from __future__ import annotations

import datetime
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
LOG = pathlib.PurePosixPath("docs/corrections.jsonl")
CHANGELOG = pathlib.PurePosixPath("CHANGELOG.md")

STRING_FIELDS = (
    "id",
    "date",
    "failed_assumption",
    "found_by",
    "what_changed",
    "affected_versions",
    "fixed_in",
    "earlier_scores_comparable",
    "comparability_note",
)
FIELDS = frozenset(STRING_FIELDS) | {"sources"}
COMPARABLE = ("yes", "no", "partly")
UNRELEASED = "unreleased"

ID = re.compile(r"^C-(\d{4})$")
DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
RELEASE_HEADING = re.compile(r"^## \[(?P<version>[^\]]+)\]")
SCORING_HEADING = re.compile(r"^### Breaking \(scoring\)\s*$")


def changelog_releases(text: str) -> tuple[set[str], set[str]]:
    """Return (every version heading, the versions with a scoring-breaking part)."""
    versions: set[str] = set()
    scoring: set[str] = set()
    current: str | None = None
    for line in text.splitlines():
        heading = RELEASE_HEADING.match(line)
        if heading:
            current = heading.group("version")
            versions.add(current)
        elif current is not None and SCORING_HEADING.match(line):
            scoring.add(current)
    return versions, scoring


def check_entry(entry: object, where: str, root: pathlib.Path, versions: set[str]) -> list[str]:
    if not isinstance(entry, dict):
        return [f"{where}: not a JSON object"]
    problems: list[str] = []
    for unknown in sorted(set(entry) - FIELDS):
        problems.append(f"{where}: unknown field {unknown!r}")
    for field in STRING_FIELDS:
        value = entry.get(field)
        if not isinstance(value, str) or not value.strip():
            problems.append(f"{where}: {field} is missing or empty")
    date = entry.get("date")
    if isinstance(date, str) and date.strip():
        if not DATE.match(date):
            problems.append(f"{where}: date {date!r} is not YYYY-MM-DD")
        else:
            try:
                datetime.date.fromisoformat(date)
            except ValueError:
                problems.append(f"{where}: date {date!r} is not a calendar date")
    comparable = entry.get("earlier_scores_comparable")
    if isinstance(comparable, str) and comparable.strip() and comparable not in COMPARABLE:
        problems.append(
            f"{where}: earlier_scores_comparable is {comparable!r}, expected one of "
            f"{', '.join(COMPARABLE)}"
        )
    fixed_in = entry.get("fixed_in")
    if (
        isinstance(fixed_in, str)
        and fixed_in.strip()
        and fixed_in != UNRELEASED
        and fixed_in not in versions
    ):
        problems.append(
            f"{where}: fixed_in {fixed_in!r} has no heading in {CHANGELOG} and is not "
            f"{UNRELEASED!r}"
        )
    sources = entry.get("sources")
    if not isinstance(sources, list) or not sources:
        problems.append(f"{where}: sources is missing or empty")
    else:
        for source in sources:
            if not isinstance(source, str) or not source.strip():
                problems.append(f"{where}: a source is not a path")
            elif pathlib.PurePosixPath(source).is_absolute() or ".." in pathlib.PurePosixPath(source).parts:
                problems.append(f"{where}: source {source!r} is not a path inside the repository")
            elif not (root / source).is_file():
                problems.append(f"{where}: source {source!r} does not exist")
    return problems


def check(root: pathlib.Path) -> list[str]:
    log_path = root / LOG
    changelog_path = root / CHANGELOG
    if not changelog_path.is_file():
        return [f"{CHANGELOG} is missing"]
    if not log_path.is_file():
        return [f"{LOG} is missing"]
    versions, scoring = changelog_releases(changelog_path.read_text(encoding="utf-8"))

    problems: list[str] = []
    seen: set[str] = set()
    last_number = 0
    fixed: set[str] = set()
    entries = 0
    for number, line in enumerate(log_path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip():
            continue
        where = f"{LOG}:{number}"
        try:
            entry = json.loads(line)
        except json.JSONDecodeError as error:
            problems.append(f"{where}: not valid JSON ({error.msg})")
            continue
        entries += 1
        problems.extend(check_entry(entry, where, root, versions))
        if not isinstance(entry, dict):
            continue
        identifier = entry.get("id")
        if isinstance(identifier, str) and identifier.strip():
            match = ID.match(identifier)
            if not match:
                problems.append(f"{where}: id {identifier!r} is not C- and four digits")
            else:
                if identifier in seen:
                    problems.append(f"{where}: id {identifier!r} is repeated")
                elif int(match.group(1)) <= last_number:
                    problems.append(f"{where}: id {identifier!r} is not above the one before it")
                seen.add(identifier)
                last_number = max(last_number, int(match.group(1)))
        if isinstance(entry.get("fixed_in"), str):
            fixed.add(entry["fixed_in"])
    if entries == 0:
        problems.append(f"{LOG} has no entries")
    for version in sorted(scoring - fixed):
        problems.append(
            f"{CHANGELOG}: release {version} has a 'Breaking (scoring)' section and no "
            f"entry in {LOG} names it as fixed_in"
        )
    return problems


def main() -> int:
    problems = check(ROOT)
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        print(f"corrections log: {len(problems)} problem(s)", file=sys.stderr)
        return 1
    print("corrections log: consistent")
    return 0


if __name__ == "__main__":
    sys.exit(main())
