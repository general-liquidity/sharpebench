# Corrections log

A scoring correction is a change after which the kernel would give a published
input a different score, a different eligibility verdict or a different refusal.
A reader holding an older result needs two facts the changelog does not state in
one place: which versions were affected, and whether a score from one of them
may still be compared with a score from a later one. This log records both.

The entries are in [`corrections.jsonl`](corrections.jsonl), one JSON object per
line. `python scripts/check-corrections-log.py` validates the file and runs in
continuous integration.

## Format

| Field | Meaning |
|---|---|
| `id` | `C-` and four digits, ascending in file order, never reused |
| `date` | The date the correction was released or, for an unreleased one, merged (`YYYY-MM-DD`) |
| `failed_assumption` | What the kernel or the documentation assumed that turned out false |
| `found_by` | How it was found: the audit, command, test or report |
| `what_changed` | What the fix does |
| `affected_versions` | The released versions whose scores carry the defect |
| `fixed_in` | The version heading in `CHANGELOG.md` that first carries the fix, or `unreleased` |
| `earlier_scores_comparable` | `yes`, `no` or `partly` |
| `comparability_note` | Required. For `partly` it says which scores stay comparable and which do not |
| `sources` | Repository paths that hold the evidence. Each must exist |

## Rules

1. An entry is appended and never edited to change its meaning. A mistake in an
   entry is fixed by a new entry that names the one it corrects.
2. `fixed_in` must be `unreleased` or a version that has a heading in
   `CHANGELOG.md`.
3. Every release whose changelog section has a `### Breaking (scoring)`
   subsection must have at least one entry with that version as `fixed_in`. The
   checker enforces this, so a scoring change cannot be released without saying
   which earlier scores it invalidates.
4. A signed board is not edited when a correction lands. A board scored by an
   affected version stays on its chain and is superseded by a new board
   ([governance](GOVERNANCE.md)).
5. Scores from different sides of a `no` entry are never placed in one table.

## Case retirements

A case retired as burned or saturated is announced by an entry in this log. The
entry is rendered by `RetirementRecord::correction_entry` in
`crates/sharpebench-harness/src/case_retirement.rs`, with
`earlier_scores_comparable` set to `partly`: scores under the version the case
was retired from stand, and scores under the next version, which excludes it,
are over a different case set. See the book chapter
[Contamination controls](book/src/contamination-controls.md).

## Exploit waivers

The release driver refuses a release while a row of the frozen exploit
registry reads `reopened` ([releasing](../RELEASING.md)). The owner can let
one release ship anyway with a waiver, an entry of its own kind in the same
file:

| Field | Meaning |
|---|---|
| `id` | `W-` and four digits, ascending among waivers, never reused |
| `kind` | `exploit_waiver` |
| `date` | The date the waiver was written (`YYYY-MM-DD`) |
| `row` | The registry row id, as `exploit-registry` writes it (for example `pyramiding`) |
| `release` | The one version the waiver covers (for example `0.30.0`) |
| `owner` | The owner named in [`GOVERNANCE.md`](GOVERNANCE.md) |
| `reason` | Why the release may ship with the row reopened |
| `sources` | Repository paths that hold the evidence. Each must exist |

A waiver takes no correction field, and a correction takes no waiver field. A
waiver never lifts a `no_power` row: a row that cannot fail holds the release
open until it is repaired or retired.

Stated limit: the repository has no signing identity for people. Commits are
not signed with a key the checker could verify, and the Ed25519 keys in the
governance section sign boards, not log entries. "Owner-signed" therefore
means an `owner` field equal to the owner named in `GOVERNANCE.md`, on a line
that reaches `main` through a reviewed pull request. The checker can tell that
the field names the owner; it cannot tell who wrote it.

## Coverage

The log starts with two entries: the unit error fixed in 0.3.0 and the six
scorer stages of 0.29.0. Scoring corrections released between those two
versions are recorded in [`CHANGELOG.md`](../CHANGELOG.md) and in the paper's
repairs appendix
([`paper/sections/E-repairs.tex`](../paper/sections/E-repairs.tex)), which says
for each repair whether it moves a published number. They have not been
rewritten into this format. Until they are, the absence of an entry for a
version between 0.3.0 and 0.28.0 does not mean that version's scores are
comparable with a later one; read the two sources above.
