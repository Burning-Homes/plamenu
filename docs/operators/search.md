# Search controls and operations

The first-party HTML interface uses Plamenu's existing Rust server and
PostgreSQL. No search daemon, external query service or queue of saved
searches is required. Read the [member guide](../members/discovery.md) for
the visible behavior and [measurement record](../SEARCH_BENCHMARKS.md)
for the workloads and limitations.

## Choose who can try it

The defaults enable the interface, suggestions and live refresh. To try
it with a small local cohort, add this table to the server configuration
after the top-level options. Replace the example usernames and restart
Plamenu as described under [Apply a change](configuration.md#apply-a-change).

```toml
[web_search]
enabled = true
accounts = ["alex", "sam"]
suggestions = true
live_refresh = false
disabled_previews = ["audio", "collections", "apps", "discover"]
```

An empty `accounts` array removes the cohort restriction. The public search
permission still gates signed-out access. A nonempty array keeps visitors
and other accounts on basic search. It uses local usernames without a domain.
Staff navigation and destination permissions apply independently.

| Control | Effect |
| --- | --- |
| `enabled = false` | Show basic account, post, tag and link search. Disable the suggestions and saved-search actions. Unsupported filters and saved IDs fail closed. |
| `suggestions = false` | Turn off enhanced local completions. Enter and ordinary filter forms still work. |
| `live_refresh = false` | Stop automatic search column polling after the page reloads. A reader can still refresh manually. |
| `disabled_previews` | Omit selected sources from **All**. A reader can still open a category directly. |

For immediate load relief the grouped keys `actors` and `posts` skip their
shared retrieval work. `actors` covers people, groups and channels. `posts`
covers social posts, events and published media. Other provider keys are
`tags`, `collections`, `audio`, `apps`, `servers`, `settings` and `discover`.
A category key such as `videos` or `events` also suppresses matching output
from shared providers. The shared scan may still run. Settings metadata is
small and local. Discovery acquisition has [separate controls](discovery.md).

## Prepare the database

1. Back up the database and rehearse the upgrade on a copy. Record free
   space, WAL generation, replica lag and the longest write wait. Match the
   intended PostgreSQL version, storage and realistic account and post counts.
2. Migration 0235 adds eight indexes. They cover profile biographies and
   public fields, original post titles, attachments, captions, link previews,
   known server domains and group accounts. These are ordinary transactional index builds.
   They can block writes to their tables until commit. Schedule a maintenance
   window and allow for WAL, temporary space and backup retention as well as
   the final index sizes. Turning the interface off does not skip migrations.
3. Migration 0236 adds the owner-scoped `saved_searches` table and an owner
   index. Back it up with other private account data. It stores names and
   versioned parameters. Result cards, grants and page cursors are recomputed.
4. Start a cohort. Test a member and a limited moderator, a disabled source,
   a withdrawn result, settings deep links and Home while posting. Compare
   request tails, partial results and write costs against the same baseline.
   Expand the cohort only when those results suit the deployment.

Use this query on the rehearsal database before and after warming it.

```sql
SELECT indexrelname, pg_size_pretty(pg_relation_size(indexrelid)) AS size,
       idx_scan, idx_tup_read
FROM pg_stat_user_indexes
WHERE indexrelname IN (
  'accounts_search_bio', 'account_fields_search', 'statuses_search_exact_title',
  'search_transcript', 'search_caption_text', 'search_card_title',
  'search_server_domains', 'search_group_accounts', 'saved_searches_owner'
)
ORDER BY indexrelname;
```

## Measure and control load

An empty **All** page reads the viewer's saved searches without scanning
catalogues. Ordinary search stays local. Full addresses and URLs have separate
resolution paths. A user can explicitly select peers in Discover for a wider
search. Automatic suggestions and saved search refreshes omit those lookups.

Each running local search uses one retrieval transaction. Concurrency for
the retrieval stage is one third of the connection pool, rounded down and
clamped to one through six permits. The settings directory needs no retrieval
permit. Authorization, picker lookups, Discover policy and rendering can do
additional work. Other traffic still competes for the same
database connections.

| Stage | Suggestions | Submitted search |
| --- | ---: | ---: |
| Admission wait | 15 ms | 160 ms |
| Lock wait | 55 ms | 350 ms |
| Local statement timeout | 110 ms | 1,500 ms |
| Combined local retrieval timeout | 150 ms | 2,200 ms |

A submitted Discover read has its own 500 ms bound. Full handle and URL
resolution have separate, longer deadlines. None of these limits represents
an end-to-end latency guarantee. The browser waits 140 ms after typing before
asking for up to five local suggestions. Home checks idle visible columns on
a 30-second cycle when live updates are enabled. It staggers work and starts
at most two automatic search reads at once in one window.

For a short diagnostic run enable `plamenu::search=debug` in the server's
log filter. The search events report scope, query shape, queue and pool
timings, settings matching time, retrieval time, errors and partial responses.
They omit terms, identities, filter values, result content and URLs. Correlate
them with aggregate PostgreSQL and Home/posting metrics. Treat full HTTP
request URIs, bodies, SQL parameters and diagnostic dumps as private.
Review reverse proxy access logs too.

If a provider starts timing out, disable its **All** preview first. If
necessary, pause suggestions and automatic refresh. For a privacy issue
disable the web feature immediately and investigate the affected read path.
Use the switch in the migrated binary for fallback. Saved searches are
preserved. An older binary may reject a newer migration ledger, so rehearse
a database restore with any binary rollback. Never edit the migration
ledger in place to force a downgrade.

## Data and access

Each saved-search read binds the current account. Current role, content
visibility, domain policy, grants and membership still govern the results.
Permanent account cleanup removes its saved searches even when the server
retains a tombstone. Device history and Home layout are browser storage.
A database restore cannot remove copies of browser storage.

The settings directory uses translated labels, help and aliases. It excludes
current values, member records, credentials, tokens and submission actions.
Staff options are filtered by the destination's permissions before ranking.
The target route checks again. Browser-only push and Home controls can
require JavaScript or another local prerequisite.
