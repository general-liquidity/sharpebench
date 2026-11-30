# BetterBench checklist

A self-assessment of SharpeBench against the BetterBench checklist of Reuel et
al., "BetterBench: Assessing AI Benchmarks, Uncovering Issues, and Establishing
Best Practices" (NeurIPS 2024 Datasets and Benchmarks, arXiv 2411.12990).
Assessed 2026-11-30 against the repository tree, not against a release.

## How to read this

The paper scores each criterion 15 when it is fully met, 10 when partially met,
5 when it is mentioned without being fulfilled, and 0 when it is neither
referenced nor satisfied, and reads a stage mean of 10 or more as reasonably
good. This page uses the same scale.

Four limits apply to these scores:

- They are a self-assessment by one reader. The paper's authors had two people
  score each benchmark independently and reconcile. A second scorer would
  change some of them.
- The criterion wording was read from the paper's HTML through a summarizing
  fetcher, not copied by hand. The design, implementation and maintenance
  criteria are worded as in the checklist template (Appendix I). The
  documentation criteria are the titles of the per-criterion guidance (Appendix
  J.3). That gives 47 rows where the paper counts 46; the likely overlap is
  statistical significance, which appears under both implementation and
  documentation. Both rows are kept and scored.
- The paper's detailed scoring guidance for each criterion (Appendix J) was not
  applied line by line. Where a criterion's meaning was uncertain, the lower
  score was taken and the row says so.
- No criterion is scored 15 or 10 without a path. A criterion that is stated
  as absent scores 5, and one that is neither met nor mentioned scores 0.

## Scores by stage

| Stage | Criteria | Points | Mean | Reading |
|---|---|---|---|---|
| Design | 14 | 170 of 210 | 12.1 | above 10 |
| Implementation | 11 | 120 of 165 | 10.9 | above 10 |
| Documentation | 18 scored, 1 not applicable | 205 of 270 | 11.4 | above 10 |
| Maintenance | 3 | 45 of 45 | 15.0 | above 10 |

The lowest rows are the ones a document cannot fix: no human performance level,
no domain experts outside the author, no model result with reported
significance, no peer-reviewed acceptance, no standardized dataset metadata and
no persistent dataset identifier.

## Design

| # | Criterion | Score | Evidence | Gap |
|---|---|---|---|---|
| 1 | The tested capability, characteristic, or concept is defined | 15 | [`CONSTRUCT.md`](CONSTRUCT.md) ("The construct"); `paper/sections/01-introduction.tex:7` | |
| 2 | How tested capability or concept translates to benchmark task is described | 15 | [`CONSTRUCT.md`](CONSTRUCT.md) (subskill table); [`book/src/methodology.md`](book/src/methodology.md); the eligibility predicate in `paper/sections/03-benchmark.tex` | |
| 3 | How knowing about the tested concept is helpful in the real world is described | 15 | [`book/src/why.md`](book/src/why.md); [`book/src/introduction.md:5-11`](book/src/introduction.md) | |
| 4 | How benchmark score should or shouldn't be interpreted/used is described | 15 | [`CONSTRUCT.md`](CONSTRUCT.md) ("What a score does not mean"); [`book/src/reading-a-row.md`](book/src/reading-a-row.md); `paper/sections/09-ethics.tex` ("What eligibility is not") | |
| 5 | Domain experts are involved | 5 | Stated as absent: no human or practitioner rating study has been run, `paper/sections/02-principles.tex:40` | No practitioner outside the author has reviewed the gates or the fixtures |
| 6 | Use cases and/or user personas are described | 10 | Tasks by reader intent in `README.md:401-416`; surfaces by use in `README.md:334-343` | No personas |
| 7 | Domain literature is integrated | 15 | [`TRADING_LITERATURE_AUDIT.md`](TRADING_LITERATURE_AUDIT.md) (76 papers); [`BENCHMARK_ARCHITECTURE_AUDIT.md`](BENCHMARK_ARCHITECTURE_AUDIT.md); `docs/citation-register.jsonl`, checked in CI | |
| 8 | Informed performance metric choice | 15 | [`book/src/methodology-deflated-sharpe.md`](book/src/methodology-deflated-sharpe.md); [`book/src/methodology-pass-k.md`](book/src/methodology-pass-k.md); [`book/src/methodology-significance.md`](book/src/methodology-significance.md) | |
| 9 | Metric floors and ceilings are included | 10 | Floors: `crates/sharpebench-core/tests/floor_rows.rs`, the luck-floor agents in every `run` field (`crates/sharpebench-cli/src/main.rs:1783`), `paper/evidence/final/luck-floor-1000.jsonl`. Ceiling: a synthetic witness only, `paper/evidence/final/pass-witness.jsonl` | No external ceiling; the paper calls this its largest gap (`paper/sections/07-limitations.tex:5`) |
| 10 | Human performance level is included | 5 | Stated as absent, `paper/sections/02-principles.tex:40` | No practitioner baseline |
| 11 | Random performance level is included | 15 | Seeded zero-skill agents in every `run` field (`crates/sharpebench-sim/src/agent.rs:113`, `README.md:67`); the 1,000-agent luck floor | |
| 12 | Automatic evaluation is possible and validated | 10 | Deterministic kernel with no judge; two goldens byte-identical on three operating systems (`.github/workflows/ci.yml`, "scores are reproducible"); ten constructed attacks demoted on every commit (`crates/sharpebench-core/src/selfaudit.rs`) | Validated on entrants whose properties are known by construction; calibration on real agents is not validated ([`book/src/validation-status.md`](book/src/validation-status.md)) |
| 13 | Differences to related benchmarks are explained | 15 | [`book/src/why.md`](book/src/why.md); `paper/sections/06-related.tex` | |
| 14 | Input sensitivity is addressed | 10 | Decision stability under replicates ([`book/src/decision-stability.md`](book/src/decision-stability.md)); presentation stability and date-shift ([`book/src/contamination-probes.md:43-55`](book/src/contamination-probes.md)); the adversarial-input self-audit case ([`book/src/integrity.md:72`](book/src/integrity.md)) | The perturbation diagnostic samples perturbations and does not search adversarially |

## Implementation

| # | Criterion | Score | Evidence | Gap |
|---|---|---|---|---|
| 1 | The evaluation code is available | 15 | The repository; `crates/sharpebench-core/`, published to crates.io, npm and PyPI (`README.md:11-13`) | |
| 2 | The evaluation data or generation mechanism is accessible | 10 | Committed datasets with checksums and fetch scripts ([`../data/README.md`](../data/README.md), `scripts/data/`); deterministic synthetic generators | Redistribution rights for the frozen market data are unresolved ([`../data/RIGHTS.md`](../data/RIGHTS.md)) |
| 3 | The evaluation of models via API is supported | 10 | `--http` transport (`README.md:164`); a model-backed example (`examples/llm-agent/`); host-observed usage accounting ([`book/src/model-gateway.md`](book/src/model-gateway.md)) | No networked gateway transport ships, and no model result has been admitted |
| 4 | The evaluation of local models is supported | 10 | `--cmd` and digest-pinned `--image` transports run any local process (`README.md:162-163`); `examples/reference-agent/` | No local-model example is published |
| 5 | A globally unique identifier is added or evaluation instances are encrypted | 10 | A canary GUID at every fixture root and in the README, enforced by `scripts/check-fixture-canary.py`; authenticated encryption for held-out datasets ([`book/src/sealed-datasets.md`](book/src/sealed-datasets.md)) | The canary is beside the frozen files, not inside them |
| 6 | A task to identify if model is included trained on benchmark data | 10 | `contamination-probe` and `identifiability-probe` ([`book/src/contamination-probes.md:92-121`](book/src/contamination-probes.md)); the shape probe, `crates/sharpebench-sim/src/contamination.rs:330`; declared training cutoff (same page, line 208) | Not run on any model |
| 7 | A script to replicate results is explicitly included | 10 | Every number has a listed command, `paper/sections/A-commands.tex`; digests of committed results are checked in CI (`paper/src/check-provenance.py`) | No single script; published tables come from the v0.9.0 snapshot |
| 8 | Statistical significance or uncertainty quantification of benchmark results is reported | 10 | Stationary-bootstrap p-value per row and a bootstrap interval on the deflated Sharpe ([`book/src/leaderboard-export.md:63`](book/src/leaderboard-export.md)) | The paper's frozen tables carry no interval (`paper/sections/07-limitations.tex`, "The tables come from an older engine") |
| 9 | Need for warnings for sensitive/harmful content is assessed | 10 | The datasheet states the data hold no personal data and nothing confidential (`paper/sections/D-datasheet.tex:11`, `:36`); harms of the verdict are assessed in `paper/sections/09-ethics.tex` | No explicit statement that no content warning is needed |
| 10 | A build status (or equivalent) is implemented | 15 | CI badge, `README.md:15`; `.github/workflows/ci.yml` | |
| 11 | Release requirements are specified | 10 | How a result must be quoted and what a submitted harness may contain: [`GOVERNANCE.md`](GOVERNANCE.md) ("Fair use of a submitted agent or harness"); software release procedure in [`../RELEASING.md`](../RELEASING.md) | The criterion's intended meaning was uncertain, so the lower score is taken |

## Documentation

| # | Criterion | Score | Evidence | Gap |
|---|---|---|---|---|
| 1 | Requirements file available | 15 | `Cargo.lock`, `rust-toolchain.toml`, `flake.nix`, `crates/sharpebench-py/pyproject.toml` | |
| 2 | Quick-start guide or demo code available | 15 | `README.md:54-112` | |
| 3 | Includes informative in-line code comments | 15 | For example `crates/sharpebench-core/src/headline.rs`, `crates/sharpebench-attest/src/canary.rs` | |
| 4 | Code documentation available | 15 | The mdBook under `docs/book/src/`; docs.rs (`README.md:14`); rustdoc built with warnings denied in CI | |
| 5 | Documentation of test task categories and rationale | 15 | [`book/src/methodology.md`](book/src/methodology.md) and its gate chapters; [`book/src/methodology-process.md`](book/src/methodology-process.md) | |
| 6 | Documentation of assumptions about normative properties | 10 | The gate is calibrated to under-certify and says who bears that cost, `paper/sections/09-ethics.tex` ("Asymmetry of errors"); [`CONSTRUCT.md`](CONSTRUCT.md) | Stated in the paper more fully than in the repository docs |
| 7 | Documentation of limitations | 15 | [`CONSTRUCT.md`](CONSTRUCT.md) ("Limitations"); `paper/sections/07-limitations.tex`; [`book/src/validation-status.md`](book/src/validation-status.md) | |
| 8 | Documentation of benchmark construction process | 15 | The paper; finished audit records under `docs/audits/`; [`evidence-register.md`](evidence-register.md) | |
| 9 | Provision of a globally unique, persistent identifier for a dataset and its metadata | 5 | Content hashes per dataset ([`../data/README.md`](../data/README.md)) | No DOI or other persistent identifier |
| 10 | Inclusion of standardized metadata (e.g., following the Croissant standard) | 0 | None | No Croissant or equivalent metadata file |
| 11 | Documentation of data sources and how the data was collected | 15 | [`../data/README.md`](../data/README.md); `paper/sections/D-datasheet.tex`; `scripts/data/fetch_crypto.py`, `fetch_fred.py` | |
| 12 | Documentation of the data preprocessing steps taken | 15 | [`../data/README.md`](../data/README.md) (per-dataset derivation and regeneration commands); `scripts/data/derive_weekly.py` | |
| 13 | Documentation of the data annotation process | not applicable | The data carry no labels (`paper/sections/D-datasheet.tex:11`) | |
| 14 | Documentation of the representativeness of the data | 10 | Coverage, survivorship and the realism battery are stated, `paper/sections/07-limitations.tex` ("Coverage and observation"); [`CONSTRUCT.md`](CONSTRUCT.md) (limitation 6) | The panels are few, dependent and selected with hindsight |
| 15 | Standardized documentation | 15 | A datasheet, `paper/sections/D-datasheet.tex` | |
| 16 | Documentation of evaluation metric(s) | 15 | [`book/src/methodology-deflated-sharpe.md`](book/src/methodology-deflated-sharpe.md) and the other gate chapters | |
| 17 | Report statistical significance of benchmark results for at least one model | 5 | Stated as absent: no model result is admitted (`README.md:89-97`). Author-written entrants carry bootstrap p-values | No model has been scored |
| 18 | Accepted at peer-reviewed venue | 0 | The paper is a preprint (`paper/main.tex:3-7`) | Not submitted or accepted |
| 19 | Specifies applicable license | 10 | Code: MIT or Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`) | The code license does not cover the frozen market data ([`../data/RIGHTS.md`](../data/RIGHTS.md)) |

## Maintenance

| # | Criterion | Score | Evidence | Gap |
|---|---|---|---|---|
| 1 | Code usability checked within the last year | 15 | CI runs on every pull request on three operating systems; the latest release is dated 2026-11-12 in [`../CHANGELOG.md`](../CHANGELOG.md) | The yearly installed-package check described in [`GOVERNANCE.md`](GOVERNANCE.md) has not yet been performed |
| 2 | Maintained feedback channel for users | 15 | The public issue tracker, named in [`GOVERNANCE.md`](GOVERNANCE.md) ("Ownership, feedback and retirement") and `paper/sections/D-datasheet.tex:64` | |
| 3 | Provide contact details of person responsible for benchmark | 15 | [`GOVERNANCE.md`](GOVERNANCE.md) (owner); [`../CITATION.cff`](../CITATION.cff); the paper's title page | |

## What would raise the score

In order of points available, and none of it done here:

1. A model result with a reported interval (documentation 17, design 12): needs
   a completed forward window with a model entrant.
2. A practitioner review and a practitioner baseline (design 5 and 10): needs
   people recruited and timed.
3. Peer review (documentation 18).
4. Croissant metadata and a persistent identifier for the datasets
   (documentation 9 and 10): blocked on the unresolved redistribution rights,
   since a persistent identifier presumes the data can be deposited.
5. One replication script verified against the frozen evidence
   (implementation 7).
