# Search performance and relevance checks

This is a local comparison against checkout `973ede6c`. The
[delivery record](SEARCH_PLAN.md#delivery-record) describes the features and
the [runbook](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/README.md#search-diagnostics)
has the commands. All measurements used disposable synthetic data. No
production server or external search provider was used.

## Findings

- On the reference seed the mixed **All** page uses 24 SQL statements
  instead of 47 and returns about one fifth of the HTML. The scoped
  20-post case is faster too. A miss costs about 7.6 ms more per request.
- Exact titles remain eligible behind thousands of newer matches. A
  relevance window still limits the rest of post ranking. Use a date or
  received order to go further back.
- A setting can be found without executing a catalogue query. Permission,
  feature and visibility checks use the current viewer. The HTML request
  still needs session and layout work.
- On the desktop the mixed search reached a usable first result in
  147 ms at p95. A short concurrent run increased Home p95 by 14.4%,
  above the 10% target. Sustained capacity is still unknown.

## What ran

The reference host had an Intel Core i7-11700F, 8 cores and 16 threads,
31 GiB visible RAM, local Docker storage and Linux x86-64. Rust 1.100.1 built
both versions with the optimized `iteration` profile, level 3 and no LTO.
The HTTP servers used 16 pool connections. PostgreSQL 18.4 used 128 MiB
shared buffers, 4 MiB work memory, at most two parallel workers per gather
and 300 connections. This development cluster had `fsync`,
`synchronous_commit` and `full_page_writes` **off**. Read results cover
a warmed local system. A second database ran the write
comparison with durability enabled.
The desktop was shared with ordinary applications. Timed diagnostics ran
one at a time without builds, other test drivers or peer setup.

| Population | Control and candidate | Larger candidate |
| --- | ---: | ---: |
| Accounts | 65,387 | 65,388 |
| Status rows | 505,190 | 2,005,190 |
| Body hits for `meadow` before policy | 200,768 | 1,100,768 |
| Body hits for `benchsearch` before policy | 900 | 900 |
| Body hits for the absent word | 0 | 0 |

The sparse reader followed 10 accounts. The dense reader followed 1,501
and had 2,000 bookmarks. The base HTTP copies shared 170,381 attachments,
87,074 tags, 120 account collections and 144 Discover entries. The larger
copy added 1.5 million originals from one author, a quarter unlisted.
The [environment record](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-environment.json)
includes configuration, fixture counts and executable digests.

The control was the original application with
[four read probes](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/search-s0.patch)
added to the harness. The old planted posts were unlisted and failed to
exercise the intended public status arm. Both builds used 900 backdated
public test posts. In-process candidate probes also marked one old note as
an eight-minute film and added one inert app. The HTTP copies were made
from the same pre-migration snapshot, with seeded background jobs deferred.
The paired router, reference HTTP and fixed-work measurements used the
`tuned` build. The `polished` build added the saved column
controls and the first Posts → Following optimization. It ran an additional
router check. The final `indexed` build changes only that Following query.
The final build ran the paired Following comparison and browser journeys.
The November API record used earlier software and a different effective
workload. Keep that history separate from these controls.

## Relevance, access and interaction

[Judgment data](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-quality.json)
contains the ordered identities for 23 authored queries in English and
Russian, evaluated with personalization on and off. Every result was checked
against grades 0–3, required first positions and excluded identities. There
were eight exact cases. All 15 exhaustive scoped cases recovered every
expected item in their first 20. The eight overviews had a presentation cap.

| Personalization | First result graded 3 | At least one grade 3 in top three | nDCG at 10, all | nDCG at 10, overviews |
| --- | ---: | ---: | ---: | ---: |
| On | 23/23 | 23/23 | 0.9930 | 0.9799 |
| Off | 23/23 | 23/23 | 0.9924 | 0.9781 |

nDCG gives more credit to highly rated items near the top. One ambiguous
fixture had 14 graded identities. The previews showed eight and seven.
These are regression checks with known answers. They do not establish
ranking quality on unseen searches, independent judgments or success by
uncoached people. The [human trials](SEARCH_PLAN.md#usability-and-correctness-checks)
are still open.

The route tests cover collisions between people and groups, IDN domains,
blocked actors, consent, publication links, inaccessible tracks, withdrawn
collection membership, paging, expired settings access and saved searches.
A 310-entry Discover test returned the 84 eligible filtered posts exactly
once. An 80,000-row fixture tested the common-word shortcut and retry.
A valid 988,926-byte caption tested both a late match and withdrawal.
The measured SQL counts for 1, 5 and 20 hits were 20 / 20 / 20 for Posts
and 15 / 15 / 15 for People on the judged fixture.

The local owner had 310 settings destinations across 59 page or section
URLs in each locale with mail off. The dedicated test also checks the
mail-dependent destination. The UI checks covered 320 and 368 px, light
and dark layouts, no-script forms, keyboard selection, live Home drafts,
prerequisites and the target highlight. The cohort rehearsal tested two
accounts across five restarts, including disabling previews, suggestions,
refresh and the whole route. Re-enabling restored a private search without
making it readable to the other account.

The final build passed 3,718 Rust tests with three skipped, plus 90
targeted Search, Home and core browser tests across Chromium, Firefox
and WebKit. A separate full browser run on an earlier iteration had
944 passes, 251 failures and 42 skips. The original build had 758 passes,
391 failures and 42 skips. Of the 251 failures, 249 also failed on the
original build. The other two passed when rechecked in isolation on both
builds. The full browser suite remains unresolved.

## Warm router measurements

Three alternating pairs ran in control/candidate, candidate/control,
control/candidate order. Each table value is the median of three Criterion
medians. Each individual run used a 128-request preparation phase, a
one-second warm-up, 20 samples and a two-second target measurement window.
[Per-run medians, 95% bootstrap intervals, dispersion and setup times](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-router.json)
are available separately. These are in-process measurements with stubbed
outbound delivery. They are unsuitable for inferring browser p95.

| Case | Original ms | Updated ms | Time change | SQL before → after | Body bytes before → after |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mixed `benchsearch` | 179.47 | 21.22 | −88.2% | 47 → 24 | 217,369 → 43,277 |
| Common `meadow` | 150.23 | 74.36 | −50.5% | 40 → 26 | 201,206 → 49,744 |
| Absent word | 3.11 | 10.72 | +245.0% | 14 → 18 | 24,144 → 33,754 |
| Public, excluding media | 158.63 | 11.96 | −92.5% | 39 → 17 | 207,236 → 66,460 |
| API mixed | 178.33 | 11.24 | −93.7% | 42 → 42 | 69,702 → 69,702 |
| API common | 146.07 | 76.89 | −47.4% | 30 → 30 | 50,928 → 50,928 |
| API accounts | 5.90 | 6.36 | +7.7% | 13 → 13 | 22,693 → 22,693 |
| API tags | 3.32 | 3.36 | +1.2% | 7 → 7 | 9,466 → 9,466 |

The old mixed page could render independent sections with 20 rows each.
The new page has at most 12 cards in total. The public no-media case
renders **20 posts in both builds**, with different card detail. The API
cases retain their original shapes, counts and response sizes. Their
unchanged query counts help separate work inside SQL from rendering
savings. A miss now checks additional sources and returns a richer form.
That costs another 7.61 ms on the median router request.

| New scoped probe | Median ms | SQL | Bytes |
| --- | ---: | ---: | ---: |
| Settings | 0.97 | 7 | 34,983 |
| Personal app | 1.16 | 10 | 34,783 |
| Audio | 2.50 | 11 | 44,524 |
| Groups | 3.26 | 12 | 51,771 |
| Servers | 3.48 | 10 | 34,924 |
| Collections | 3.54 | 10 | 54,497 |
| Duration-filtered video | 4.33 | 17 | 44,919 |
| People | 4.48 | 13 | 51,868 |
| Events | 6.35 | 18 | 69,845 |
| Posts | 12.30 | 19 | 64,880 |

The new web budgets use twice the three-run median, rounded up to 0.1 ms.
The API budgets are unchanged. All 18 probes passed in each candidate run.
The additional check of the `polished` build is listed separately in the router record.
The comparison is local. No release gate was run.

An earlier version of People varied from 4.76 to 36.75 ms across three
runs. A single directory read could scan nearly the entire account table.
Simplifying the join let the plan walk the account index to 21 rows. A
16 KiB partial index covers the much rarer Group accounts. The HTTP median
for the Groups directory fell from 53.68 ms in the exploratory measurement
to 3.78 ms. The final forced plans use the group index.

## HTTP and browser behavior

### Local server

[Serial loopback HTTP](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-http.json) used one persistent connection per client,
a fresh login and one preparation read per case. Each measured case had
three rounds of 334 requests. The 28 original and updated cases together
with 10 on the larger seed gave 38,076 completed attempts. The table shows
p95 in milliseconds for a direct results request. An Enter submission has
additional work, including a POST and redirect in the new interface.

| Request | Original | Updated | Larger seed |
| --- | ---: | ---: | ---: |
| Mixed | 193.07 | 50.40 | 55.99 |
| Common | 167.03 | 76.58 | 118.07 |
| Public, excluding media | 174.70 | 16.43 | 17.11 |
| Absent word | 4.71 | 12.12 | 12.62 |
| Posts | — | 18.45 | 18.39 |
| Posts, second page | — | 21.88 | 21.98 |
| One letter | — | 24.36 | 24.61 |
| Exclude media, no text | — | 17.34 | 9.78 |
| Setting | — | 1.67 | 1.85 |
| Suggestion endpoint | — | 3.81 | 3.84 |

The mixed page went from 180.41 to 20.74 ms at the median. The three
updated p95s were 53.67, 22.16 and 26.50 ms. The first preparation read
took 51.78 ms. First requests and changes between rounds matter on this
host. At the median a bare Search visit took 1.27 ms. The updated p95s
for People, Groups and Events were 6.04, 5.16 and 9.99 ms. The longer
quoted phrase took 15.96 ms at p95.

Average CPU time per mixed attempt went from 4.38 to 1.72 ms in the app
and 210.22 to 22.31 ms in the PostgreSQL cgroup. For a common search the
updated server used 2.31 ms in the app and 72.23 ms in PostgreSQL. For a
miss, database CPU went from 3.31 to 10.13 ms. The updated mixed run
sampled a peak 138.3 MiB application RSS. The database cgroup includes
page cache and other server processes. I/O samples include setup effects
and are especially sensitive to the order of the runs.

### Browsing posts from followed accounts

A [separate comparison](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-following.json)
repeated the same Following request for the dense reader on each seed.
Each build ran three rounds of 334 requests. The original query in the
redesign sorted roughly 79,500 rows. An initial attempt to limit recent
IDs let boosts fill the window, forcing another read. Its p95 on the
reference seed regressed from 79.39 to 95.29 ms in that pair of builds.

The final query walks the existing account index for the 64 most recent
authors of original posts, takes up to 64 originals per author and checks
access for the merged window. If fewer than 21 eligible posts survive,
it retries the unrestricted read. This optimization applies to Following
alone in default or received order with no text. It needs no new index.

| Following p95 | Before optimization | Final |
| --- | ---: | ---: |
| Reference | 64.80 ms | 23.27 ms |
| Larger seed | 80.66 ms | 23.96 ms |

In both comparisons, all 160 ordered identities across eight pages agreed
for each test reader and order on each seed. The final forced custom and
generic plans completed on both seeds without spilling the sort to disk.

### From Enter to a usable result

[Browser measurements](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-browser.json)
used Chrome with 30 ms of network latency emulation. Desktop used
1280 × 900 and the narrow viewport used 320 × 800 on the same CPU.
Each cell gives **first result / complete list** p95 in milliseconds
from 1,002 trials. First requires a matching element with layout or the
expected empty state. Complete checks the list and waits two frames.
These timings include form submission and navigation. The suggestion
timer starts at input and includes the debounce.

| Task | Desktop original | Desktop updated | Narrow original | Narrow updated |
| --- | ---: | ---: | ---: | ---: |
| Mixed | 360 / 403 | 147 / 179 | 570 / 615 | 147 / 179 |
| Common | 280 / 313 | 209 / 243 | 1,124 / 1,169 | 202 / 232 |
| No results | 104 / 133 | 143 / 174 | 113 / 156 | 143 / 169 |
| Public, excluding media | 275 / 307 | 153 / 183 | 269 / 297 | 153 / 184 |
| Notification volume | — | 147 / 177 | — | 143 / 170 |
| Setting suggestion | — | 192 / 225 | — | 192 / 225 |

The original common result on the narrow viewport was below the fold.
Every updated first result in these trials was in view. The updated
cases met the initial goals of 300 ms to first result, 500 ms to a
complete ordinary page, 750 ms for a filter and 250 ms for suggestions.

The extended run stopped during the last Home column round. The last
checkpoint had 27,298 timed trials and 758 additional interaction
failures, all in the original Home column. The cause remains unresolved.
The updated column had 668 trials per case. These samples are exploratory
and cannot support a paired column comparison. No-script journeys passed
functional checks. The extended no-script timings were not collected.

### Settings and federation

A separate [diagnostic trace](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-telemetry.json)
measured settings matching, including the eligibility pass over translated
labels, at **0.127 ms p95** for a hit and **0.109 ms** for a miss
(1,002 measured requests each). There is no SQL in that pass. The seven
statements observed on the whole Settings route include shared request
and page work. Serial admission queue time was 2 µs p95, and acquiring a
connection and beginning the transaction took 142 µs p95. Those clocks
exclude the form, redirect, network and browser.

The real peer check used a separate private Mastodon 5.0.4 fixture.
Eight search scenarios passed. A single web account lookup took 53.3 ms
and one permalink took 380.7 ms. A local network does not represent public
federation latency, failure rates or a cold resolver. The member has to
submit a full address or explicitly review a wider query to trigger remote
work.

## Concurrent work and overload

The fixed-work experiment ran the router with two Home readers and two
writers, with and without two searchers, alternating order for three pairs.
The measured fan-out was 1,850 destinations. Each arm had 96 Home reads
and 48 publishes. Home p95 went from 141.32 to 161.65 ms (+14.4%) and
posting p95 from 131.28 to 123.97 ms (−5.6%). The 96 searches had a
169.68 ms p95. All phases passed the data checks. The Home result **missed
the 10% guardrail**. The previous run saw +8.8% for Home. The short samples
vary and cannot establish a sustainable arrival rate.

The [fixed-work and lock results](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-load.json)
include the individual timings. The paced HTTP load, saturation, sustained
recovery, 2 CPU / 4 GiB profile and extended eleven-column runs were
cancelled before they started. The interaction driver for key, chip and
lookup feedback is available in the runbook. No timing claim is made for
those actions. Before a wider rollout, compare Home and publishing with
the same traffic plus searches at a fixed rate on the intended hardware.

### Timeouts and interruption

A caption-table lock isolated the retrieval stage. With five occupied
permits, a sixth request returned a marked partial page in 168–176 ms.
The five blocked readers returned marked partials too. A Settings request
completed in 5.75–8.29 ms in the three trials. A disconnected reader still
occupied its lock wait for 348–356 ms, compared with 1,499 ms in the
initial debug probe before adding a 350 ms lock timeout. The caller
disconnect alone does not immediately cancel a PostgreSQL statement.

All follow-up reads completed after the lock was released. The first
Home request took 425 ms, followed by 156 and 131 ms in later trials.
An earlier test locking the entire statuses table also blocked session
and notification work before search admission. The [timeouts](operators/search.md#measure-and-control-load)
only bound retrieval. They cannot guarantee responsiveness if shared
tables or the application pool are unavailable.

## Retrieval plans and cost of keeping the index current

[Recorded plans](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-plans.json)
come from separate instrumented requests with PostgreSQL
`auto_explain`, actual rows and buffers, node timing off, and forced custom
and generic plans. They include setup effects and background activity.
In the earlier build the large custom-plan Following request returned a
marked partial response. The unrelated plan captured during that timeout
is labelled separately. The follow-up repeats that case.

For the common term, the control custom plan recorded 1,127,845 shared
buffer hits, 45,423 reads and 291 temporary blocks written. The updated
custom plan had 27,284 hits, 2,041 reads and zero temporary blocks written.
The updated generic plan used 30,915 hits and 1,871 reads. A buffer hit
can represent another visit to the same page. The GIN index still found
200,768 matches. Intersecting its bitmap with recent IDs limited later
work. The large-seed custom and generic plans took 242 and 83 ms for the
post statement in this diagnostic.

Single terms that PostgreSQL estimates occur in at least a tenth of a
large table can try the newest 64,000 IDs first. If the eligible window
underfills, retry the full search. Whole-title matches use their own
path. Queries with several terms, filters or field constraints follow
their own plans. The typed All page keeps local probes sequential in a
single admitted transaction. Only the displayed cards need the full
batch of display fields.

The unoptimized dense Following request wrote 274 temporary blocks where
it completed. One custom negative-filter request took 577 ms, compared with
20 ms in the generic diagnostic. The warmed negative case was much faster.
Test the operator’s distribution and sort cost before adding another index.

The first title index prototype occupied about 14 MiB on the fixture.
The current index uses a 96-character prefix, followed by a full equality
check. It takes 180,224 bytes. The eight new search indexes and both
saved-search indexes together used 3,948,544 bytes (3.77 MiB) on the
development copy. Its caption and transcript indexes were nearly empty.
A large caption or audio catalogue needs its own storage rehearsal.
Caption terms are indexed from overlapping 24,576-character passages
because a valid long track can exceed PostgreSQL's limit for one search
vector. The final passage check handles phrases and exclusions.

### Migration and writes

The [storage rehearsal](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/2026-12-search-storage.json) used three fresh pairs of the seed for
each configuration. On the development database the new indexes took
1.03–1.05 s to create. The second cluster restored a logical dump with
`fsync`, `full_page_writes`, checksums and synchronous commit enabled.
The index builds there took 0.84–1.58 s, the saved table 6–27 ms, and a
conflicting writer waited 0.84–1.58 s. The indexes occupied 3,940,352 bytes.
The cluster wrote roughly 3.45 MB of WAL during the upgrade. A transactional
index build can block publishing on a real server. Rehearse on a copy.

| Durable database, batch | Rows | Original ms | Updated ms | Time change | WAL change |
| --- | ---: | ---: | ---: | ---: | ---: |
| Publish | 10,000 | 323.72 | 331.58 | +2.4% | +2.3% |
| Edit | 3,333 | 92.27 | 93.85 | +1.7% | +1.6% |
| Restrict | 2,500 | 48.36 | 50.10 | +3.6% | +2.2% |
| Delete marker | 1,666 | 49.21 | 49.40 | +0.4% | +0.0% |
| Change profile text | 500 | 15.15 | 19.56 | +29.1% | +8.3% |

These are medians of three single-statement batch execution times with
`EXPLAIN ANALYZE`, excluding the commit round trip. A 500-post warm-up was
rolled back on each copy. The instrumented writes include the maintenance
of search indexes. Profile edits are the clearest extra cost. Their WAL
also rose 34.2% on the development database. A 10,000-post insert there took
345.62 ms before and 355.92 ms after. The experiments omit federation,
file storage, concurrent imports, replica lag and normal application overhead.

## Limits and operating decisions

- The numbers cover one host and repeated
  synthetic tasks. Application setup and the first measured request are
  distinct from a truly cold database or operating system page cache.
  These tests cannot establish global federation coverage or performance
  during large imports, replica catch-up or a sustained production peak.
- A failed or partial response is recorded. A quick partial reply is
  never a successful hit. Use the successful-only distributions alongside
  the full-attempt counts and latencies. Percentiles are nearest ranks.
  Treat fewer than 1,000 samples for p95 and 10,000 for p99 as exploratory.
- Start with a small cohort. See the [operator controls](operators/search.md) for
  the cohort switch, suppression of individual previews, live refresh
  controls and rollback. Stop expansion on access regressions, persistent
  overload or unacceptable impact on existing readers.
