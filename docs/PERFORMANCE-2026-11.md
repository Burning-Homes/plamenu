# November 2026 performance audit

On November 10, the full seed 10 run qualified all 87 hot paths, including
54 routed SQL and response-size checks, and all three contention scenarios.
[Latest qualification and inventory results](#seed-10-release-qualification)

This pass traced SQL-bearing loops through the server's request handlers, shared
entity renderers, database helpers, federation ingest and workers. A loop over a
batch already loaded by SQL is not an N+1. The candidates below issue additional
statements inside the loop, or fetch data the caller discards.

## Shape of the instance

A read-only staging sample on November 9 found approximately 207k statuses, 42k
accounts, 556k favourites, 21k media attachments and 259k retained discovery
identities (PostgreSQL live-row estimates). The discovery directory had 80
verified, enabled, directory-capable sources and 79 cached icons (median 4,489
bytes). The catalogue had 5,528 profiles, 748 communities, 1,735 posts and 537
videos. No account had custom filters at sampling time: the dense filter
benchmark measures supported client behavior, not current staging traffic.
These are aggregate sizes, not request frequencies or production latency.

## Measured results

| Focused router case | Response workload | SQL statements before → after | Median before → after | Speedup |
| --- | --- | ---: | ---: | ---: |
| `api/lemmy_community_posts` | 20 community posts | 805 → 10 | 210.88 → 19.01 ms | 11.1× |
| `api/notification_requests` | 30 notification requests and previews | 1,065 → 69 | 149.72 → 17.53 ms | 8.5× |
| `web/discovery_servers` | 20 server cards (19 cached icons) | 79 → 16 | 31.67 → 3.33 ms | 9.5× |
| `api/filters_v2` | 25 filters with 50 keywords | 54 → 6 | 5.32 → 0.74 ms | 7.2× |

The [measurement record](../bench/investigations/2026-11-09-read-paths.json)
includes response sizes and median confidence intervals. These are local
Criterion medians, not production response times: Intel Core
i7-11700F, PostgreSQL 18 over loopback, optimized Cargo `iteration` profile,
16 connections, 128 preparation requests and 20 samples per case. Each pair ran
serially against the same v5 data; all four runs on the original application
preceded the optimized runs. The new latency ceilings start at twice the
optimized median, rounded up to a tenth of a millisecond; SQL ceilings use the
observed statement count. Ordinary host load makes small timing differences
less conclusive than the reductions in round trips.

The filter JSON and all 30 notification requests were byte-identical. The
directory HTML was identical after substituting the per-run CSRF token. For
Lemmy, resolving typed post, community and creator aliases to the stable
ActivityPub URIs in each response made the entire JSON document identical,
including order, viewer state, counts and cursor. No bytes were removed from
the workload to obtain the speedups.

All four original measurements fail their new SQL ceilings; all four optimized
measurements pass focused strict grading. Route tests cover both sides of the
permission boundary: hidden previews stay null, a silenced server's icon cannot
be fetched directly, and a filtered mixed Lemmy feed preserves the viewer's
vote, bookmark, subscription, read state and creator role. The filter index also
returns populated and empty child arrays on the correct parent.

## Reproduce the comparison

Use a disposable PostgreSQL 18 development server and the same checkout for both
runs. To reproduce the baseline, apply only the benchmark changes from this pass
to revision `a602f654`. Keep that binary, then build the optimized revision.
Use the same seed v5 database for both. The following selects one case; repeat
for each ID in the results table, with a separate Criterion directory each time:

```sh
PLAMENU_BENCH_READ_CASE=api/lemmy_community_posts \
  CRITERION_HOME="$PWD/target/lemmy-comparison" \
  ./dev bench --profile iteration -- --noplot
./dev bench-check --filtered --strict --criterion-dir "$PWD/target/lemmy-comparison"
```

Run the grader on the optimized revision; the baseline should exceed the new
ceilings. Set `PLAMENU_BENCH_DIAGNOSTICS` to a private directory to inspect
the counted SQL and compare the untimed responses. Web bodies contain session
CSRF tokens. Do not commit those dumps.

## Priorities

| Path | Finding |
| --- | --- |
| Lemmy post list | Each post renders a full Mastodon status for three viewer flags; also computes person and community aggregates whose counts are discarded. A mixed feed resolves boost targets and community attributions individually before rendering. |
| Discovery server directory | Up to 200 candidate sources, two instance policy reads per eligible candidate, then one full icon blob per displayed source just to decide whether to emit an image URL. |
| Mastodon v2 filter list | Two ordered child reads for every owned filter, even those with no rules. The existing v1 keyword and timeline matching paths already batch. |
| Discovery recommendations, topics and wider search | Up to 2,000 journey candidates are checked one by one until a page fills. Post cards recheck the author's listing consent; video cards reread details and recommendation eligibility. Wider search checks per-source readiness. Benchmark a sparse/rejected journey as well as a full page before batching: tombstones, consent withdrawal and per-user moderation must remain live. |
| Reply composer | Every unlocked signed-in thread fetches the viewer’s reusable uploads, even before opening the picker. Measure a large upload library and preserve the no-JavaScript form before changing when choices load. |
| Other Lemmy lists | Person details fetches up to `page × limit` account statuses and skips the offset in Rust; a deep page can transfer most of a prolific account’s posts. Comment rendering walks parents; community lists build aggregate and relationship views separately for each group. These require different fixtures than post feeds (deep threads, many groups). |
| Notifications | The request inbox serializes the sender and last status per request. Admin report notifications load each report and its authorized projection. Ordinary grouped notification fixtures do not exercise these branches. |
| Music clients | Subsonic playlist listings compute statistics per collection (including source visibility); download lists check container access and resolve each selected playable for up to 51 downloads. Use a library with many nonempty playlists and revoked sources before changing this. |
| Federation, storage and workers | Move replay and remote attachment ingest remain in the per-item inventory. Discovery acquisition loops also perform per-item durable admission/accounting under locks. HLS waits and progressive streaming loops include bounded waits or reads of actual payload, so eliminating awaits alone is not a useful target. |

The delivery queue had a separate investigation and active changes during this
pass. It needs a failure/recovery workload, distinct from serial request latency.

## What the database trace showed

* The 20-post Lemmy response issued 805 statements. It recalculated the same
  community's activity totals 20 times and ran the full status-rendering path
  for every post. The feed now fetches boost targets and attributions in sets,
  uses a projection of just the required post fields and viewer state, and loads
  accounts and engagement counts for the returned page. Filtering still precedes
  the page offset; mixed-feed cursors still refer to the original timeline row.
* Thirty notification requests with 30 previews issued 1,065 statements. The
  sender and status queries now run once per batch. The viewer's visibility is
  checked before the previews are rendered; an inaccessible preview stays null
  while the request and its sender remain visible.
* Twenty server cards issued 79 statements, including 21 federation and 21
  silence probes and 20 full icon lookups. Both policies are now applied to
  the bounded set of candidate domains; icon presence is fetched for the
  visible page and avatar fallback is looked up only where needed.
* The account avatar lookup was already one statement, but its OR between
  two URI membership tests defeated the URI index. On the benchmark DB,
  `EXPLAIN (ANALYZE, BUFFERS)` on the same 60 negative URI probes for
  both queries showed 65,367 accounts filtered and 8,129 shared buffers
  touched before, versus a bitmap scan of `idx_accounts_uri` and 3 shared
  buffers after. Both the custom and generic plans showed this difference.
  Execution buffers exclude planning. No index or migration was required.
* The dense filter list issued 25 keyword queries and 25 status-rule queries
  for 25 filters. Both child tables are now read for the whole set of owned
  IDs, retaining filter and child ordering and empty rule arrays.

The optimized-profile Clippy check also identified a 38,208-byte folder-scan
future embedded in the long-lived Music polling task. The worker now allocates
that future only after claiming a folder. This changes idle task storage; it is
not a measured reduction in process RSS or in active scan time.

## A query shared by timelines, threads and notifications

The four focused comparisons above end at `59079e91`. A subsequent unfiltered
run on that revision exposed a smaller regression with much wider reach: 27
of the 44 routed reads exceeded their existing SQL budgets. The media renderer
asked for audience and playback data once per status batch, including batches
with no attachments. Threads, quoted previews and federated timelines can
render multiple batches in a single request.

Audience fields now load in the same statement as the attachment's captions,
chapters and other extensions. A page without attachments skips that statement
entirely. The native branch still requires a row in `public_native_videos`; the
remote branch still selects eligible video attachments and suppresses expired
viewer counts. Composer upload previews do not request audience data. The
notification-request trace contained two of these queries, one per rendered
batch, hence the further reduction in its SQL ceiling from 69 to 67.

The v5 seed has roughly 171k attachments but no video audience rows. As a
separate planner check, a temporary table held origin reports for up to 1,000
distinct seeded video statuses; the measured page contained 20 video attachments.
`EXPLAIN (ANALYZE, BUFFERS)` returned 20 audience rows in both versions.
With a forced custom plan, the separate extension and audience lookups touched
75 + 82 shared blocks versus 125 combined; with a generic plan, 70 + 82 versus
122. These are shared-buffer accesses during execution, not physical reads.
The temporary table disappeared at disconnect. Native room, clip and audience
semantics are covered by integration tests rather than this synthetic plan.

## Thread rendering and the navigation bell

The thread page separately hydrated visible ancestors, the focus and visible
replies. All three use the same viewer. It now renders one ordered batch after
the existing visibility checks, splits it for display, and reuses the viewer
settings already loaded for the reply composer. The focused card keeps its
own translation, video history and moderation controls. The benchmark checks
all 41 cards; the regression test also opens a thread with a deleted ancestor
and an inaccessible direct reply.

The first combined render cut SQL on a signed-in thread from 95 to 54, yet its
median **rose from 19.82 to 228.82 ms**. An anonymous request dropped from 66
to 33 statements and from 11.79 to 9.50 ms. Tracing the signed-in request
identified a separate cost in the navigation bell, shared by all signed-in
pages. The original renderer could hit the same slow plan during preparation;
a fast warm median was hiding it.

PostgreSQL could join the notifications to the read marker *after* evaluating
sender and visibility policy. For a fully read account with 1,000 notifications,
the custom plan evaluated 1,000 historical rows and discarded 989 surviving
rows at the join. It touched 77,049 shared buffers; the generic plan touched
three. The query now uses the marker as a scalar index bound in both branches:
new notifications above the marker and explicit unread overrides below it.
Both custom and generic plans touched three buffers. Explicit read overrides,
filtered senders, per-kind delivery preferences and report visibility still
apply. No index or schema change was necessary.

With the indexed bell probe, the signed-in thread measured **16.56 ms / 54 SQL**
and the anonymous thread **9.20 ms / 33 SQL**. Both returned the same HTML as
the original after substituting the session CSRF token and mapping each unique
ALT popover's button and target to its corresponding ID. All 30 notification
requests remained byte-identical at **16.89 ms / 67 SQL**. Across all 44 routed
read cases, none exceeded its statement ceiling.

The [second measurement record](../bench/investigations/2026-11-10-shared-reads.json)
includes the unsuccessful intermediate trial and the forced-plan results.
On one prepared SQL connection, the custom plan's median across 20 timed
executions fell from 2,500.85 to 0.80 ms; the generic plan stayed fast (0.10
to 0.08 ms). These are direct database timings on a fully read inbox, not a
claim about typical web requests. All five final calibration cases passed the
strict filtered grader.

## Full run and verification

The [complete 76-case result](../bench/investigations/2026-11-10-full-hot-paths.json)
is diagnostic rather than release-qualifying. All medians were inside their
latency caps, all 44 routed reads met their SQL and response-size budgets, and
the mutation invariants passed. The favourite-write median went from 4.76 ms
on the preceding full run to 4.47 ms; its median absolute deviation was 0.68 ms
(15.21% of the median, above the 15% limit). The strict grader also reported
less than 25% latency headroom for ordinary API notifications (24.0%), account
purge (24.9%), rich inbox Create (11.4%) and inbox Delete (12.4%). The existing
limits for those cases are unchanged.

The [eight-worker contention run](../bench/results/contention-2475e6d9ad6c-20261109T205140Z.json)
passed all three scenarios: fan-out at 1.43× serial median, mixed reads/writes
at 1.30×, and sign-ins at 2.24×, all below the 2.96× ceiling. All 128 posts
reached exactly 1,850 inboxes each (236,800 queued deliveries).

Verification included SQLx integration suites for the affected API and web
routes, nonempty and hidden media fields, notification policy and overrides,
thread visibility and tombstones, and the Music folder worker with its real
encoder launcher. The Chromium directory journey also passed on desktop,
mobile, 320 px and with JavaScript disabled, including keyboard navigation,
pagination and retry. All 44 benchmark-grader tests passed. A final replay on
the original application with the same notification read marker produced the
same directory HTML as the final code, apart from the ephemeral CSRF token.

An isolated repeat of `write/post_favourite` passed strict filtered grading:
3.88 ms median and 3.12% dispersion. It is included in the full-run
diagnostic as a separate measurement; it does not convert the full run into a
pass. Clippy passed the touched targets in the audit checkout and the complete
workspace on local `main` with its existing uncommitted work.

## Follow-up sweep

The November 10 read-only staging sample found 8,565 retained discovery entries.
Of these, 6,293 were profiles or communities. Only 179 entries referred to a
stored account, across 50 accounts. The largest direct-message inbox contained
178 message references, and the largest remote attachment set contained 28
items. The median, 95th and 99th percentiles among statuses with remote media
were one, two and four. Of 20,706 remote media rows, 4,706 had no stored
original, thumbnail or caption. Staging held one moderation report and zero
music playlists at inspection time.

The new cases request entire client responses. The Lemmy fixtures check 20
nested comments, 20 communities and 20 direct messages from a 60-message inbox.
The discovery journey must advance past 64 newly ineligible candidates before
it can display all 20 cards. The gallery sends a signed ActivityPub Create with
20 distinct images and a repeated URL. Its postcondition counts both the
attachments and their processing jobs. Two further cases use an isolated
moderator with 20 reports and a music client with 20 private playlists. Each
playlist repeats an accessible track and references a second owner's private
track. The index must report exactly two songs and 24 whole seconds per list.

Lemmy now walks comment ancestry once per page, limits the rows carried back
from broad threads, and loads root posts, community policy, authors and viewer
interactions together. Person pages apply their offset in SQL. Search and
reply/mention inboxes use the same discussion data. The direct-message index
selects its page inside the viewer's existing conversation scope, avoiding a
query per historical message and a copy of an entire conversation for each row.

Profile and community browsing rereads current policy in slices of 64 stable
journey IDs. Source state, owner moderation, federation and viewer exclusions
are still checked, including when a cursor outlives a policy change. Only
visited entries can trigger global invalidation. Keyword filters need no status
lookup, and filters that pin specific statuses share a lookup for each slice.
Post and video cards have additional source and audience rules that still run
per candidate.

Notification senders and status authors share a viewer-specific account render.
Staff report embeds check current case authority together, retain anonymous
target-account rendering, and check the moderator's access to cited statuses.
The Subsonic index applies the existing track access rules before aggregating
native songs. Each playlist occurrence contributes its own integer duration.
Federated songs retain their normal source checks in bounded batches.

Declared and inline attachments use set inserts. Only newly inserted media can
enqueue work or receive a rendition ladder. Storage accounting skips events for
rows with no file, preview or caption on either side of the change. Remote
object invalidation still locks discovery settings and fences pending video
work, including when the signed Delete arrives before a catalogue entry exists.

Account erasure previously scanned discovery entries, emoji usage and reactions
to enforce foreign keys even when the owner had no rows. On temporary tables
with the sampled row counts and an absent owner, PostgreSQL touched 390, 13 and
10 local buffers respectively. The account indexes reduced those counts to
one, two and two. The discovery index covers only linked entries. The probes
used generic plans and included both local hits and reads.

### Measured effects

The table uses Criterion medians. Each read pair used the same seeded database.
The gallery timings include signature verification and the committed inbox
write. The release record below measures the final source across all workloads.

| Request | SQL before → after | Median before → after |
| --- | ---: | ---: |
| 20 Lemmy comments | 1,077 → 13 | 277.05 → 5.03 ms |
| 20 Lemmy communities | 106 → 7 | 28.50 → 5.89 ms |
| 20 Lemmy private messages | 166 → 7 | 20.99 → 1.90 ms |
| 20 eligible directory profiles | 799 → 33 | 85.33 → 6.56 ms |
| 20 staff report notifications | 695 → 46 | 114.13 → 16.55 ms |
| 20 Subsonic playlists | 410 → 13 | 68.00 → 1.85 ms |
| Ordinary notifications | 41 → 33 | 18.94 → 16.97 ms |
| Grouped notifications | 42 → 34 | 31.74 → 30.17 ms |
| Signed 20-image gallery | — | 24.00 → 4.40 ms |

The ordinary, grouped and staff-report notification bodies and the playlist
index matched byte for byte on seed 7. Lemmy comments and private messages
matched after resolving the per-run compatibility IDs to ActivityPub objects.
The community response includes rolling active-user counts. The two aggregate
implementations agreed for all 20 communities in a single database snapshot.
The directory's main content matched after normalizing its per-request tokens.
The [paired measurements](../bench/investigations/2026-11-10-wide.json) retain
source revisions, sample counts, bootstrap intervals and response sizes.

Incoming Delete also captures tag streams, local direct-message recipients,
conversation membership and public group retraction destinations in one indexed
query before the status cascade. It still gates that lookup on the verified
author and publishes the event after the deletion succeeds.

### Calibration checks

On the first full pilot, the 20 new directory-discussion replies occupied
**every slot** on the dense home timeline. The 42.6 KB page displaced the
previous 92.5 KB workload. Seed 8 uses authors outside the dense reader's
follow graph, backdates the discussion, and rejects either discussion marker
on the home page. A fresh seed 8 replay restored 33 SQL statements and a
92,525-byte response. Both it and the original control held 20 statuses, one
boost and six attachments. The dense timeline's previous ceilings were retained.

The deep context request still returned 40 descendants, 10 attachments and
zero ancestors on the old and new routes. Its SQL trace fell from 52 to 38
because the empty ancestor list no longer went through the status renderer.
The populated descendant list still runs through normal visibility checks.
The SQL ceilings for ordinary, grouped and web notifications each fell by
eight statements. Their latency and response-size ceilings were retained.

The seven new latency ceilings are twice the slower of two measured medians,
rounded up to 0.1 ms. The favourite case uses a longer sampling window after
the ten-sample full pilot produced 16% median absolute deviation. The shortest
linear sample covered only six requests, and the largest covered 60. The new
schedule retains a distinct, successfully favourited status for every request.

On the first clean seed 8 run, strict grading flagged rich Create at 8.56 ms
and Like at 4.04 ms. Both fell inside their latency ceilings. Neither had the
required 25% headroom. Their shared notification policy now reads explicit
permissions, sender age and bot status, stored policies, and both directions
of the follow relationship in one statement. A configured private-mention
rule still checks the stored ancestry when it can change the result.

A new conversation root and its membership are now established atomically in
one statement. Concurrent deliveries return the winning conversation ID. For
hashtags, existing rows can be shared by concurrent ingests without rewriting
their names. A three-tag attachment probe cut PostgreSQL WAL records from 30
to 19, WAL bytes from 2,057 to 1,276 and shared buffer hits from 97 to 65.
The isolated statement took 0.26 ms before and 0.29 ms after. The resource
reduction came from avoiding row versions and index maintenance on known tags.

A trace of 16 signed rich Creates identified 28 SQL events per request. The
managed-actor routing lookup alone took a median 1.20 ms for two ordinary
mentions. Restricting role expansion to identified channels and groups in the
same statement snapshot took the two-person lookup from 1.09 to 0.047 ms in
six alternating prepared-statement trials. A seeded group lookup fell from
1.12 to 0.117 ms. A managed actor with no eligible controllers still resolves
to an empty recipient set. Inbound mentions now resolve published local,
legacy and gateway account IDs together and avoid loading profile fields.
Hashtag-only and mention-only payloads also avoid the emoji media-policy lookup.

The account purge fixture retained its five statuses, eight tag usages and
three preview-card usages. Since the October calibration, 14 new foreign-key
checks fire on this exact delete, including one check on each deleted status.
The [calibration](../bench/README.md#account-erasure-calibration-10-november-2026)
uses 0.076 ms from twenty steady-state deletes after eleven warmups. The first
ten-sample probe, with only one warmup, had measured 0.193 ms.

On the next full attempt, rich Create met its budget at 6.8 ms, and signed
Delete was the only headroom miss. A 16-request trace of Delete showed 14 SQL
events per request, including an advisory lock and controller lookup for the
Music cache and separate leaf, media and status-delete queries. The cache now
acquires the same import lock and invalidates any matching non-catalogue resource
in one database call. A leaf deletion now returns its pre-cascade storage keys
from the delete statement itself. Replies still preserve their parent as a stub,
and only the verified owner's deletion can enqueue the files.

The revised Delete trace dropped from 14 SQL events to 11. A concurrency test
held the Music import lock while publishing a new resource and verified that
the waiting Delete saw and tombstoned it. The leaf-deletion test checked the
exact original, preview and HLS keys queued while protecting another author's
files and the separately managed Music files. Eighteen foreign keys have been
added to status deletion since July. Their steady-state checks took 0.078 ms
on this leaf. The signed Delete ceiling remains 3.49 ms.

A signed Like on a locally hosted group post made 21 SQL calls. The generic
community-attribution lookup took a median 0.67 ms across 16 requests. The
vote gate then loaded each hosted group's affiliation separately. It now reads
all live outcast bans in one indexed query and checks boosting communities
only when there are no local submissions. Group relays load their actors as a
batch and preserve the existing delivery order.

### Release qualification

A clean checkout of `0618b09b9897` rebuilt seed 8 and passed the strict,
unfiltered suite on the calibration machine. All 83 latency cases qualified,
including all 50 routed SQL and response-size checks. The release gate also
checked the dispersion, sample counts, timing windows, ratios and run metadata.
[Full hot-path record](../bench/results/0618b09b9897-20261110T014546Z.json)

| Operation | Median | Ceiling | Headroom |
| --- | ---: | ---: | ---: |
| Signed rich Create | 6.96 ms | 10.90 ms | 36.2% |
| Signed gallery Create | 4.30 ms | 8.90 ms | 51.7% |
| Signed Like | 3.14 ms | 5.38 ms | 41.6% |
| Signed Delete | 2.41 ms | 3.49 ms | 31.0% |
| Account purge | 4.34 ms | 5.87 ms | 26.0% |

With eight workers, concurrent-to-serial median ratios were
1.43× for fan-out, 1.34× for mixed reads and writes, and
2.33× for credentials. Each was within the 2.96× limit, there
were zero request failures, and the 128 posts enqueued exactly 1,850 delivery
jobs each (236,800 total). The complete Rust workspace passed 3,630 tests
with the release profile's single test worker, with 2 skipped. A preceding
four-worker run hit five-second deadlines in two Music encoder cancellation
cases. Both passed individually and in the full release run.
[Full contention record](../bench/results/contention-0618b09b9897-20261110T014613Z.json)

## Discovery results and staff indexes

The inventory sweep selected three request paths with repeated SQL on populated
pages. A discovery journey can examine 2,000 candidates to fill 20 slots.
Both staff indexes accept up to 200 rows. A report can reference four accounts,
50 statuses and multiple rules. The four benchmarks below each exercise a
20-row response through the router. Post and video discovery have separate
cases because their consent and card-rendering queries differ.

| Route | SQL statements before → after | Median before → after | Response bytes |
| --- | ---: | ---: | ---: |
| Staff accounts | 68 → 12 | 13.46 → 3.45 ms | 26,967 |
| Staff reports | 676 → 35 | 133.50 → 7.85 ms | 118,004 |
| Discovery posts | 341 → 35 | 35.71 → 6.19 ms | 66,087 |
| Discovery videos | 641 → 39 | 65.90 → 7.15 ms | 66,341 |

The control and two optimized runs used the same seed 9 database, 20 Criterion
samples per route and the iteration profile. Both staff responses matched byte
for byte. The complete ordered list of 20 article elements on each discovery
page matched after normalizing per-session CSRF tokens. Timing ceilings are
twice the slower of the two optimized medians, rounded up to 0.1 ms. Query
ceilings use the observed counts. The seed adds catalogue records separately
from timelines and grants the benchmark moderator the read scopes required by
the two staff routes.
[Measurements and 95% intervals](../bench/investigations/2026-11-10-inventory.json)

Building the account fixture exposed an HTTP 400 on both staff account indexes
when clients supplied numeric pagination parameters. Both comparisons include
the parsing fix in `28c1c238`. Tests cover valid numeric limits and cursors,
invalid input, ordering and filters.

Discovery now reads source, author, owner/channel and stored-status evidence
for up to 64 candidates at a time. When filling a page, it applies durable
moderation changes only to entries the journey actually visits. Card rendering
batches the additional consent checks for showing a profile name or channel.
Staff account rendering shares public fields across the page and preserves the
cursor order. Report rendering also shares account overlays, rules and cited
statuses. It renders statuses in batches of up to 256 and then assembles each
case with its own citations and optional staff accounts.

Current Move replay already batches follower and blocker relationships.
Notifications for a local Move destination still run once per eligible follower
and remain in the [inventory](NPLUS1_INVENTORY.md).

A fresh seed 9 run exposed variation in the report fixtures. Query traces for
the staff index and report notifications each gained one custom-emoji lookup.
Concurrent account and status creation changed which snowflake IDs came first,
which changed the cited posts. Seed 10 selects by stable account and status
ordinals. It requires a citation with a rendered custom emoji, a citation with
media and a reply. The two report benchmarks check for the emoji in the actual
response.

The same traces showed all-local author batches loading the instance domain
silence list. Local accounts have no remote domain to test. The two shared
account renderers now skip that read when the whole batch is local and check
migration targets alongside their authors. The first full seed 10 run consequently
required lower SQL ceilings for both staff indexes, followers, the three group
feeds, report notifications, the local public timeline and the web profile.

### Seed 10 release qualification

The final paired comparison used the seed 10 harness with the original
application at `28c1c238` and then the optimized application at
`e5b0b65d2aa6`. Both passes used the same populated database. Staff JSON was
byte-identical. After normalizing the CSRF tokens, the 20 ordered discovery
cards on each page were identical. Each row reports 20-sample Criterion medians.
[Paired results and confidence intervals](../bench/investigations/2026-11-10-inventory.json)

| Route | SQL statements before → after | Paired median before → after | Fresh full-run median |
| --- | ---: | ---: | ---: |
| Staff accounts | 68 → 11 | 13.05 → 3.39 ms | 4.22 ms |
| Staff reports | 676 → 34 | 93.98 → 8.06 ms | 9.12 ms |
| Discovery posts | 341 → 35 | 35.69 → 6.13 ms | 6.57 ms |
| Discovery videos | 641 → 39 | 65.83 → 7.11 ms | 7.53 ms |

The unfiltered run at `e5b0b65d2aa6` rebuilt seed 10 and passed all 87
latency budgets and all 54 routed SQL and response-size checks. The four
SQL counts matched the paired run on the fresh seed.
[Full hot-path record](../bench/results/e5b0b65d2aa6-20261110T051806Z.json)

With eight workers, the concurrent-to-serial median ratios were 1.31× for
fan-out, 1.29× for mixed reads and writes, and 2.38× for credentials. All
three stayed within 2.96× with zero request failures. Each of the 128 posts
produced exactly 1,850 deliveries, for 236,800 jobs.
[Full contention record](../bench/results/contention-e5b0b65d2aa6-20261110T051833Z.json)

The release application runner passed 3,633 tests across 160 binaries with one
test worker and two configured skips. The online SQLx check regenerated and
verified all 2,000 committed query descriptions. The regression tests include a
90-candidate journey that crosses a batch boundary and checks when a private
post is invalidated, and staff pages of different widths that share queries
while retaining the correct accounts, citations and rules for each case.
