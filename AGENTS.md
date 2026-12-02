# AGENTS.md for SharpeBench

Onboarding for coding agents opening this repository. `CLAUDE.md` is an alias
carrying the same rules. SharpeBench is a luck-robust benchmark for trading
agents: a pure Rust scoring kernel, a point-in-time simulator, forward
attestation and a chained board, distributed as CLI, crates, WASM/npm, MCP and
Python over one implementation.

## Current goal: close the gap programme

The active goal is to close every row of the gap programme across both
repositories, with no release until the owner approves it at the end. The row
list lives in the maintainer workspace (`research/product-context/acceptance-map.md`
and `implementation-gaps.md`), not in this repository. An agent without that
workspace takes its rows from the coordinator.

The audit ledgers are finished records. Rows G01 to G34 of the
[2026-09-09 ledger](docs/audits/2026-09-09/IMPLEMENTATION.md) are closed, and the
[2026-09-07 audit](docs/audits/2026-09-07/IMPLEMENTATION.md) is a completed
historical checkpoint. Neither is an active schedule. Do not silently reopen or
rewrite historical evidence.

## Goal rules

These come from the goal, not from general practice, and they override
convenience:

1. **No release or tag until the owner approves it** at the end of the
   programme. No force push or history rewrite at any time.
2. **Experiments run only when declared, protocol-frozen and approved.** A run
   needs a frozen protocol and analysis plan before it starts, and the owner's
   approval. Without both there are no model downloads, model calls, benchmark
   fields or market-data acquisition. Synthetic regressions, existing fixtures,
   package checks and finite diagnostics are always in scope.
3. **Published numerical evidence stays frozen.** Where a repair changes what a
   producer would compute, say so in the paper instead of regenerating the
   number. An approved experiment publishes a separately versioned result beside
   the frozen one, never in place of it.
4. **A suspected issue is not a confirmed bug.** Every row closes with an
   implementation or test reference, or with an evidence-backed disposition.
5. **Mutation-check every regression.** Revert the fix in an isolated temporary
   copy, confirm the new test fails, restore. Never mutate the production
   worktree.
6. **A source-tree test does not establish installed-package parity.** WASM and
   Python surfaces need the rebuilt artifact exercised.
7. **Verify against the committed tree**, not the working tree: `git show
   HEAD:<path>`. Check exit codes, not the tail of the output.
8. Repair branches merge into `main` by normal merge after all relevant checks
   pass on the exact pushed head; verify the resulting main tree.

## Repository rules

- **Commit author must be `Tiberiu Toca <tibi.toca@gmail.com>`.** Never add a
  `Co-Authored-By` trailer for any agent or model.
- Conventional-commit prefixes. Small commits over explicit paths; never
  `git add -A`. Preserve unrelated edits.
- No repo-wide destructive git: no `git checkout -- .`, `git reset --hard`,
  `git stash` or `git clean`.
- No em dashes in Markdown or paper prose.
- `sharpebench-core` stays pure: no I/O, no system clock, no ambient
  randomness. `#![forbid(unsafe_code)]` at every workspace package root; the
  published PyO3 binding is the disclosed exception.
- Do not commit a provenance rebind or edit `CHANGELOG.md` in a pull request.
  The release driver rebinds `paper/evidence/provenance.json` once per release;
  a pull request checks `python paper/src/check-provenance.py --tree` on a
  clean checkout. Rebind in the pull request only when it regenerates a frozen
  artifact. Changelog entries go in `changelog.d/<pr-or-branch>.<section>.md`;
  see [CONTRIBUTING.md](CONTRIBUTING.md).

## Commands

```bash
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace --exclude xtask   # xtask needs OpenSSL dev files
python -m unittest paper/src/test_provenance.py
python -m unittest paper/src/test_sweep_grid.py
python -m unittest paper/src/test_kernel_stats.py
python paper/src/check-provenance.py --tree
python scripts/changelog_fragments.py check
python scripts/check-lean-scope.py
```

The full workspace, `cargo deny`, live Docker, mdBook, the three OS matrices
and the packaged consumers run in CI; a local pass is necessary, not
sufficient. Pull requests also run `mutation.yml`: cargo-mutants over the PR
diff in the four pure crates, and the paired-boundary gate
(`python scripts/check-paired-boundaries.py`). See "Standing CI legs" in
`CONTRIBUTING.md`.

## Where things live

| Area | Path |
|---|---|
| Scoring kernel, ranking, forecasts | `crates/sharpebench-core/` |
| Statistics (PSR, DSR, bootstrap, FDR) | `crates/sharpebench-stats/` |
| Simulator, transport, external agents | `crates/sharpebench-sim/` |
| CLI, updater, board rendering | `crates/sharpebench-cli/` |
| Memory ablation benchmark | `crates/sharpebench-memory/` |
| Study-protocol contract and validator | `crates/sharpebench-study/` |
| Joint-gate study producer and sealed protocol | `crates/sharpebench-joint-gate/`, `docs/studies/joint-gate/` |
| WASM and npm surface | `crates/sharpebench-wasm/`, `npm/` |
| Paper, producers, frozen evidence | `paper/` |
| Forward arena records | `arena/` |
| Product roadmap | `docs/PLAN.md` |
| Finished audit records | `docs/audits/` |
| Release operations | `RELEASING.md`, `scripts/release.py` |
