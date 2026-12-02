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

The log also holds exploit waivers, entries whose ``kind`` is
``exploit_waiver``. A waiver lets ``scripts/release.py`` cut one named release
while one named row of the frozen exploit registry reads ``reopened``. It has
its own fields and its own ``W-`` id series, and it fails when a field is
missing, empty, unknown or wrongly typed, when ``release`` is not a version
number, when ``owner`` is not the owner named in docs/GOVERNANCE.md, or when a
source does not exist. ``waivers`` returns the waivers of a consistent log.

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

WAIVER_KIND = "exploit_waiver"
WAIVER_STRING_FIELDS = ("id", "kind", "date", "row", "release", "owner", "reason")
WAIVER_FIELDS = frozenset(WAIVER_STRING_FIELDS) | {"sources"}
# The responsible person named under "Ownership" in docs/GOVERNANCE.md. The
# repository has no signing identity for people, so a waiver is "signed" by
# naming this owner in a commit that reaches main through a reviewed pull
# request. The name is a claim, not a signature; see docs/CORRECTIONS.md.
OWNER = "Tiberiu Toca"

ID = re.compile(r"^C-(\d{4})$")
WAIVER_ID = re.compile(r"^W-(\d{4})$")
VERSION = re.compile(r"^\d+\.\d+\.\d+$")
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


def string_fields(entry: dict, fields: tuple[str, ...], allowed: frozenset[str], where: str) -> list[str]:
    problems = [f"{where}: unknown field {unknown!r}" for unknown in sorted(set(entry) - allowed)]
    for field in fields:
        value = entry.get(field)
        if not isinstance(value, str) or not value.strip():
            problems.append(f"{where}: {field} is missing or empty")
    return problems


def date_problems(entry: dict, where: str) -> list[str]:
    date = entry.get("date")
    if not isinstance(date, str) or not date.strip():
        return []
    if not DATE.match(date):
        return [f"{where}: date {date!r} is not YYYY-MM-DD"]
    try:
        datetime.date.fromisoformat(date)
    except ValueError:
        return [f"{where}: date {date!r} is not a calendar date"]
    return []


def source_problems(entry: dict, where: str, root: pathlib.Path) -> list[str]:
    sources = entry.get("sources")
    if not isinstance(sources, list) or not sources:
        return [f"{where}: sources is missing or empty"]
    problems: list[str] = []
    for source in sources:
        if not isinstance(source, str) or not source.strip():
            problems.append(f"{where}: a source is not a path")
        elif pathlib.PurePosixPath(source).is_absolute() or ".." in pathlib.PurePosixPath(source).parts:
            problems.append(f"{where}: source {source!r} is not a path inside the repository")
        elif not (root / source).is_file():
            problems.append(f"{where}: source {source!r} does not exist")
    return problems


def is_waiver(entry: object) -> bool:
    return isinstance(entry, dict) and entry.get("kind") == WAIVER_KIND


def check_entry(entry: object, where: str, root: pathlib.Path, versions: set[str]) -> list[str]:
    if not isinstance(entry, dict):
        return [f"{where}: not a JSON object"]
    problems = string_fields(entry, STRING_FIELDS, FIELDS, where)
    problems.extend(date_problems(entry, where))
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
    problems.extend(source_problems(entry, where, root))
    return problems


def check_waiver(entry: dict, where: str, root: pathlib.Path) -> list[str]:
    problems = string_fields(entry, WAIVER_STRING_FIELDS, WAIVER_FIELDS, where)
    problems.extend(date_problems(entry, where))
    release = entry.get("release")
    if isinstance(release, str) and release.strip() and not VERSION.match(release):
        problems.append(f"{where}: release {release!r} is not a version such as 0.30.0")
    owner = entry.get("owner")
    if isinstance(owner, str) and owner.strip() and owner != OWNER:
        problems.append(
            f"{where}: owner {owner!r} is not the owner named in docs/GOVERNANCE.md ({OWNER})"
        )
    problems.extend(source_problems(entry, where, root))
    return problems


class IdSeries:
    """One ascending, never-reused id series (C- for corrections, W- for waivers)."""

    def __init__(self, pattern: re.Pattern[str], label: str) -> None:
        self.pattern = pattern
        self.label = label
        self.seen: set[str] = set()
        self.last = 0

    def check(self, identifier: object, where: str) -> list[str]:
        if not isinstance(identifier, str) or not identifier.strip():
            return []
        match = self.pattern.match(identifier)
        if not match:
            return [f"{where}: id {identifier!r} is not {self.label} and four digits"]
        problems: list[str] = []
        if identifier in self.seen:
            problems.append(f"{where}: id {identifier!r} is repeated")
        elif int(match.group(1)) <= self.last:
            problems.append(f"{where}: id {identifier!r} is not above the one before it")
        self.seen.add(identifier)
        self.last = max(self.last, int(match.group(1)))
        return problems


def read_entries(log_path: pathlib.Path) -> tuple[list[tuple[str, object]], list[str]]:
    entries: list[tuple[str, object]] = []
    problems: list[str] = []
    for number, line in enumerate(log_path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip():
            continue
        where = f"{LOG}:{number}"
        try:
            entries.append((where, json.loads(line)))
        except json.JSONDecodeError as error:
            problems.append(f"{where}: not valid JSON ({error.msg})")
    return entries, problems


def check(root: pathlib.Path) -> list[str]:
    log_path = root / LOG
    changelog_path = root / CHANGELOG
    if not changelog_path.is_file():
        return [f"{CHANGELOG} is missing"]
    if not log_path.is_file():
        return [f"{LOG} is missing"]
    versions, scoring = changelog_releases(changelog_path.read_text(encoding="utf-8"))

    entries, problems = read_entries(log_path)
    corrections = IdSeries(ID, "C-")
    waiver_ids = IdSeries(WAIVER_ID, "W-")
    fixed: set[str] = set()
    correction_count = 0
    for where, entry in entries:
        if is_waiver(entry):
            assert isinstance(entry, dict)
            problems.extend(check_waiver(entry, where, root))
            problems.extend(waiver_ids.check(entry.get("id"), where))
            continue
        correction_count += 1
        problems.extend(check_entry(entry, where, root, versions))
        if not isinstance(entry, dict):
            continue
        problems.extend(corrections.check(entry.get("id"), where))
        if isinstance(entry.get("fixed_in"), str):
            fixed.add(entry["fixed_in"])
    if correction_count == 0:
        problems.append(f"{LOG} has no entries")
    for version in sorted(scoring - fixed):
        problems.append(
            f"{CHANGELOG}: release {version} has a 'Breaking (scoring)' section and no "
            f"entry in {LOG} names it as fixed_in"
        )
    return problems


def waivers(root: pathlib.Path) -> list[dict]:
    """The exploit waivers in the log. Call only after ``check`` found no problem."""
    entries, problems = read_entries(root / LOG)
    if problems:
        raise ValueError("; ".join(problems))
    return [entry for _, entry in entries if is_waiver(entry)]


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
