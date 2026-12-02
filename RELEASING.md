# Releasing

Every package in this repo publishes from CI via [`.github/workflows/release.yml`](.github/workflows/release.yml)
using **OIDC Trusted Publishing** — there are **no tokens to store or rotate** (after
the one-time crate claim, below). Each registry trusts this workflow directly; GitHub
mints a short-lived identity per run.

A tag (`v*`) always builds and attaches the static **musl** binary, with a SLSA
build provenance attestation, to the GitHub Release. The crates.io and npm jobs only
run when you opt them in.

**Nothing publishes over a red CI run.** The `require_green_ci` job sits between
`validate_tag` and every publishing job. It asks the GitHub API for
[`ci.yml`](.github/workflows/ci.yml) runs from a push to main at the exact commit
the tag resolves to and proceeds only when one concludes `success`. This requires
the full three-platform matrix. Because the release driver
pushes the version commit and its tag together, that CI run is normally still in
flight when the release workflow starts, so the job waits up to an hour for it. A run
that is cancelled, red, or never created blocks the release. There is no bypass
input, and a manual `workflow_dispatch` recovery run is gated the same way.

## What ships where

| Target | Packages | Trigger |
|---|---|---|
| **GitHub Release** | `sharpebench-x86_64-linux-musl` static binary + `.sha256` | every `v*` tag (always) |
| **crates.io** | the **12** `sharpebench-*` crates (see order below) | `v*` tag **and** `PUBLISH_CRATES=true` |
| **npm** | `@general-liquidity/sharpebench` + `@general-liquidity/sharpebench-mcp` | `v*` tag **and** `PUBLISH_NPM=true` |
| **PyPI** | `sharpebench` (pyo3 wheels, CPython 3.10-3.13, + sdist) | `v*` tag **and** `PUBLISH_PYPI=true` |

The `xtask` and `examples/reference-agent` workspace members are `publish = false`
and never reach crates.io.

### crates.io dependency order

CI publishes the crates one-by-one in this order (`cargo publish -p <crate>`, each
waiting for the index before the next), skipping any already live at the release
version. The **first, name-claiming** publish must follow the same order by hand:

```
Tier0  sharpebench-stats   sharpebench-protocol   sharpebench-core   sharpebench-attest
         core → protocol
Tier1  sharpebench-memory   sharpebench-edge   sharpebench-sim
         memory → stats     edge → stats     sim → core, protocol
Tier2  sharpebench-leaderboard   sharpebench-wasm   sharpebench-harness
         leaderboard → core, attest
         wasm        → core, attest, edge
         harness     → core, protocol, sim
Tier3  sharpebench-arena                                              # → core, attest, leaderboard, sim
Tier4  sharpebench                                                    # the CLI binary
         → core, protocol, sim, harness, attest, leaderboard, edge, arena
```

Nothing depends on `sharpebench-memory`: it is a second benchmark that shares only
`sharpebench-stats`. It is published because it is a caller-facing library with a
documented API, not because the workspace needs it.

## One-time setup (per registry, on the registry's own website)

You configure a *trusted publisher* once. Nothing is stored in GitHub except the
opt-in variable(s) and the environments. The publisher is always: **GitHub** owner
`general-liquidity`, repo `sharpebench`, workflow file `release.yml`.

| Registry | Where | Notes |
|---|---|---|
| **crates.io** | each crate → *Settings → Trusted Publishing* | All 12 names are already published and configured for this workflow. A future new crate must be claimed once with a token before its trusted publisher can be added. |
| **npm** | each package page → *Settings → Trusted Publisher* | If `…/sharpebench` + `…-mcp` already exist, configure the trusted publisher directly. If not, claim each once (`npm publish --access public`), then add the trusted publisher. Needs npm ≥ 11.5 (the workflow upgrades it). Provenance is automatic. |

### Claiming a future crate name once

Trusted publishing cannot be added to a crate that does not exist yet. All current
SharpeBench packages are already claimed; this procedure applies only if a later
release adds another public crate. Use a narrowly scoped token for that first
publish, place the crate in the dependency order below, then add the same trusted
publisher as the existing packages and remove the token locally.

```bash
cargo publish -p sharpebench-stats
cargo publish -p sharpebench-memory
cargo publish -p sharpebench-edge
cargo publish -p sharpebench-protocol
cargo publish -p sharpebench-core
cargo publish -p sharpebench-attest
cargo publish -p sharpebench-sim
cargo publish -p sharpebench-leaderboard
cargo publish -p sharpebench-wasm
cargo publish -p sharpebench-harness
cargo publish -p sharpebench-arena
cargo publish -p sharpebench          # the CLI binary crate (package name `sharpebench`)
```

(Avoid `cargo publish --workspace` for this — its publish planner can deadlock
part-way through with "no packages ready to publish but N packages remain… awaiting
confirmation", leaving some crates unpublished; publish per-crate as above.) After
the new crate is live, add its trusted publisher on crates.io; thereafter CI publishes
it tokenlessly. See [`docs/PUBLISHING.md`](docs/PUBLISHING.md) for registry setup
and recovery notes.

### Opt-in repository variables + environments

In **Settings → Variables → Actions**, set the flag(s):

```
PUBLISH_CRATES=true
PUBLISH_NPM=true
PUBLISH_PYPI=true
```

With a variable unset, that job is skipped — so the workflow is safe to land before
anything is configured (the binary job still runs).

Create three **GitHub Environments** (Settings → Environments) named `crates`,
`npm` and `pypi`. They scope the OIDC identity and let you add protection rules (required
reviewers, branch restrictions) to the publishing steps. Their names must match the
`environment:` fields in `release.yml` and the trusted-publisher configs.

## Cutting a release

1. Confirm the version surfaces the driver will bump together:
   - `[workspace.package] version` in the root [`Cargo.toml`](Cargo.toml) (all 14
     Rust workspace members inherit via `version.workspace = true`; two are
     private, and cargo-release rewrites the
     inter-crate `version = "x"` pins — see [`release.toml`](release.toml)).
   - `version` in [`npm/package.json`](npm/package.json) **and**
     [`npm/mcp/package.json`](npm/mcp/package.json) (and the MCP package's
     `@general-liquidity/sharpebench` dependency range if you want it pinned to the
     new kernel).
2. Check the release notes: the `[Unreleased]` section of `CHANGELOG.md` plus
   the fragments in [`changelog.d/`](changelog.d/README.md), which pull requests
   add instead of editing `CHANGELOG.md`. `python scripts/changelog_fragments.py
   preview` prints the section as the release will write it. Inside the isolated
   release tree the driver folds every fragment into `[Unreleased]`, deletes the
   fragment files, promotes the section and adds both compare links, all in its
   `docs(changelog)` commit. It refuses notes or fragments that exist only in the
   operator's checkout, and a fragment that does not parse.
3. Run the green checks first (CI does too, but cargo-release won't):
   ```bash
   cargo test --workspace && cargo clippy --workspace --all-targets && cargo deny check
   ```
4. Rehearse, then execute the isolated release driver:
   ```bash
   python scripts/release.py rehearse patch
   python scripts/release.py execute patch
   ```
   Both commands fetch `origin/main` and cut from a throwaway worktree. The
   operator's checkout is never the release tree, so local dirt and a stale local
   branch cannot enter the release. The driver refuses changelog entries that are
   only local, promotes the pushed notes, runs `cargo release` without publishing
   or pushing, regenerates provenance on the clean version commit, tags that
   rebind, and atomically pushes the commits plus tag. `rehearse` executes the same
   sequence without the tag or push and deletes its temporary branch.

   The tag must point at the rebind, not at the version bump. The bump rewrites
   files inside the provenance source scope, so the manifest written during it
   records a dirty generation and the tagged tree fails its own provenance gate.
   That is what happened to v0.14.1, whose tag `d44c15a` is red on the
   `paper evidence provenance` job for exactly this reason.

   This rebind is the only place the committed manifest is regenerated. Pull
   requests do not commit one: CI regenerates a manifest from each pull
   request's tree in a temporary file and validates that
   (`check-provenance.py --tree`), so between releases the committed source
   record trails main. The strict check, `check-provenance.py` with no argument,
   gates the release three times: the driver runs it after the rebind, the
   `isolated release rehearsal` job runs the whole cut on every code pull
   request and every push to main, and `release.yml` runs it through
   `release.py verify-tag` on the tagged tree before anything publishes. The
   release commit's own `ci.yml` run covers macOS and Windows as well as Linux.
   The tag triggers `release.yml`: the binary is built + attached to the Release
   always; the `crates` / `npm` jobs run if their `PUBLISH_*` variable is `true`.
   (Or run the workflow manually from the Actions tab via *workflow_dispatch*.)

### The frozen exploit registry gate

Before it cuts anything, the driver runs the frozen exploit registry in the
release tree (`cargo run -p sharpebench-joint-gate --bin exploit-registry`) and
reads the outcome of every row. `rehearse` and `execute` apply the same gate,
so continuous integration exercises it on every pull request. The rule is the
owner's:

| Row outcome | Release |
|---|---|
| `held` | proceeds |
| `retired` | proceeds; the row stays listed with its reason (no row is retired yet) |
| `reopened` | refused with `exploit_row_reopened`, unless `docs/corrections.jsonl` holds an `exploit_waiver` naming that row and this release version |
| `no_power` | refused with `exploit_row_no_power`: the row cannot fail, so the release stays open until the row is repaired or retired; no waiver lifts it |
| anything else | refused with `exploit_row_unknown_state` |

The gate fails closed. A binary that fails, or a file that is missing, is not
JSON, names another schema, has no rows or lists a row twice, refuses with
`exploit_registry_unreadable`. A corrections log that fails
`scripts/check-corrections-log.py` refuses with `corrections_log_unreadable`
and waives nothing. A waiver for this release that names a row the registry
does not list refuses with `exploit_waiver_unknown_row`.

A waiver is one line in `docs/corrections.jsonl`:

```json
{"id": "W-0001", "kind": "exploit_waiver", "date": "2026-12-01", "row": "pyramiding", "release": "0.30.0", "owner": "Tiberiu Toca", "reason": "Why this release may ship with the row reopened.", "sources": ["CHANGELOG.md"]}
```

It covers one row for one release; the next release needs a new line.
`owner` must be the owner named in [`docs/GOVERNANCE.md`](docs/GOVERNANCE.md).
The repository has no signing identity for people, so that field is a claim,
not a signature: what makes it the owner's is that the line reaches `main`
through a reviewed pull request. [`docs/CORRECTIONS.md`](docs/CORRECTIONS.md)
states the format and this limit.

A waiver lets the driver proceed. It does not change continuous integration:
`crates/sharpebench-joint-gate/tests/exploit_registry.rs` still requires every
row to be held, and a red CI run blocks publishing, so shipping with a reopened
row also needs that test changed in the same reviewed pull request. The
`verify-tag` job in `release.yml` does not rerun the registry; the gate runs
before the tag exists.

The driver delegates the workspace bump and replacement rules to `cargo-release`
(config in [`release.toml`](release.toml)); publishing remains tokenless in CI after
the tag is pushed.

With OIDC trusted publishing, npm attaches **provenance** automatically, so each
release carries a signed attestation that it was built from this repo + commit.

## Binary / GitHub Release behavior

The `binary` job always runs on a `v*` tag (no opt-in). It builds a fully static
`x86_64-unknown-linux-musl` release binary, writes a `sha256` checksum next to it,
and uploads both via `softprops/action-gh-release@v3` to the Release for that tag.
`cargo install sharpebench` (once the crate is published) is the alternate install
path.

The job also records a keyless SLSA build provenance attestation for the binary and
its checksum. That attestation, not the checksum, is what ties an artifact to this
repository and commit:

```bash
gh attestation verify sharpebench-x86_64-linux-musl --repo general-liquidity/sharpebench
```

### What `sharpebench self-update` checks

The optional `self-update` subcommand downloads the release binary and the `.sha256`
file published beside it, compares the two, and refuses to install on a mismatch.

That comparison is an **integrity** check. It catches a truncated or corrupted
download and an asset paired with the wrong checksum. It is **not** an authenticity
check: the checksum is served from the same release, over the same connection, by
the same host as the binary, so anyone able to alter one can alter the other. The
updater verifies no signature and pins no key or trust root, and it does not consult
the SLSA attestation above. Run `gh attestation verify` yourself if you need to
establish that a downloaded binary came from this repository.
