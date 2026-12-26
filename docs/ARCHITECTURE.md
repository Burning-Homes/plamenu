# Architecture

Plamenu is a Rust workspace with four internal crates:

- `plamenu-ap`: ActivityStreams types, discovery, canonical URLs, signatures,
  integrity proofs, and text normalization.
- `plamenu-db`: PostgreSQL persistence, forward migrations, durable queues, and
  Snowflake-style identifiers.
- `plamenu-federation`: guarded outbound HTTP, content negotiation, and HTTP
  signature verification.
- `plamenu`: axum server, APIs, workers, CLI, and server-rendered interface.

PostgreSQL stores application data. The configured media store holds file bytes;
small in-process caches accelerate settings, authentication, translation, and
rendering but are disposable and invalidated by mutation or short TTLs.
Migrations run before the server accepts traffic.

## Upload storage

Each upload source supplies a PostgreSQL projection returning `storage_part`
rows for its retained files and reservations. Register the source and its
size- or ownership-changing columns with `register_storage_source`. For an
existing table, refresh its distinct imported file keys with
`storage_refresh(file_key, false)` in the migration. Use the same asset ID for
an original and its derivatives so a promotion covers the whole upload.

Expose the ready attachment in `upload_sources` with its uploader, preview,
content type and accessibility metadata. The composer and staff promotion
handler use its `upload_library` view, which also resolves surviving post copies.
The storage pages also account for working files and
cleanup reservations, which have no attachable representation.

## Writes and background work

Local post, interaction, relationship, profile, group, collection, RSVP, report,
relay, migration, and key-rotation actions use transactions to commit their
mutations and outgoing delivery jobs together. Remote resolution precedes the
transaction; optional notifications, streams, and webhooks follow commit.
Connection-scoped helpers keep audience and object rendering on that transaction.
Failure-injection coverage lives in `atomic_outbox.rs` and `atomic_mutations.rs`
under `crates/server/tests`. This is not a blanket atomicity guarantee for every
inbound handler or background job; those have their own retry boundaries.

Workers use PostgreSQL-backed queues. Most jobs are leased and therefore
at-least-once: a crash leaves the row to be reclaimed, so handlers must be
idempotent. Scheduled publication removes its claimed entry in the transaction
that creates the post and delivery jobs; claim generations reject stale attempts.
Poll-expiry side effects remain at-most-once. The complete classification is in
[QUEUES.md](QUEUES.md).

Each worker is supervised and restarted after an unexpected exit. Release
builds use `panic = "unwind"` so the supervisor can contain task panics; the
container restart policy handles process-wide failures.

## Live web timelines

The layout combines [Mastodon’s optional advanced view](https://docs.joinmastodon.org/user/preferences/#choose-your-layout)
with [Phanpy’s ordered shortcuts](https://github.com/cheeaun/phanpy/blob/50c1a7ed94f1e95a0ca06a8f180f213b3811d5f0/src/components/columns.jsx).
Plamenu keeps Home first. When space runs out, the switcher opens the selected
view in the last slot. Moving between slots keeps loaded columns and drafts in
the document. Only the layout and update preference persist in local storage.

The web client uses the [Mastodon streaming protocol](https://docs.joinmastodon.org/methods/streaming/)
on the existing PostgreSQL LISTEN/NOTIFY hub. One socket per visible document
multiplexes subscriptions, including the optional unread indicator. The user
stream covers Home, notifications and conversations. Local, federated, list and
hashtag subscriptions follow the visible columns. The reverse proxy must pass
WebSocket upgrades to `/api/v1/streaming`.

For the same-origin, cookie-authenticated web client, `web_viewer` binds the
upgrade to the account shown on the page. Status events on this connection
carry only a string ID. Ordinary streaming clients still receive Mastodon
entities. A burst schedules one conditional read per affected view, with at
most one outstanding request per feed. The authorized timeline query runs
before comparing `X-Plamenu-Head` with the ordered row revisions. An unchanged
page returns 204. Simple arrivals return a rendered prefix, retaining the
existing pager. Complex changes use normal page rendering for thread grouping
and boost collapse. The client bounds accumulated additions at the next
refresh after 40 visible arrivals. A disconnected client checks every 30
seconds and reconciles on reconnect because the hub has no event replay.

A SharedWorker owns the socket where supported. Firefox can reject a document
with an open socket before `pagehide`. Each port gets its own authenticated
connection, even if two tabs share a worker. Hidden pages release their port
and stop update requests. Browsers without SharedWorker use a page socket
with the same lifecycle. History navigation leaves feed DOM and scrollports
to the [browser’s back/forward cache](https://web.dev/articles/bfcache).
Verify a cache hit with `pageshow.persisted` and the position of a post several
pages down. Playwright normally disables this cache in Chromium, so the
history regression launches full Chrome with that override removed.

## Deployment boundary

Run one `plamenu serve` process per database. The server enforces this with a
PostgreSQL advisory lock because identifier generation is process-local.
The lock session is monitored during startup, serving, and shutdown. A failed
heartbeat or a five-second heartbeat timeout terminates the process; it never
reconnects and continues without the lock. Detection is not instantaneous.
One CLI command can run alongside the server: it holds a
separate monitored lock and allocates odd IDs, while the server allocates even
IDs. Concurrent CLI commands are refused before initialization. Use matching CLI
and server binaries; mixed-version online administration is not supported.
Each lane remains process-local, so this is not database fencing or a guarantee
across clock rollback followed by process restart. Horizontal multi-server
serving is not supported.

All local ActivityPub identifiers are minted through `crates/ap/src/urls.rs`.
The public domain is therefore permanent after federation begins. Remote input
crosses URL/SSRF, signature, ownership, size, and HTML-sanitization boundaries
before it is persisted or rendered.

See [protocol and extensions](federation/protocol.md) for federation behavior.
