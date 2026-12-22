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
| `migration-process-move-per-local-follower` | high | unbounded eligible followers of a local destination | The worker files follow notifications individually after committing the batched relationship and delivery changes. |
| `inbox-flag-report-per-target` | low | 50 targets | Each local target receives a distinct report; instance reports may also enqueue webhooks. |
| `ingest-thread-ancestor-backfill` | low | 5 ancestors | Each missing ancestor requires guarded network fetch and full ingest. |
| `music-download-selections` | medium | up to 51 downloads × 500 selected items | Rechecks container and playable access for the owner; do not reuse a stale authorization result. |

See the [November pass](https://codefloe.com/plamenu/plamenu/src/branch/main/docs/PERFORMANCE-2026-11.md) for workload sizes, measured
fixes, and additional read and worker paths to investigate.

## Details

### Move replay

The Move worker batches follower and blocker eligibility, relationship
mutations, notification cleanup and delivery jobs. When the destination is a
local account, `notify_local_move_followers` still files a distinct notification
for each eligible sender. A locked local group skips these notifications.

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
