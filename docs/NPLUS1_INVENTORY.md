# Known per-item query fan-outs

This is the current list of confirmed database round-trip loops. It is not an
audit journal: resolved entries and rejected findings belong in version
history. A benchmark query budget is a tripwire against regression, while this
file records debt that the benchmark dataset may not expose.

When fixing an entry, delete it in the same change and record the measured
before/after statement count. A lower benchmark budget needs an explanation too;
dataset changes can lower counts without improving code.

| Entry | Severity | Bound | Why it remains |
| --- | --- | --- | --- |
| `migration-process-move-per-local-blocker` | high | unbounded local blockers | Each carried relationship has distinct federation and moderation effects. |
| `migration-process-move-per-local-follower` | high | unbounded local followers | Each relationship produces distinct follow/unfollow work. |
| `inbox-flag-report-per-target` | low | 50 targets | Each local target receives a distinct report; instance reports may also enqueue webhooks. |
| `ingest-thread-ancestor-backfill` | low | 5 ancestors | Each missing ancestor requires guarded network fetch and full ingest. |
| `discovery-journey-eligibility` | high | up to 2,000 journey IDs to fill 20 slots | Post and video journeys still check each object's current author, channel, stored status and access. Profile and community journeys evaluate these checks in batches of 64. |
| `discovery-card-policy` | medium | per rendered post/video | Card display can require stricter consent than indexing or search; post cards recheck the author and video cards recheck channel eligibility. |
| `admin-reports-index` | medium | up to 200 reports | Each full staff report reads up to four privileged account views, cited statuses and rules. The staff notification embed has a separate serializer. |
| `admin-accounts-index` | medium | up to 200 accounts | The index fetches the admin views together and then enriches each through the single-account serializer. |
| `music-download-selections` | medium | up to 51 downloads × 500 selected items | Rechecks container and playable access for the owner; do not reuse a stale authorization result. |

See the [November pass](PERFORMANCE-2026-11.md) for workload sizes, measured
fixes, and additional read and worker paths to investigate.

## Details

### Move replay

`process_move` in `crates/server/src/migration.rs` loops over local followers and
local accounts blocking the source. Both loops are unbounded and run from the
inbound `Move` request path. Each item performs relationship checks, mutations,
notifications, and/or distinct ActivityPub delivery. No benchmark currently
exercises this path with a SQL query budget.

### Flag targets

The instance and group `handle_flag` paths in
`crates/server/src/routes/inbox.rs` file one report per deduplicated local
target. `MAX_FLAG_OBJECTS` caps the set at 50. Instance-level reports also run
the configured report webhook path; group-scoped reports do not.

### Thread ancestor backfill

`resolve_thread_parent` in `crates/server/src/ingest.rs` walks and then ingests
up to `MAX_THREAD_ANCESTORS = 5`. Each step includes a guarded remote fetch and
a complete remote-note ingest. This is fixed-bound rather than a traditional
unbounded N+1, but its body is expensive enough to track here.

Single SQL statements containing correlated subqueries are query-plan costs,
not extra round trips, and do not belong in this inventory. Investigate those
with `EXPLAIN` and performance benchmarks instead.
