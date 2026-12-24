# CI/CD

Plamenu uses Forgejo Actions on Codefloe for contribution checks and optional,
manually requested release workers. Release preparation, testing, signing, and
publication can all run locally.

## Contribution checks

[checks.yml](https://codefloe.com/plamenu/plamenu/src/branch/main/.forgejo/workflows/checks.yml) runs on pull request changes,
pushes to `main`, and manual dispatch. New runs cancel older checks for the
same branch or pull request.

| Job | Checks | Timeout |
| --- | --- | --- |
| `quick` | Rust formatting, shell lint, YAML/TOML/Python syntax, Python lint and formatting, dependency policy, secret scanning, public-tree rules, DCO trailers, and seed-version changes | 5 minutes |
| `clippy` | `cargo clippy --locked --workspace --all-targets -- -D warnings` with `SQLX_OFFLINE=true` | 10 minutes |

Clippy waits for `quick` to pass, avoiding compilation when a static check
already fails. Both use AMD64 workers. The quick job allows two Cargo jobs.
Clippy uses one because checking the server and database crates together can
exceed the worker's 7 GiB memory limit. It checks test and benchmark targets
without executing them. Committed SQLx metadata removes the need for a database.
Contribution jobs receive no release or deployment secrets, and checkout does
not persist credentials.

Tool versions and Actions revisions are pinned. Rust tools and Clippy output
are cached by toolchain, with the compilation cache also keyed by `Cargo.lock`.
Only non-PR runs on `main` save caches. The compilation cache includes compressed
dependency downloads and is saved only below a 1 GiB uncompressed limit.
Installing `zstd` before restore and save keeps the cache format consistent.

Quick checks also verify the source hashes in the browser/E2E inventories and
audit federation direction pairing. These are static checks, with no browser,
database or peer startup. Manual verification and release static checks invoke
the same portable standalone Python/JavaScript gate, including benchmark-grader
and E2E helper regressions. Its report identifies the portable profile and any
scanner skips; it does not claim full product qualification. See
[development](DEVELOPMENT.md#choose-a-check) for dependencies and the full
standalone profile, including the owned FUSE test.

Manual verification compiles the ordinary program and tests through nextest
using the committed offline query metadata. Its final online SQLx preparation
checks every workspace target, including benchmarks, and verifies freshly
generated query metadata. A separate `cargo check --all-targets` before that
pass would repeat the same target checks and is omitted.
The original compatibility targets for grouped integration sources have
`test = false`. The pinned Cargo toolchain excludes these standalone duplicates
from `--all-targets`; their grouped targets still include the same sources and
queries. Explicit `--test NAME` remains available without extra features.

The repository protection configuration in
[ci/codefloe-settings.json](https://codefloe.com/plamenu/plamenu/src/branch/main/ci/codefloe-settings.json) requires both PR
statuses before merging into `main`, including for administrators. Direct and
force pushes are disabled, and signed commits are required. The `maintainers`
team controls `v*` tags. DCO
trailers and cryptographic signatures are separate checks: CI checks trailers;
authored commits must also be signed and their signatures verified. Only
fast-forward pull-request merges are enabled so Codefloe cannot replace them
with unsigned forge-generated commits. New-branch
pushes and rewritten root commits check the complete history. A root commit introduces the benchmark
seed; later dataset changes still require a seed-version bump. Manual checks
also work when the selected commit has no parent.

Secret scanning retains the standard detectors. `.gitleaks.toml` excludes only
reviewed fixture values in specific files, so exclusions survive rewritten
history without hiding new credentials in those files.

## Local verification and releases

`./dev release` owns the release pipeline. It runs locally by default: source
checks, disposable database tests, compilation and packaging, and an
install/restore drill against the resulting image. `./dev release --publish`
adds local signing and publication of those same bytes. See the
[release procedure](RELEASING.md) for prerequisites and one-time configuration.

The Python federation fleet is developer-specific and omitted by default;
`--skip-e2e` makes that explicit. Calibrated timing benchmarks are also optional
because their thresholds depend on the designated machine. Application tests,
SQLx checks, documentation checks, budget unit tests, and the container restore
drill do not depend on that developer setup. Automatic contribution checks
alone do not establish that a release was tested.

## Optional release workers

[release-worker.yml](https://codefloe.com/plamenu/plamenu/src/branch/main/.forgejo/workflows/release-worker.yml)
is manually dispatched by `./dev release --arm64-on codefloe` or
`./dev release --checks-on codefloe`. Pushes, pull requests, tags, and schedules
do not start release jobs. The client supplies the source/settings, reconnects
to pending requests, downloads results, and validates the returned source and
hashes. Operators do not copy API IDs, manifests, or evidence files.

| Stage | Worker | Result | Timeout |
| --- | --- | --- | --- |
| Build and restore | Docker, native AMD64 or ARM64 | Installation archive, source archive, tested runtime image, metadata | 90 minutes |
| Static checks | Debian Trixie, AMD64 | Same static checks used locally, with logs | 90 minutes |

Both stages execute the same Python implementation as local preparation.
The optional BuildKit container has a two-CPU quota, 6 GiB RAM limit, and a
12 GiB memory-plus-swap allowance. This leaves room within the observed 7 GiB
job memory limit for the worker coordinator. The latter depends on existing worker swap;
it does not allocate swap. The GNU-hosted Rust toolchain targets musl with
Thin LTO and 16 codegen units to reduce peak compiler memory. Compilation still
uses two Cargo jobs. These worker limits are not local-machine
requirements. Every release targets Linux AMD64 and ARM64; local builds can use QEMU and
workers must execute natively on the requested architecture.

The worker uploads one automatically retrieved bundle with a requested
three-day retention period. Once downloaded, its local copy has no forge
expiry dependency. Missing, expired, or mismatched results stop that stage;
repeating it locally is supported. Worker jobs have no signing or registry
credentials, do not publish, and do not use contribution compilation caches.
Release jobs are serialized and never automatically cancelled by newer jobs.

## Credentials and trust

Local preparation requires no forge credentials. Optional workers need a token
for the selected repository's Actions API. Local publication needs repository
and package access, an encrypted Cosign key, and a configured Git SSH signer.
The [release configuration](RELEASING.md#publishing-setup) names those files;
private keys remain on the publishing machine. Contribution jobs receive none
of these credentials. Repository and package-owner privacy are checked before
private uploads; public destinations require explicit local configuration.

Release trust is pinned in `release/cosign.pub` and `release/allowed-signers`.
The signed manifest binds the release files and automatic check summary; the
signed version tag identifies the source. Assets are read back and verified
before the release draft is finalized. Known conflicting versions are refused.

## Deployment

Deployment is a separate manual operation with environment-specific access.
`./dev deploy-staging` builds and deploys to the configured staging environment,
checks health, and retains the previous binary for rollback. It is independent
of Codefloe CI. Staging defaults to the optimized `iteration` profile, with
LTO disabled, 64 codegen units and incremental compilation. Worker supervision
still uses panic unwinding. Set `PLAMENU_STAGING_PROFILE=deploy` to use the
shipping profile. Benchmark qualification must use the same profile as the
staging binary; results from another profile do not qualify deployment.
Dedicated `PLAMENU_STAGING_RUSTFLAGS` defines the compiler flags, with an empty
default for portable builds. Staging rejects conflicting Cargo profile, encoded
flags, incremental and compiler wrapper overrides, and binds its output to
`target/`. Performance qualification also binds the target and compiler flags. Local
Cargo builds use the available CPU count unless `CARGO_BUILD_JOBS` is set.
Development and test profiles omit debug information and retain incremental
compilation and optimized crypto/image dependencies. `./dev docs-deploy` builds and checks locally, pushes a signed
commit of generated content to the separate `plamenu/docs` repository, and
verifies the public site. When docs
hosting is enabled in local release configuration, `./dev release --publish`
uses the same operation after publication, from the captured release source.
A hosting failure can be retried independently. See
[Pages deployment](RELEASING.md#codefloe-pages).
