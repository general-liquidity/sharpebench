# Changelog fragments

Each pull request records its CHANGELOG entry here as its own file instead of
editing `CHANGELOG.md`, so two open pull requests never conflict on the notes.

Name the file `<pr-or-branch>.<section>.md`, for example
`212-case-retirement.added.md`. The section is one of `breaking-scoring`,
`breaking`, `security`, `added`, `changed`, `fixed`, `documentation` or `tests`.
The body is one or more Markdown bullets, written as they should read in the
changelog. No headings, no link definitions, no em dashes.

`python scripts/changelog_fragments.py check` validates every fragment (CI runs
it). `python scripts/changelog_fragments.py preview` prints the `[Unreleased]`
section as the next release would write it. The release driver folds the
fragments into `CHANGELOG.md` and deletes them in its changelog commit; see
[RELEASING.md](../RELEASING.md).
