# Clients and APIs

Plamenu provides a Mastodon-compatible REST API, OAuth 2, WebSocket and server-sent event streaming,
Web Push, and an experimental Lemmy `/api/v3` adapter.

## Sign in from an app

Enter your server's HTTPS hosting domain in a Mastodon-compatible client. The
app opens Plamenu's authorization page, where you sign in and approve access.
On a split-domain installation, use the hosting domain (for example,
`social.example.com`), even if your handle ends in `@example.com`.

## Mastodon API 12

Use `GET /api/v2/instance` and read `api_versions.mastodon` for the API
revision. The compatibility prefix in `version` is 5.0.4. Check actual
server settings and test the endpoints your client uses.

- See [authentication](authentication.md) for registration, login prompts
  and pending account state. Read collection limits from
  `configuration.collections` and the Web Push key from
  `configuration.vapid.public_key`. Application responses omit `vapid_key`.
- Respect each announcement's `reactions_allowed`. When disabled the
  reaction list is empty and reaction changes return 400. Supply a nonblank
  `q` to `/api/v2/search`, even when requesting zero results. Anonymous
  search depends on the operator’s public search policy.
- `GET /api/v1/timelines/home` supports `exclude_replies`,
  `exclude_reblogs`, `exclude_quotes` and `exclude_direct`. Send `true` or
  `1` to exclude, `false` or `0` to allow. Omit a false filter for clients
  targeting both Plamenu and Mastodon 5.0.4, which can interpret those
  strings as true. **Direct messages stay off Plamenu Home by default.**
  An explicit `exclude_direct=false` includes eligible messages you sent
  or received from followed authors. Use Conversations for the inbox.
- On the ordinary `GET /api/v1/accounts/:id/statuses` timeline,
  `exclude_direct=true` hides direct posts that the viewer could otherwise
  read. Plamenu preserves this filter in paging links. Pinned posts and
  vote-ranked group views have separate ordering rules.
- On Home, account, list, hashtag, link and public timelines, follow the
  returned Link URLs to preserve
  filters and page size.
  `max_id` goes older, `min_id` gets the nearest newer page, and `since_id`
  gets the newest results above an anchor. Bounds are exclusive. Respect
  server ordering, which can use publication or receipt time.
- `GET /api/v1/preferences` includes `displaying:own:posts` and
  `displaying:own:boosts`. Plamenu also supports `source[spoiler_field]`
  on credential updates. This opens the warning input independently of
  warning text and sensitive media. Mastodon 5.0.4 omits this field.
- On v1 and v2 notification lists and detail requests, repeat
  `supported_types[]` for the kinds the app renders. This lets Plamenu
  supply a fallback for unfamiliar events without changing which events
  the reader receives. Use `types[]` and `exclude_types[]` for filtering.
- Instance discovery includes `configuration.limited_federation`, site
  links and default icons. A null link means there is no page to open.
  The v2 `wrapstodon` field contains the current campaign year or null.
  Plamenu has no active donation campaign.
- Staff clients can read [server checks](../operators/monitoring.md)
  with the appropriate scope and role.

### Annual reports

Use `read:accounts` for reads and `write:accounts` for changes. All requests
refer to the signed-in account.

- `GET /api/v1/annual_reports/:year/state` returns `eligible`, `ineligible`,
  `generating` or `available`. Ask the member before creating their snapshot.
- `POST /api/v1/annual_reports/:year/generate` returns 202 and a
  `Mastodon-Async-Refresh` handle when work starts or is already running.
  Poll the state after the indicated delay. Ineligible and completed requests
  are no-ops. If a worker fails, request generation again after the lease
  expires in five minutes.
- `GET /api/v1/annual_reports` lists unread reports.
  `GET /api/v1/annual_reports/:year` also returns previously read reports.
  Schema 2 includes a December row of yearly totals, an archetype, a top
  hashtag used at least twice (the array may be empty) and a most boosted
  original post. Deleted posts disappear from the accompanying statuses.
  The share URL is an unlisted link to a reduced summary.
- `POST /api/v1/annual_reports/:year/read` removes that year from the pending
  list. The `annual_report` notification carries `annual_report.year` as a string.

### Posting, search and mutes

- On `POST /api/v1/statuses`, send `allowed_mentions[]` with the account IDs
  the user approved. Omission leaves recipients unrestricted. An empty JSON
  array allows no mentions. Plamenu checks resolved recipients at publication,
  including inherited private thread recipients. A mismatch rolls back the post
  and returns 422 with `unexpected_accounts` containing account objects.
  Scheduled posts keep this restriction when the publisher runs.
- [Web Search](../members/discovery.md) has its own HTML forms, filters,
  suggestions, settings directory and private saved queries. Its result
  groups, sorts and page cursors apply to the web interface only. Use the
  existing Mastodon or Lemmy search endpoints for clients.
- Page `GET /api/v1/accounts/search` with `limit` and `offset`. On
  `GET /api/v2/search`, `exclude_unreviewed=true` limits prefix matches to
  reviewed hashtags. Exact names still match unless hidden from listings.
  To look up a shared account collection, send its URL as `q` with
  `resolve=true` and an authenticated token. Read the `collections` array.
  For [post collections](#post-collections), read `post_collections` when present.
- `GET /api/v1/mutes` includes `mute_expires_at` on each returned account.
  A permanent mute has a null expiry.

### Reports and account moderation

- `POST /api/v1/reports` accepts `collection_ids[]` alongside `status_ids[]`.
  Evidence must belong to the reported account. Both kinds count toward the
  combined limit of 50 distinct items.
- For remote targets, `forward=true` defaults to the origin server. Supply
  `forward_to_domains[]` to choose recipients explicitly. Eligible servers
  are the origin and the servers of accounts whose posts the cited posts
  directly reply to. An empty JSON list sends nothing. The `forwarded`
  response flag describes delivery to the origin only.
- Both admin account listings accept `ip` with an address or network prefix.
  Matches include registration and successful logins. The v2 listing also
  accepts repeated `role_ids[]` and `invited_by` with the inviter's user ID.
  Admin account responses include `invited_by_account_id` and
  `created_by_application_id` when available.
- On `POST /api/v1/admin/accounts/:id/action`, `warning_preset_id` prepends
  a saved warning to `text`. Set `send_email_notification=false` to suppress
  the warning email. The local member still receives the in-app warning.

## Reassigned handles

Keep relationships and historical mentions keyed by account ID. A displaced
account may have `invalid_handle: true`, a numeric `username` and an `acct` of
`ID@handle.invalid`. This is a local profile reference. Never send it to
WebFinger or import it as a portable address. Reload the account by ID to
pick up its next verified handle.

A single-account lookup can return 404 when several people share a name.
Use account search to inspect the actor URIs. Posting to an ambiguous
recipient or editing an existing mention that would change hands returns 422.
See [remote handle ownership](../federation/protocol.md#remote-handle-ownership).

## Search and library

Signed-in status search covers the post body, title, content warning, media
descriptions and poll choices. `in:public` searches public posts whose authors
allow indexing. `in:library` searches your posts, mentions, favourites, boosts,
bookmarks and polls you voted in. Omitting the scope searches both. Saving a
post does not grant continued access if its visibility changes.

Use quotes for phrases and a minus sign to exclude words or filters.
For example, `"night sailing" has:media -is:reply` excludes replies.
Use `from:me` or `from:@name@example.org`, `language:en`, `before:`, `after:`
and `during:`. Calendar dates use the reader's time zone. Property filters
include `image`, `video`, `audio`, `media`, `poll`, `link`, `embed`, `sensitive`,
`reply` and `quote`.

## Timeline filters and streaming

On public and hashtag timelines, pass `local=true`, `remote=true` or
`only_media=true`. Repeat `any[]`, `all[]` and `none[]` for hashtag combinations.
The path tag counts as the first of up to four alternatives. Each of the two
other lists accepts four tags.

Subscribe to `public:media`, `public:local:media` or `public:remote:media` over
WebSocket. To receive server-sent events, send a bearer token to a GET route
under `/api/v1/streaming/`. Use `user`, `user/notification`, `direct`, `list?list=ID`,
`hashtag?tag=NAME`, `hashtag/local?tag=NAME`, `public`, `public/local` or
`public/remote`. The three public routes accept `only_media=true`.

## Media and thread updates

Send a still image in the multipart `thumbnail` field with `POST /api/v1/media`,
`POST /api/v2/media` or `PUT /api/v1/media/:id`. Replacement is limited to your
unattached uploads. The v2 transcoding worker retains the custom preview.
An authenticated preview card's `missing_attribution` flag is true only for
the named creator when the publishing domain lacks authorization.

When a remote status context has a pending reply crawl, the
`Mastodon-Async-Refresh` header can supply an opaque ID, retry interval in
seconds and initial count. With the same account and `read` scope, poll
`GET /api/v1_alpha/async_refreshes/:id` at that interval. Read
`async_refresh.status` and `async_refresh.result_count`. Reload the context
when new visible replies arrive. Stop polling on `finished` or 404. Handles
are short-lived and local to the serving process. The crawl survives a restart.

## Build a client

- [OAuth and authentication](authentication.md)
- [Lemmy API](../LEMMY_API_COMPATIBILITY.md)
- [Native music API](music.md)
- [Video editing, history and analytics](video.md)
- [Media operator API](media-operations.md)

Test authentication, timelines, posting, uploads, and notifications against the
exact Plamenu version you intend to support. Plamenu-specific APIs may change
incompatibly during the experimental release series.

## Post collections

A post collection is an ordered list of public original posts. Each post
retains its author. Clients can mix text, articles, events, polls and media in
one list. Removing a reference leaves the original intact.

| Client request | Result |
| --- | --- |
| `GET /api/v1/accounts/{id}/post_collections` | Actor's lists, including private lists for the owner |
| `POST /api/v1/post_collections` | Create with `title`, optional `description`, `visibility`, `pinned`, `sensitive` and initial `status_id` |
| `GET /api/v1/post_collections/{id}` | Metadata and 20 statuses per page, starting at `page=1`. Use `refresh=true` to revalidate a remote snapshot |
| `PATCH` or `DELETE /api/v1/post_collections/{id}` | Edit metadata or delete |
| `POST /api/v1/post_collections/{id}/items` | Append a public original by `status_id` |
| `PATCH /api/v1/post_collections/{id}/items/{status_id}` | Move using `direction=up` or `direction=down` |
| `DELETE /api/v1/post_collections/{id}/items/{status_id}` | Remove as curator or withdraw as post author |
| `GET /api/v2/search?resolve=true&q=…` | Exact URL matches in `post_collections`, separate from account `collections` |

Use an authenticated token with `read:collections` to browse and
`write:collections` to make changes. Reading status bodies also requires
`read:statuses`. Send IDs as decimal strings. The local `id` identifies a
collection on this server. Share the canonical `uri` with other servers.

Visibility defaults to `private`. Choose `public` to publish. Each account
can have up to 100 collections with up to 200 posts each and can pin six
public collections. Remote posts that cannot be resolved may appear on a
later refresh. Remote servers may restrict the types they display.

## Video playlists (experimental)

These are native Plamenu endpoints; see the [playlist guide](../members/video.md).
Reads use `read:statuses` when authenticated; mutations require `write:statuses`.

- `GET /api/v1/video_playlists`: public catalogue, optionally `mine=true` for
  accessible native collections and `max_id` for older results.
- `POST /api/v1/video_playlists`: `channel_id`, `name`, optional `description`
  and `visibility` (`private` default, `public`, `unlisted`).
- `GET /api/v1/video_playlists/{id}`: metadata, revision and ordered entries.
  Each entry has a string `id`, position, nullable status/title/Video URI,
  `available`/`unresolved`, start seconds and optional stop seconds. Inaccessible
  Videos do not leak titles, status IDs or media. `can_edit` is channel-scoped.
- `POST /api/v1/video_playlists/{id}`: required current `revision` and operation:
  `profile` (name/description/visibility), `add` (status_id or video_url and clip
  bounds), `move` (entry_id, one-based position), `clip` (entry_id and bounds),
  `remove` (entry_id), or `delete` (confirm equal to the exact playlist title).
  Clip bounds are integer `start_seconds` and optional `stop_seconds`; omission
  of the stop clears it. Duplicate Videos are distinct stable entries.
- `POST /api/v1/video_playlists/import`: `url`, guarded canonical metadata import
  or refresh; remote ownership is retained and editing is not granted.

IDs are strings; `revision` is an integer. JSON and URL-encoded bodies work.
Unauthorized/private/deleted reads return 404, missing OAuth scope 403, invalid
limits/bounds/confirmation 422, and stale revisions 409. Native playlist and
outbox mutations are one transaction. Account/channel lifecycle and accepted
collaboration determine authority. Public/unlisted AP roots, pages and elements
are independently readable for PeerTube's auxiliary fetches; private ones are
never exposed. This does not weaken authorized fetch on general status routes.

## Native video (experimental)

These are Plamenu APIs, not a PeerTube REST API implementation. ActivityPub
video interoperability follows the [federation contract](../federation/protocol.md).

Mastodon-compatible Status entities add `video_channels`: an array of Account
entities identifying verified publication channels visible to the requesting
viewer. Ordinary posts carry `[]`. This describes where the video was published;
it does not enumerate the author's channel memberships or collaborator grants.

- `GET /api/v1/video_channels` (`read:accounts`): list channels you own or have
  accepted access to, with `owner_id` and `role` (`owner`, `publisher`, `editor`).
- `POST /api/v1/video_channels` (`write:accounts`): create a channel with
  `username` and `display_name`. Responses include string `id`, `username`,
  `display_name`, actor `uri`, and `owner_id`.
- `GET /api/v1/video_channel_invitations` (`read:accounts`): pending collaboration
  or ownership invitations, with `channel_id`, `display_name`, invited `role`
  and `ownership_transfer`. Invitations confer no authority until accepted.
- `GET /api/v1/video_channels/{id}` (`read:accounts`): accessible channel profile
  and your role. Only the owner receives its collaborator grant list.
- `POST /api/v1/video_channels/{id}` (`write:accounts`): channel lifecycle action.
  Send `operation`: `profile` (`display_name`, `description`, at most 1000
  characters); `invite` (`username`, `role`); `revoke` (`username`); `accept` or
  `refuse` (your invitation/accepted collaboration); `transfer` (`username`);
  `cancel_transfer`; `accept_transfer` or `refuse_transfer` (recipient only);
  `delete`. Ownership acceptance and deletion require `confirm` equal to the
  immutable channel username. Success is `{ok:true}`. Unauthorized targets
  return 404; validation returns 422; an unsafe active handoff returns 409.
  Role changes require fresh consent. Transfers revoke all former collaborator
  grants and invitations and confer no implicit privilege on the former owner.
  Finish/cancel unpublished uploads, scheduled videos and live broadcasts before
  accepting ownership. Existing Video authors, URLs and social identities remain
  unchanged. Channel deletion removes its videos, including collaborators'
  publications, but not their accounts. See [the channel guide](../members/channels.md).
- Upload video through the shared media endpoint, then
  `POST /api/v1/videos` (`write:statuses`) with `channel_id`, `media_id`, `title`,
  optional `description`, `language`, and `visibility` (`public` or `unlisted`).
  Optional `category` (1–18) and `licence` (1–9) use PeerTube's numeric IDs;
  integer strings work in form bodies. Zero clears either field. Neither is
  inferred: unspecified does not grant reuse permission. Local licence choices
  mean CC BY/BY-SA/BY-ND/BY-NC/BY-NC-SA/BY-NC-ND 4.0 (1–6), CC0 1.0 (7),
  Public Domain Mark 1.0 (8), or All rights reserved (9).
  `spoiler_text` is a content warning of at most 500 characters;
  `sensitive` marks the media sensitive, and a nonempty warning also does so.
  Write `#hashtags` in the description to use the existing tag system.
  The authenticated creator must own or have accepted access to the channel;
  the unattached processed media must belong to that creator. Publication
  retains the actual creator as the Video author, not the channel owner.
  Publication returns the ordinary Status entity with a playable
  video attachment. Titles have 3–120 characters; descriptions have a separate
  10,000-character budget, also bounded after HTML serialization.
  Supply an RFC 3339 `scheduled_at` at least five minutes ahead to reserve
  the processed video instead and receive a scheduled-status entity. List,
  reschedule, or cancel it through `/api/v1/scheduled_statuses`. The video stays
  private until its due publication, which uses the same channel and metadata.
  The first-party `/videos` review form also accepts a wall-clock publication
  time in the author's configured time zone without JavaScript.
- `PUT /api/v1/videos/{media_id}/metadata` (`write:statuses`): sparsely edit
  `category` and/or `licence` on your published native Video. This ID is the
  primary media attachment ID, not the Status ID. Omitted fields stay unchanged;
  zero clears. Invalid IDs return 422 and unauthorized publications return 404.
  Owners/editors can manage all channel videos; publishers can manage only their
  own. The same authority applies to the normal Status edit/delete API, caption
  and chapter managers. Revocation takes effect even for the original author.
  The response is `{category, licence}`, each null or `{id, name}`; licence
  also has `url` (null when no versioned link is established). Changes enqueue
  the normal signed Video Update atomically; an exact no-op does not edit the
  timestamp. Edit title, description, language and warnings through the existing
  Status editor. `/videos/{media_id}/metadata` is the equivalent owner-only HTML
  editor, linked from `/videos` and the Video's ordinary edit form.

JSON `PUT /api/v1/statuses/{id}` additionally accepts `media_accessibility` entries
`{id, transcript, decorative, audio_described, visuals_conveyed_in_audio}` for
kept attachments. Omit the array to retain alternatives; each supplied entry
fully replaces that attachment's structured alternatives. Null/empty transcript
clears it, a 50,000-character limit applies, and the two soundtrack claims
cannot both be true. The update shares the status edit/outbox transaction and
channel authority. The Status media entity includes equivalent keys and
language-specific caption/transcript links. See [Video accessibility](../members/accessibility.md)
and the [federated alternative vocabulary](../federation/media.md).

Video attachments include a Plamenu `video_metadata` extension when metadata
has been stored. This uses the same category/licence shape as the edit response,
in draft previews, scheduled statuses and published/imported Status entities.
Remote labels and links are not trusted. A recognized PeerTube licence ID alone
does not establish a version: it gets a generic name (for example, `CC BY-SA`)
and null URL, unless the AP object supplies the exact supported canonical URL.
Explicit clears federate as zero-ID `Unspecified` objects: PeerTube accepts
these markers, whereas omitted/null category/licence fields leave its old
values untouched on Update. Native Video Hashtag names are sent without a
leading `#`, matching PeerTube's tag vocabulary; ordinary Note tags are unchanged.

Account entities include the Plamenu extension `video_channel`: true for
native video channels and false otherwise. A channel still has `group: true`
and federates as an ActivityPub `Group`; it is not a community submission
target. Remote channel classification is not yet represented by this extension.
Clients must not infer channel ownership or authorization from this flag.

### Planned live starts (iCalendar)

For a locally authored native live attachment, the Status media entity's
Plamenu `live` extension includes `calendar_url` and `channel_calendar_url`.
These are HTTPS iCalendar subscription URLs, not PeerTube REST endpoints:

- `GET /videos/live/{status_id}/calendar.ics` lists future starts of one
  public or unlisted broadcast. An unlisted feed is accessible to anyone with
  its URL; do not put it in a public directory. Private/deleted broadcasts
  return 404.
- `GET /videos/channels/{channel_id}/calendar.ics` lists future starts from
  public broadcasts only. Unlisted broadcasts never appear there.
- Append `?reminder=15` to either URL to include a 15-minute display alarm,
  or `?reminder=0` for no alarm. Other values return 400. The subscriber's
  calendar app, not Plamenu, delivers the reminder.

Both feeds are readable without an API token so ordinary calendar clients can
subscribe. They support `ETag`/`If-None-Match` and have a five-minute cache
lifetime. The feed describes *planned starts*, not guaranteed on-air times or
durations. Importing an `.ics` file once may not receive later reschedules;
subscribe to its URL for updates. Calendar-client-specific refresh behavior
varies.

### Public status embeds

`GET /api/oembed?url={local-status-URL}` returns an iframe snippet for a
public or unlisted local post, including native videos and live broadcasts.
Its frame URL is `GET /web/statuses/{id}/embed`; this is read-only and always
renders as an anonymous viewer, even if the browser holds a Plamenu session.
Private, direct, local-only and deleted posts cannot be framed. The ordinary
first-party HLS player, captions, descriptions and PeerTube-compatible P2P
choice are present inside the frame. Peer sharing defaults on where supported;
the choice appears **before** Play, explains network-address disclosure, and
can be turned off to use the server only. With JavaScript disabled, the
native/progressive video remains available without P2P. The frame is a
Plamenu contract, not a claim of PeerTube's full embed API compatibility.

## Identity statements

FEP-c390 uses signed statements to link an actor to a user-owned key. These
Plamenu endpoints are separate from the retired Mastodon Keybase API:

- `GET /api/v1/accounts/:id/identity_statements`: original verified JSON statements.
- `POST /api/v1/accounts/identity_statements`: publish a signed statement as the JSON body.
- `DELETE /api/v1/accounts/identity_statements`: remove one with `{"subject":"did:key:…"}`.

Writes require OAuth `write:accounts` and return the remaining statements.
Publishing replaces a statement with the same subject; up to ten are allowed,
with a 16 KiB limit per document. Invalid statements return 422. Both writes
send an actor Update to connected peers.

Supported proofs use Ed25519 `did:key` subjects, `DataIntegrityProof`,
`assertionMethod`, and `eddsa-jcs-2022` (also its legacy name `jcs-eddsa-2022`).
The verification method must be the subject DID or its canonical `#z6Mk…`
fragment. The statement must name the exact actor ID in `alsoKnownAs`.
Expired proofs are excluded from responses. Ethereum and legacy prehashed
Minisign proofs are not supported.


## Emoji reaction notifications

`pleroma:emoji_reaction` notifications carry `emoji`: Unicode text or a
colon-wrapped custom emoji shortcode. Custom reactions also carry `emoji_url`,
using the instance's media URL or proxy. These fields are present on both v1
notification entities and v2 notification groups. V2 includes the reacted
`status_id` and the post in `statuses`, including on the single-group endpoint.
Streaming uses the v1 entity shape.

Use the notification's `emoji_url` to display a custom reaction. Libraries
that convert response keys to camel case expose this as `emojiUrl`.

Notification responses also include reaction images in the reacted post's
`emojis` dictionary for clients that use that fallback. The post's text emoji
are preserved. If a reaction shortcode names a different image, `emoji` uses a
separate display alias from that dictionary. These aliases are not picker
entries or identifiers for reaction actions; those use `emoji_reactions.name`.
Ordinary status endpoints and stored/federated content are unaffected.
Scoped channel/group reaction fallbacks include the emoji in their HTML title.

## Managed actor notifications

`GET /api/v1/notifications` and `/api/v2/notifications` include Plamenu's
`plamenu:actor.*` extension types: `follow`, `follow_request`, `favourite`,
`reblog`, `emoji_reaction`, `comment`, `mention`, `quote`, `status`, `invitation`,
and `transfer`. The recipient is a real local user; the notification's `account`
remains the person who performed the action. Never interpret a channel request
as a personal `/api/v1/follow_requests/{person}/authorize` operation.

An `actor_contexts` array identifies each relevant hosted actor. Each entry has
`actor` (public Account), `kind` (`channel` or `group`), `event` (the suffix above),
and an absolute `action_url`. Native review destinations authenticate the current
viewer and check their current role and CSRF token. Notification possession does
not grant permission. Post-bearing types embed `status` in v1 and use the ordinary
`status_id`/top-level `statuses` relationship in v2. A personal mention or quote
and a channel reason for the same post share one canonical notification ID;
channel reasons take presentation priority.

These extension types carry Mastodon's `fallback` object (`title`, `summary`,
`details`) with escaped HTML and ordinary links. It is also included when
`supported_types[]` is absent, so streaming and push-triggered single-notification
fetches remain readable. Phanpy already supports this fallback contract; its
source does not need modification. Clients with their own extension UI can use
`actor_contexts` instead. Group-scoped `admin.report` events also supply a safe
fallback and a public group context. Notification reports use Mastodon’s public
Report/Account shape, including for staff; administrative email/IP information
stays on the separately authorized administration endpoints.

Scoped kinds are individually selectable in notification delivery preferences.
For Web Push, an explicit scoped alert switch wins; otherwise its existing
Mastodon switch applies (`comment` maps to `mention`, invitations/transfers to
`follow_request`). Other channel events map to their corresponding standard
switch. Withdrawals remove all recipients' copies of that exact source event,
without removing unrelated personal notifications. Notifications stranded on
hosted actors before this feature are reassigned to their current owner while
preserving IDs/timestamps and avoiding fresh push deliveries; historical editor
eligibility is not inferred.
