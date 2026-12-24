# Benchmarks

Use these benchmarks to investigate request cost, database round trips, and
contention. Both drivers call the Axum router in-process against the persistent
`plamenu_bench` database on the development PostgreSQL server.

| Driver | Measures | Command |
| --- | --- | --- |
| `hot_paths` | Serial request latency, read query counts, and response sizes | `./dev bench` |
| `contention` | Concurrent posting, reads during writes, and sign-in bursts | `./dev bench-concurrency` |

## Run and grade

From the repository root, with the development environment configured:

```sh
./dev bench
./dev bench-check --strict
./dev bench-concurrency
```

Run the drivers sequentially, without competing builds, tests, or peer
provisioning. Initial compilation and database seeding add time before
measurement. The `dev` wrapper supplies `DATABASE_URL`; a bare `cargo bench`
needs it exported explicitly. Use only the development database server: the
harness creates, updates, and sometimes rebuilds its `plamenu_bench` database.
The wrappers pass `--no-default-features` to avoid Cargo building the unused
server executable alongside each benchmark. The default `cli` feature gates
only that executable; the benchmark uses the same complete server library.
Normal builds, integration tests and release packaging keep `cli` enabled.
For a bare invocation, use `cargo bench --locked --no-fail-fast
--no-default-features -p plamenu --bench hot_paths` (or `contention`).

For a focused investigation:

```sh
PLAMENU_BENCH_READ_CASE=api/home_sparse ./dev bench
./dev bench-check --filtered
```

This exact read-case selection drives both preparation and Criterion. Only the
selected case receives the metrics pre-pass and all 128 setup requests; the
shared dataset, fixture validation, body/content assertions, sample count and
warm-up/measurement windows remain unchanged. Unknown IDs fail. It cannot be
combined with Criterion arguments other than `--noplot` (and Cargo's `--bench`),
so a second filter or a changed measurement mode cannot disagree with the plan.
The manifest records the focused ID. Full grading and release evidence reject
it even if other result files on disk appear fresh.

The existing regex form `./dev bench -- api/home` remains available and retains
whole-inventory preparation; use the explicit selection above to avoid that cost.
Set `PLAMENU_BENCH_DIAGNOSTICS` to a private output directory to save the
untimed response bodies and print SQL events during the metrics pre-pass.
The `counted request:` marker separates each measured request from its warm-up.
Diagnostic output is disabled during Criterion timing; sample counts, response
assertions and measurement windows stay unchanged.
Custom Criterion arguments are recorded and require diagnostic `--filtered`
grading. Qualifying full runs use the default mode, with only `--noplot` allowed;
test/list modes, filters, and changed calibration cannot qualify using leftover
measurements. This also applies when saving or comparing diagnostic baselines.

Filtered grading allows missing measurements and an unmeasured ratio partner.
A measured benchmark still needs a budget. Filtered runs do not produce release
records. `--no-record` grades without writing a record; `--allow-stale` permits
comparison with a run from another revision, for investigation only.

Before validating arguments or preparing fixtures, the driver replaces the latest
manifest with a unique `running` attempt. Only normal completion publishes
`complete`; setup failures, interruptions and manifest write errors cannot reuse
an earlier pass. Manifests are retained under `plamenu-runs/` beside Criterion's
output. Standalone grading requires this boundary and measurements between its
start and completion, including for `--filtered` and `--allow-stale`. Older
standalone manifests need a new run; historical committed records retain their
separate revision, workload and calibration validation. `CRITERION_HOME` (before
`CARGO_TARGET_DIR`) selects the same directory for measurements and manifests;
pass that directory explicitly to `bench-check --criterion-dir` when overriding it.

## Dataset

The synthetic dataset contains about 61,000 remote accounts across 4,500
domains and 450,000 statuses, plus 300 local accounts. It includes replies,
groups, polls, events, articles, media, tags, moderation state, and interactions.
The five fixture accounts exercise different workloads.

| Account | Workload |
| --- | --- |
| `bench_sparse` | Ten author follows and a followed hashtag |
| `bench_dense` | About 1,500 follows, lists, filters, blocks, mutes, and notifications |
| `bench_popular` | About 12,000 followers and 2,000 posts |
| `bench_writer` | Posting to 5,000 followers across shared inboxes |
| `bench_moderator` | Staff report notifications and private music playlists |

These disposable accounts use `bench-password`. Query `SELECT key, value FROM
bench_seed` for fixture IDs; IDs change on reseeding.

The dataset is defined in
[`seed.rs`](../crates/server/benches/hot_paths/seed.rs). A run reuses it when
`SEED_VERSION` matches, cleans up previous benchmark writes, and checks its
shape and table counts. It refreshes planner statistics after migrations.
Tag vocabulary workers also reuse one physical connection, with each tag still
committed separately. Existing tags retain their IDs, casing and moderation
metadata. The worker releases its connection before ensuring the final benchmark
tag.

Each preview-card seed worker reuses one physical connection. Card upserts and
status attachments remain separate autocommit statements; cache invalidation,
provider policy and the usage rollup retain their existing behavior.
Run cleanup also removes retained discovery identities for the three disposable
`bench-peer.invalid`, `bench-purge.invalid` and `bench-search.invalid` origins;
seeded and unrelated retained metadata stays intact. A missing pristine row-count
baseline fails instead of disabling drift checks.
To rebuild it explicitly:

```sh
PLAMENU_BENCH_RESEED=1 ./dev bench
```

## Coverage and limits

| Group | Main cases |
| --- | --- |
| `api` | Timelines, threads, notifications and request previews, filters, Lemmy posts, comments, community and private-message lists, staff accounts and reports, Subsonic playlists, profiles, relationships, search, and trends |
| `write` | Posting, replies, edits, deletions, interactions, and signed inbox ingestion |
| `web` | Home, profile, thread, notifications, lists, explore, and the discovery server, people, post and video pages |
| `ap` | Actor, followers, outbox, Note, and replies documents |
| `stream` | Routing a status to one or fifty subscribers |
| `db`, `db_jobs` | Account posts, account purge, trends refresh, delivery, link crawling, and post cleanup |
| `micro` | Request signing, proof signing and verification, and rendering a status page |

Read cases have an untimed pass that checks response content and counts SQL
statements and response bytes. Mutation cases check their resulting data.
The benchmark definitions and [`budgets.toml`](budgets.toml) list individual cases.

Before each read case enters Criterion, the driver also sends eight setup
requests per configured pool connection (128 requests for the current limit of
16). Every response must succeed, be fully consumed, and satisfy the case's
body-size floor and required content. This fixed, bounded setup gives
connection-local prepared plans time to mature; it does not prove that every
connection chose a generic plan. It does not force PostgreSQL's plan mode or
change the measured request, dataset, pool settings, sample count, or existing
warm-up and measurement windows.

The run manifest keeps the setup request count, pool limit, first and last
setup request latency, and total setup time in `read_bootstrap`, separately from
Criterion measurements. These observations follow the existing metrics
pre-pass; they describe per-case setup, not a cold server's first request.
They are never used as qualifying medians. An explicit `PLAMENU_BENCH_READ_CASE`
run prepares only its selected read case; the ordinary full run and legacy
Criterion CLI filters retain preparation for every declared read case.

`write/inbox_update_note` measures subsequent edits: every target receives an
untimed first edit before sampling, with both original and updated snapshots
checked afterwards. Account purging warms up for three seconds before the
normal two-second measurement window. Other jobs use the default one-second
warm-up and two-second measurement window. The cleanup sweep starts with a
truncated delivery queue and must delete a full batch of 50 statuses per call.
Link-crawl and delivery drains require full 20-job batches and verify the
remaining queues after sampling. Their fixture capacities include warm-up
iterations; increasing queue capacity does not change the link-crawl target set.

The favourite write uses 24 equal-sized samples over six seconds. Each request
interacts with a distinct remote status. The earliest sample in the former
linear schedule covered only six targets, and two full runs exceeded 15%
median absolute deviation. The latency and dispersion limits stay in force.

The signed-in and anonymous thread cases each require all 41 rendered cards
from the 100-reply fixture (the focus and one page of replies). Two separate
database cases, `db/seen_bell_custom` and `db/seen_bell_generic`, measure the
navigation bell with at least 1,000 notifications already read. They force the
respective PostgreSQL plan on one connection and move the marker only inside
a transaction that is rolled back. The router benchmarks keep the server's
ordinary plan selection.

The sparse people directory crosses 64 ineligible journey entries before it
can render 20 cards. The Lemmy cases assert 20 comments, communities and
private messages each. The report inbox requires 20 moderator action links.
The playlist index counts accessible songs and their whole-second durations,
including repeated entries. The signed gallery Create sends 20 distinct
remote images plus a duplicate. After timing, the harness checks that each
distinct image produced one attachment and one download job.

The router runs without a listening socket, HTTP parsing, or TLS. The dev
PostgreSQL configuration disables fsync, outbound delivery is stubbed, and
rate limiting is disabled. ActivityPub GETs are unsigned with authorized fetch
disabled; signed inbox tests do not measure the GET authentication path.

The suite does not measure deployment throughput, network latency, cold start,
or production tail latency. Media serving, OAuth token exchange, concurrent
signed inbox bursts, and most background workers have no benchmark here.
Seeded translations, tombstones, and HLS segment rows do not establish coverage
of the routes that read them. Live-stream media is only sparsely represented.

Compare runs on the same machine and dataset. Inspect confidence intervals,
dispersion, and host load before attributing small timing changes to code.
Query counts can reveal extra database work even when latency stays within
budget. Use [`NPLUS1_INVENTORY.md`](../docs/NPLUS1_INVENTORY.md) to locate known
per-item queries; counts alone do not identify their cause.

The [November 2026 audit](../docs/PERFORMANCE-2026-11.md) compares four
populated read paths before and after batching. Seed v5 adds 80 verified
directory sources, 79 with cached icons, and pauses acquisition; the page
renders 20 cards. The new API cases reuse the existing group, inbox and filter
fixtures. Untimed response checks count the posts, previews, filters, rules
and server cards so a partially empty response cannot pass as an improvement.

## Hot-path budgets

`./dev bench-check` grades fresh Criterion output against `bench/budgets.toml`:

| Field | Check |
| --- | --- |
| `ms` | Median latency stays below the configured ceiling |
| `queries` | SQL statement count cannot increase; a decrease warns to recalibrate |
| `bytes` | Response size stays at or below 1.15 times the configured value |
| `ratio`, `ratio_of` | Median latency divided by a named partner's median stays below the ratio ceiling |
| Dispersion | Median absolute deviation divided by median stays at or below 15% |

Latency and ratio headroom below 25% produces a `TIGHT` warning. `--strict`
fails on warnings too, including reduced query counts and missing query or
body-size budgets for measured read cases. `known-bad` entries are shown
separately and excluded from ordinary grading; release validation rejects them.

The grader ignores measurements older than the run's start. Full grading
requires every budgeted case to have a fresh measurement and rejects a
revision mismatch unless `--allow-stale` is set.

## Contention scenarios

The driver uses half the available CPU parallelism, with at least two workers:

- **Fan-out:** concurrent posts, with exact post and delivery-job counts and
  distinct recipient counts checked afterwards.
- **Mixed read/write:** half the workers read the dense account's home timeline
  while the rest post. Latencies and request counts describe the reads; HTTP
  failures from both readers and writers fail the scenario.
- **Credential burst:** concurrent web sign-ins, including password hashing
  and its concurrency limit.

Each compares concurrent median latency with a serial baseline. The default
ratio ceiling is `1 + 0.28 × (workers − 1)`. Request failures and failed data
invariants also fail the run. Each router request has a 30-second response
timeout.

Investigation controls are `PLAMENU_BENCH_CONCURRENCY`, `PLAMENU_BENCH_POSTS`,
`PLAMENU_BENCH_READS`, `PLAMENU_BENCH_LOGINS`, `PLAMENU_BENCH_SERIAL`, and
`PLAMENU_BENCH_RATIO_BUDGET`. Optional release timing validation requires the
machine and workload in [`release-policy.toml`](release-policy.toml).

## Change a benchmark or budget

Add a budget with each new benchmark. Preserve the workload's meaning: fixture
writes must not displace seeded posts from measured pages or change trends.
Use private throwaway targets for destructive cases and fail when their pool
is exhausted. Add cleanup to `reset_run_residue` and a shape assertion where
needed.

Bump `SEED_VERSION` when changing the dataset. The CI diff check enforces this;
a change that cannot affect the dataset can explain that with
`SEED-SHAPE-UNCHANGED` on a changed line. Recalibrate after changing the machine
or dataset, and lower affected budgets after an optimization. Explain budget
increases in the change review: what extra work is required, or what was wrong
with the calibration. A failing run alone is not a reason to raise a ceiling.

## Notifications page calibration (27 October 2026)

`web/web_notifications` now renders 40 notifications; its original July 2026
calibration rendered 20. The old 153,452-byte baseline and 18.6 ms ceiling
therefore described a different page workload. These are regression baselines,
not independently established limits on acceptable user experience.

Two serial focused measurements of the current page returned 322,478 bytes
and 52 SQL statements, with medians of 18.435 and 18.291 ms. Both retained
40 notifications, 30 full post cards and all 264 forms. The new raw-body
baseline is 322,478 bytes, with the existing 15% allowance (370,850 bytes).
The latency ceiling follows the original calibration convention: twice the
larger measured median, rounded up to 0.1 ms, giving 36.9 ms. Strict grading
still requires 25% latency headroom, making its effective limit 27.675 ms.
The SQL ceiling remains 52.

Repeated control markup compresses well, but raw HTML size does not measure
compressed network transfer or browser rendering cost. Keep those distinctions
when reviewing future growth. This recalibration changes no workload, controls,
sample counts, timing windows or coverage requirements. The focused measurements
support this calibration only; they do not qualify a full gate or release.

## Native media account-purge calibration (11 October 2026)

The Songhive parity change adds required account/status erasure cascades for
native Music, Webmentions and notification delivery. A rollback-only diagnostic
on the calibration machine (Intel Core i7-11700F, x86-64, PostgreSQL 18) used the
existing purge footprint: five statuses, eight tag usages and three preview-card
usages. Ten `EXPLAIN (ANALYZE, BUFFERS, TIMING, FORMAT JSON)` deletes each rolled
back to the same savepoint. The final warmed sample measured 44 newly required
foreign-key triggers at 0.577 ms, within a 3.743 ms total delete. These cascades
check and remove private media/delivery state even for an account with no Music.

Only `db_jobs/purge_account` adds that measured fixed work to its existing
5.21 ms ceiling, yielding 5.79 ms. The workload, query ceilings and strict 25%
headroom requirement are unchanged. This is a calibration for required extra
integrity/privacy work; it does not increase other hot-path budgets. The simpler
fresh capture after owner locking is retained, with regression checks for managed
file cleanup, private metadata deletion, foreign metadata preservation and
idempotence. Final timing acceptance still requires the strict benchmark gate.

## Account erasure calibration (10 November 2026)

With the same five statuses, eight tag usages and three preview-card usages,
14 new foreign-key triggers fired compared with the October schema. The
account cascade now checks discovery, hosted media, notification contexts,
uploads and bookmarks. The status cascade also checks remote video presentation
for each of the five statuses. A media inventory trigger added during the same
period did not fire on this footprint.

The first ten rollback-only deletes after one warmup measured 0.193 ms median
for those additional triggers combined. The first five consistently cost more.
A second trial on the seeded PostgreSQL 18.4 database discarded eleven deletes
before measuring twenty. Their median was 0.076 ms. Adding the steady-state
cost to 5.79 ms gives a 5.87 ms ceiling, rounded to the nearest 0.01 ms.
The strict headroom requirement remains 25%. The
[per-trial timings](investigations/2026-11-10-wide.json) identify the measured
trigger set and the comparison schema.

## Keep results

A passing full hot-path run is recorded under `bench/results/` unless recording
is disabled or the measured tree was dirty. The contention driver also writes
JSON records, including failed scenarios; inspect their outcome before using
them as evidence. Keep the checkout unchanged throughout measurement and
recording.

Records include the revision, machine, seed version, and measurements.
Criterion's detailed output under `target/criterion/` is temporary; its
`--save-baseline` and `--baseline` options support local comparisons.

Release timing checks are opt-in: `./dev release --with-performance` runs and
strictly grades both complete workloads on the calibration machine, retaining
the reports automatically. No manual report selection or commits are needed.
Other builders omit this machine-specific check; see the
[release procedure](../docs/RELEASING.md). `scripts/check-performance-evidence.py`
remains a separate tool for auditing historical committed records.

## Search diagnostics

See [Search performance and relevance checks](../docs/SEARCH_BENCHMARKS.md)
for the measured comparison and caveats. All commands below are local
investigations. They write disposable data, are deliberately separate from
release qualification and require a dedicated development PostgreSQL server.
Run one workload at a time. Keep local config, logs, session cookies, trial
bodies and database dumps private.

### In-process comparison

Use the same Rust toolchain, target, build profile, seed version 10 and
PostgreSQL settings for each version. Check out `973ede6c` in a temporary
directory for the control and apply [the probe patch](investigations/search-s0.patch)
there. The patch adds four HTML cases and makes the 900 planted test notes
public so they exercise eligible post search. They retain their old dates
and low IDs. The original unlisted notes no longer populated that arm.
The control server code stays intact. The candidate additionally labels one
old note as an eight-minute video and adds an inert personal app. These are
run fixtures cleaned alongside the other planted cases.

Use separate, identically seeded copies of `plamenu_bench` for the two
migration ledgers. Preserve a snapshot of the control after planting the
fixtures and before any server background workers run. The SQL diagnostics
below call it `plamenu_s0`. Do not downgrade a migrated copy by modifying its
ledger. Use a new output directory on every pass. Alternate which build
runs first in each pair.

```sh
out="$(mktemp -d)"
CRITERION_HOME="$out" cargo bench --locked --no-fail-fast --no-default-features \
  -p plamenu --bench hot_paths --profile iteration -- --noplot '^(web|api)/search'
python3 bench/bench_budgets.py --filtered --strict --criterion-dir "$out" --no-record
```

Grade the candidate with the candidate budgets. Compare the original
HTML cases at their original card counts. Criterion's setup also inspects
unselected routes. The JSON manifest records query counts, bytes and the
128-request setup. Use `cargo test --locked -p plamenu --test web
--no-fail-fast search_ranking -- --nocapture` for the graded fixture
results. No user search text is needed.

For a fixed amount of Home and fan-out work, add two concurrent searchers.
The optional branch runs three pairs and prints per-phase measurements.
Leaving the variable unset runs the normal contention driver.

```sh
PLAMENU_BENCH_SEARCHERS=2 PLAMENU_BENCH_CONCURRENCY=4 \
  PLAMENU_BENCH_POSTS=8 PLAMENU_BENCH_READS=16 \
  cargo bench --locked --no-fail-fast --no-default-features \
    -p plamenu --bench contention --profile iteration
```

### Disposable HTTP fixtures

The example expects `DATABASE_URL` to point to a loopback development
database on the isolated cluster. Its final component is the database name
with no query parameters. Keep the benchmark database closed during a copy.
The fixture SQL defers seeded jobs, disables cleanup policies and prevents
dummy actors from scheduling key repair. Never run it on a real instance.

```sh
base="${DATABASE_URL%/*}"
psql "$DATABASE_URL" -Xv ON_ERROR_STOP=1 \
  -c 'CREATE DATABASE plamenu_s0 TEMPLATE plamenu_bench' \
  -c 'CREATE DATABASE plamenu_search_control TEMPLATE plamenu_s0'
psql "$base/plamenu_search_control" -Xf bench/search_fixtures.sql
psql "$DATABASE_URL" -Xv ON_ERROR_STOP=1 \
  -c 'CREATE DATABASE plamenu_search_candidate TEMPLATE plamenu_search_control'
sqlx migrate run --database-url "$base/plamenu_search_candidate" --source crates/db/migrations
psql "$base/plamenu_search_candidate" -Xv ON_ERROR_STOP=1 -c ANALYZE
psql "$DATABASE_URL" -Xv ON_ERROR_STOP=1 \
  -c 'CREATE DATABASE plamenu_search_skew TEMPLATE plamenu_search_candidate'
psql "$base/plamenu_search_skew" -Xf bench/search_skew.sql
```

Build each CLI with `cargo build --locked -p plamenu --bin plamenu
--profile iteration`. Give the copies different private config files,
encryption secrets, media directories and listener ports. Set the domain to
`search.plamenu.local` and bind only to loopback. Start the original binary
on 8501 against `plamenu_search_control` and the candidate on 8503 against
`plamenu_search_candidate` with `plamenu --config FILE serve`. Start the
larger fixture separately on 8533. It adds 1.5 million originals from one
author. Use disposable accounts only. The HTTP driver authenticates as the
seed's sparse and dense members and checks the returned page before timing.

```sh
python3 bench/search_http.py --control-port 8501 --candidate-port 8503 \
  --rounds 3 --samples 334 --output "$out/http.json" \
  --samples-output "$out/http.jsonl.gz"
python3 bench/search_http.py --candidate-port 8533 --rounds 3 --samples 334 \
  --cases mixed,common,miss,filtered,negative,posts,letter,setting,suggest,page \
  --output "$out/skew.json"
```

On Linux supply `--control-pid`, `--candidate-pid` and `--postgres-pid`
for resource measurements. PostgreSQL needs a dedicated cgroup v2. If the
app shares that cgroup, its work is already included. Optional gzip sample
rows are arrays of run index, task, elapsed ms, queue ms, response bytes,
outcome and item count. Reports retain non-success outcomes and the
command exits nonzero on them. Performance percentiles include failures.
The separate successful-only p95 helps identify fast partial responses.

### Browser and interaction checks

Install the pinned packages with `npm --prefix accessibility ci
--ignore-scripts`. Run `node bench/search_proxy.mjs 8502` and
`node bench/search_proxy.mjs 8504` in separate local processes. These
loopback adapters preserve the canonical Origin and remove compression.
Use a separate browser context for each build. Set `CHROME` to the
installed Chrome executable or omit the executable option for Playwright's
Chromium. The latency setting uses Chrome DevTools network emulation.
The 320 px phone profile emulates width, without CPU throttling.

```sh
node bench/search_browser.mjs --control http://search.localhost:8502 \
  --candidate http://search.localhost:8504 --executable "$CHROME" \
  --rounds 3 --samples 334 --rtt 30 --output "$out/browser.json"
node bench/search_interactions.mjs --candidate http://search.localhost:8504 \
  --executable "$CHROME" --rounds 3 --samples 25 --rtt 30 \
  --output "$out/interactions.json" --write-fixtures
```

The first command measures actual Enter submissions, including the web
form's redirect, and a debounced suggestion. Select a subset with
`--profiles desktop,phone,column,no-script,phone-no-script`. The second
exercises typing, chip removal, local feedback for remote lookup, pending
edits and 11 saved columns. It intercepts the outgoing lookup and deletes
its own saved searches. It measures local feedback only. Use
`e2e/tests/test_search.py` against the isolated peer for real resolution.

### Load, interruption and maintenance

Use a fresh copy for each load test. Enable rate limiting on each disposable
copy and restart the servers. `--write-fixtures` publishes private posts.
`--shared-load` writes on both ports and uses only searches that exist in
both versions. The default load mix includes suggestions and paging. Each
step pairs a control of two dense Home requests and one sparse post per second
with the same traffic plus the specified number of search clients. Requests
are paced independently of response time. The final low rate tests recovery.

```sh
python3 bench/search_http.py --control-port 8501 --candidate-port 8503 \
  --load 1,4,8,1 --shared-load --seconds 20 --rate 1 --rounds 3 \
  --write-fixtures --output "$out/shared-load.json"
python3 bench/search_http.py --candidate-port 8503 \
  --load 1,4,8,16,32,48,64,96,128,1 --seconds 30 --rate 1 --rounds 3 \
  --write-fixtures --output "$out/load.json" --samples-output "$out/load.jsonl.gz"
```

The two database probes need Python with psycopg 3. The interruption test
locks the fixture caption table, disconnects a client, fills the retrieval
permits and checks a settings request, a queued request and recovery. Match
`--readers` to the configured permit count. Run this separately from other
measurements. The maintenance probe creates random database copies of
`plamenu_s0` and drops only copies it successfully created. It times SQL
migration bodies and a conflicting writer lock, then compares WAL and
elapsed time for the same write batches. On a private Docker bridge set
`PLAMENU_BENCH_DOCKER=1` for the maintenance run.

```sh
DATABASE_URL="$base/plamenu_search_candidate" python3 bench/search_backpressure.py \
  --candidate-port 8503 --readers 5 --rounds 3 --lock-fixtures \
  --output "$out/pressure.json"
python3 bench/search_maintenance.py --rounds 3 --rows 10000 --output "$out/schema.json"
```
