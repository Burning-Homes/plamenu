# Mastodon API 12 implementation plan for Plamenu

**Scope, 22 December 2026.** Plamenu 0.7.0-dev, based on the
[5.0.4 comparison](MASTODON_5.md). The original work order and acceptance
criteria follow the implementation record.

## Implementation status

Both instance endpoints now advertise **5.0.4** as the compatibility
prefix. The v2 response reports **API 12**. Plamenu keeps its own product
version. Use the numeric discovery field and individual capabilities when
adding client functionality.

| Delivered | Where to verify |
| --- | --- |
| Collection limits, announcement reaction policy across REST, web and streaming, Web Push discovery, search validation | [Client API](api/index.md) and [operator settings](operators/configuration.md) |
| Browser-bound OAuth registration, fresh login, invitation handling, credential state and scoped polling | [Authentication guide](api/authentication.md) and [registration tests](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/tests/registration.rs) |
| Four Home exclusions, both sort modes and pagination directions, saved own-post and boost settings, default warning field | [Paired checks](https://codefloe.com/plamenu/plamenu/src/branch/main/e2e/tests/test_mastodon_api12.py) and [timeline tests](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/tests/client_api.rs) |
| Mention restrictions at publication, collection URL resolution, account offsets, reviewed tag search, mute and application expiry fields | [Client API](api/index.md) and [authentication](api/authentication.md) |
| Collection report evidence, selected forwarding domains, admin IP, invite and role filters, warning presets and email controls | [Reports and account moderation](api/index.md#reports-and-account-moderation) |
| Staff dashboard and role-filtered server checks, ignored checks, independent NodeInfo opt-ins | [Monitoring guide](operators/monitoring.md) |
| Audience labels, reply warning, filter controls, hidden interaction totals, post-menu subscriptions, Public feeds and Custom Feeds | [Member guide](members/index.md) and [composer](members/posting.md) |

Home settings links to saved custom feeds and groups and offers the
creation links available to that account. This uses the existing local
column order. It creates no new server-side favorites collection.

### Compatibility choices

- Plamenu keeps direct posts in Conversations by default. REST clients can
  opt into eligible direct posts with `exclude_direct=false`. Following a
  sender alone never grants access. Explicit `false` and `0` disable an
  exclusion on Plamenu. In 5.0.4 both strings enabled the reply exclusion
  in the live comparison. For a cross-server client, omit unused filters.
- `source.spoiler_field` is intentional. The comparison allows this one
  additional field under credential source. It stays separate from media
  sensitivity. Migration 0228 preserves existing Home visibility, while new
  users start with their own boosts hidden.
- Approval follows actual local policy. Registration reasons are optional.
  A revoked token cannot read state. Permanent deletion removes the user,
  a local memorial login has no creation path and Plamenu does not enforce
  mandatory second-factor enrollment. Those states have no usable owner
  token here. The staff storage probe checks local directory metadata only.
- An unfinished OAuth prompt expires after ten minutes or a process restart.
  A multi-process deployment needs affinity. A version rollback must keep
  migration 0228 and account settings intact. Older binaries can reject a
  newer migration ledger. Use a compatible binary or a tested backup
  restore, and remove new TOML keys before starting an older parser.

### Search, feeds and client behavior, 22 December 2026

The [client API guide](api/index.md) covers search consent, library membership,
advanced operators, hashtag combinations, public feed filters, server-sent
events, media streams, custom thumbnails and thread refresh polling.
Social graph and interaction pages use their relationship row IDs as cursors.
Follow the returned links to request the adjacent newer page.

Migration 0230 adds search indexes for post titles, warnings, media text and
poll choices. Visibility, indexing consent and library relationships are
checked when reading results. Migration 0231 records the account named by an
unverified preview card separately from the verified author. Only that reader
receives a positive missing-attribution flag.

The thread refresh ID is bound to a reader and a queued reply crawl. A handle
can expire on process restart, after an hour or under cache pressure. Threads
with more than 2,048 visible descendants still load and refresh without
retaining an extra ID snapshot. A worker's raw fetch count stays private.

Plamenu preserves its existing handle resolution for actors without an
account address and for communities and people sharing an address. The [remote handle policy](federation/protocol.md#remote-handle-ownership)
keeps account IDs, keys and relationships tied to the actor URI. Migration
0232 records verification, disputes and invalidation separately from identity.

The subsequent handle-ownership run passed all 130 cases in one invocation
with no skips. It covered 117 Mastodon 5.0.4 and client cases plus 13 Lemmy
0.19.20 federation cases. Two disposable Mastodon actors exchanged an
address without advance notification. The test checked that the old follow
and direct mention stayed with the original actor, profile refresh picked
up the new address and an edit could not redirect the conversation.
Lemmy advertised a person and community together. Both remained discoverable
and the typed mention selected the person. Chromium and Firefox displayed
the retired address and the replacement profile separately.

Verification used the same Mastodon 5.0.4 pair as the earlier qualification.
The full run passed 113 of 116 cases. The three remaining cases passed on a
targeted rerun with the same Plamenu binary. Two fixtures now exercise explicit
indexing consent and one waits for emoji ingestion after the status arrives.
The run includes both Mastodon.py flows and checks hashtag filters and paging
against each server. Mixed scenarios requiring another server implementation
are outside this pair.

The focused Rust checks passed 121 database and 395 server tests. Chromium
and Firefox both exercised signed-in mobile search, OAuth and Phanpy Home.
Masto.js checked library search and a local hashtag feed.

### 5.0.4 compatibility qualification, 22 December 2026

The candidate used the proposed prefix on an isolated pair with Mastodon
`v5.0.4` (`ba8e15a133`). After the run passed, the same source change was
applied to the checkout and the tested executable was deployed locally.
Both v1 and v2 discovery responses were checked again.

- **116 paired tests passed with no skips.** These include the previous
  115 and a two-server check of profile filters, exclusive cursor bounds,
  page order and Link headers. Mastodon.py exercised version detection,
  authorization codes, development tokens and ordinary client actions.
  The pair excludes three fixtures that need an additional GoToSocial,
  Mitra or Pleroma instance.
- **320 focused Rust tests passed** across 18 integration targets. These
  included suspended collection owners, legacy scheduled quotes, profile
  paging in both orders, notification fallback negotiation, OAuth scopes,
  two-factor challenge binding and inactive campaign endpoints.
- Chromium and Firefox each exercised sign-up with PKCE, fresh login,
  denial, HTTP Basic client authentication, both UserInfo methods,
  fragment and form POST callbacks, Masto.js account and timeline actions
  and Phanpy sign-in through rendering a real Home post.
- A method and path comparison of the running Rails route table against
  Plamenu’s route declarations matched 281 of 282 v1/v2 entries after
  normalizing path variables. Mastodon routes a wildcard to its streaming
  service. Plamenu exposes explicit WebSocket and health routes. This
  comparison checks presence only. It does not imply support for every
  streaming transport, parameter combination or Doorkeeper management route.
- Tusky source at `480dd71` had 109 matching Mastodon method and path
  pairs and two separate Pleroma subscription calls. No Android emulator
  was installed for an interactive Tusky session.

Migration 0229 adds a nullable callback mode to the existing short-lived
two-factor challenge. Older challenges use query mode. Retain the migration
ledger on upgrade. The public API guide covers
[client behavior](api/index.md) and [authentication](api/authentication.md).

Discovery reports no active annual campaign. With no campaign, accounts
are ineligible, report lists are empty and generating a report queues
nothing. Donation campaign discovery returns 204. Actual campaign content,
report generation, retention and sharing need product decisions. Operator
status and privacy policy links remain null when no page exists.

### Earlier API 12 verification on 22 December 2026

- The complete default workspace run passed 3,651 tests. The two opt-in
  discovery tests passed separately, including a signed Mastodon directory
  import and the Chromium journey. The unrelated opt-in Mirlo test and the
  full multi-peer fleet were outside this run.
- All 115 selected Mastodon and client tests passed on API 12 with 5.0.4.
  The set includes the previous 113, credential and discovery checks,
  and all 16 combinations of Home exclusions. Mastodon.py exercised its
  authorization-code and development-token paths. Client comparison used
  disposable accounts on an isolated pair. No production client was connected.
- Chromium and Firefox completed browser sign-up with PKCE, forced login
  and cancellation. Masto.js 8.0.1 verified account state, posting, replies,
  favorites and filtering. A local Phanpy 2026.11.30.d173716 build completed
  sign-in and displayed the post. The native checks covered audience labels,
  warning defaults, keyboard minimize and resume, subscription changes,
  column refresh and Russian mobile pages with JavaScript disabled.
  The targeted axe scans covered the filter and minimize controls only.
- The six focused performance checks used the existing benchmark dataset.
  Median latency and SQL calls were 15.1 ms / 32 for sparse REST Home,
  88.7 ms / 33 for dense REST Home and 18.4 ms / 44 for web Home.
  List, thread and profile pages stayed within their budgets. The Web Home
  query ceiling was tightened from 45 to 44. No limit was increased.
- Read-only PostgreSQL plans with replies, boosts and quotes excluded
  used the account index for receipt order and the account/sort-time
  index for publication order, in both directions. An extreme request for
  the oldest 20 matching rows on the dense account took 1.15 s on the
  first receipt-order plan with 7,091 block reads. Repeating that query
  took 62 ms with 175 block reads. Expect higher latency on cold history.
- Clippy with warnings denied, the portable harness, SQLx metadata
  comparison, both test inventories and the handbook checks passed.

These results cover selected client paths. They do not certify every legacy
endpoint, the full browser matrix, a production mail service or live
Web Push providers. The qualification included no release or deployment
of Plamenu.

### Repeating the browser check

Use a disposable account and a separate, trusted HTTPS test origin. Keep
credentials, callback codes and cookies out of screenshots and reports.

1. Register an app with read and write access. Discover the numeric API
   revision, `registrations.oauth` and collection limits. Follow the
   [authorization guide](api/authentication.md) with `prompt=create`.
   Verify callback state and exchange the code with PKCE. Read the account
   state with the new token.
2. Publish a tagged public post and a reply. Favorite the post. Check
   Home with and without replies excluded. In the web client, follow the
   hashtag from the post menu and check that the reverse action appears.
3. Enable the warning field in Preferences. Enter a draft and warning in
   the New post column. Open Home settings and change a filter. Verify that
   both fields keep their values and the refreshed timeline uses the filter.
4. Reply to a followers-only post. Check the audience label and choose a
   broader audience to see the warning. Cancel without publishing. Test
   the mobile filter and composer in Russian with scripts disabled.
5. Request fresh login from a signed-in browser. Verify denial returns
   `access_denied`, then repeat with credentials. In a clean browser
   profile connect Phanpy to the test origin and verify the original
   post appears on Home. Remove test posts after the check.

### Decisions left open

| Decision | Recommended starting point | Reason to decide before implementation |
| --- | --- | --- |
| Private drafts across reloads, account switches and devices | Keep the in-page draft only. | Retention, encryption, attachments and conflict resolution affect other accounts on shared browsers. |
| Security key without TOTP | Design recovery and last-factor removal together. | Prevent lockouts and accidental removal of a second factor. |
| Relay broadcast and author consent | Keep current subscriptions unchanged until withdrawal semantics are explicit. | Edits, queued posts and previously delivered content cross server boundaries. |
| Moderation workflow and external lists | Keep staff review, audit records and local overrides. | Template precedence, appeals and removal of third-party decisions need operator policy. |
| Directory promotion, crawler policy and public metadata | Leave promotion opt-in and define which profiles and posts can be indexed. | Visibility, local-only posts and opt-outs must stay consistent with caches. |
| Federation signing requirements and deletion fan-out | Keep existing delivery reach while testing peer support separately. | A narrower recipient set can miss fetch-only peers. |
| Persistent favorite feeds, navigation density, contrast and accent palette | Use saved column shortcuts first. | A synced favorites model and a new visual identity require product choices. |

## Original acceptance plan

## What would count as complete?

An app can discover support, sign up or sign in, explain why a new account
is waiting, resume after approval, and page through a filtered Home timeline.
It can discover collection limits, respect announcement policy and read
the user's preferences. Staff clients can retrieve authorized server checks.
Existing clients can still sign in, post and receive notifications.

Use the [API version definition](https://docs.joinmastodon.org/entities/Instance/#api_versions-mastodon),
[developer announcement](https://blog.joinmastodon.org/2026/11/mastodon-5-0-for-devs/)
and [4.7.5 to 5.0.4 source changes](https://github.com/mastodon/mastodon/compare/v4.7.5...v5.0.4)
together. The target is the complete change from API 11 to 12, including
adjacent client-visible changes in 5.0.4. Audit the older behavior those
changes depend on. Record legacy endpoint gaps separately. A version number
alone cannot certify every historical Mastodon endpoint.

The baseline passed 103 Mastodon federation cases and 10 related client and
local checks. They establish interoperability for the paths exercised.
They do not exercise the new sign-up flow, filtered pagination or staff API.

## Delivery order

| Step | Deliverable | Depends on | Proof required before closing |
| --- | --- | --- | --- |
| 0 | Reproducible 5.0.4 reference cases | Existing pinned images | Each new case has an upstream result and a Plamenu expectation |
| 1 | Collection discovery, announcements, search and related response changes | 0 | Exact fields, types, errors, permissions and disabled behavior |
| 2 | Account state and restricted credential lookup | 0 | Pending users can explain their state and cannot act as active users |
| 3 | OAuth sign-up, reauthentication and discovery | 2 | Browser to callback to token to first successful post |
| 4 | Home filters, pagination and saved preferences | 0 | Both orderings, both cursor directions and private audience tests |
| 5 | Authorized server checks | 0 | Dashboard, scoped API, restricted staff and ordinary user cases |
| 6 | API 12 advertisement and client qualification | 1–5 | Same candidate passes the release criteria below |

Start with 0 and the audience wording correction in the interface section.
Steps 1, 4 and 5 can proceed independently of the registration work.
Keep the version change separate so it can be reverted without rolling back
user data. No hosted releases or automatic test runs are needed for this plan.

## 0. Establish the reference

- Extend [shape parity](https://codefloe.com/plamenu/plamenu/src/branch/main/e2e/tests/test_shape_parity.py) with behavioral
  comparisons over HTTPS. Use fresh accounts, a private test application,
  an isolated mail catcher and controlled approval, invite and reaction
  settings. Keep the normal standing accounts unchanged.
- Compare status codes, JSON types and nulls, scope failures, redirect
  destinations, response headers, ordering and side effects. Normalize IDs,
  hosts and times by mapping them to fixtures. Keep intentional Plamenu
  extensions explicit. Save sanitized evidence without tokens, cookies,
  sign-up links or message bodies.
- Test omitted, true, false, 1 and 0 separately. In the pinned
  [Home implementation](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/feed.rb)
  the options are used as Ruby conditions. A string spelling false can behave
  differently from an omitted option. Use typed booleans in Plamenu and
  document measured differences. Test replies to self and to the viewer
  separately before interpreting the upstream reply exception.
- Resolve the content warning discrepancy explicitly. The
  [accounts documentation](https://docs.joinmastodon.org/methods/accounts/)
  lists `source[spoiler_field]` for API 12. Upstream
  [reverted that setting](https://github.com/mastodon/mastodon/commit/57e2c2ef5159d581dd561c05f7365b48fcaefb6d)
  before 5.0.4. Treat support for the documented field as a Plamenu addition.
  Test an actual write and read-back, and allow that single extra field only
  in credential responses when comparing with the pinned peer.

## 1. Close the smaller client gaps

| Area | Change and acceptance test |
| --- | --- |
| Instance | Publish `configuration.collections` in [v2 instance](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/api.rs) from the [existing constants](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/db/src/collection.rs). Check `max_items` 25, `max_name_length` 40 and `max_description_length` 100 against actual create and update validation. Keep the v1 registration booleans intact. |
| Announcements | Add `reactions_allowed` to each announcement. Use one operator setting, enabled by default, matching the [5.0.4 model](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/announcement.rb). When disabled, show an empty reaction list, hide web controls, reject authorized PUT and DELETE with 400 and emit no reaction events. Preserve stored reactions for re-enabling. Test REST, stream snapshots and the web form through [shared handlers](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/announcements.rs). |
| Apps and Web Push | Remove the empty legacy `Application.vapid_key` from registration and verification once older client fixtures pass. Keep the actual `configuration.vapid.public_key` working. Exercise subscription, delivery and unsubscribe with existing keys. |
| Search | [Search](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/search.rs) currently returns empty results for a blank normalized query. Test missing, blank and malformed queries against v2, including 400 responses. Preserve valid zero-limit behavior. Resolve URLs with uppercase schemes through the existing guarded fetch path. Keep anonymous search policy and remote-resolution restrictions. |
| Related changes | Compare scheduled quote IDs and policies, unavailable media URLs, suspended account collections, and user-token requirements for quote revocation and interaction-policy changes. Assert Plamenu's public, inaccessible and app-only cases. Keep the existing stable collection routes. The removed alpha aliases need no implementation. |

Also test client startup with the two [preference keys](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/preferences_serializer.rb)
from step 4. Treat upstream follow-source analytics as optional. Accept a
client's `ref` without making a successful follow depend on tracking.

## 2. Return real account state

The current [credential serializer](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/entities.rs) can
return fixed active values because every caller requires an active user.
Replace that assumption before admitting pending users.

1. Centralize the five fields `functional`, `confirmed`, `approved`,
   `error_code` and `error`. Map local conditions in the
   [upstream precedence order](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/user.rb).
   Use stable codes and localized explanations. Active accounts have two
   null error fields. Keep state out of public Account and ActivityPub data.
2. Allow `allow_nonfunctional=true` only on
   `GET /api/v1/accounts/verify_credentials`. Share active-token lookup,
   session lifetime, scope, application and IP/email restrictions with
   [normal authentication](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/auth.rs). The existing
   `AnyStateUser` email extractor skips checks that must still apply here.
   Keep the ordinary extractor unchanged for other endpoints.
3. Test the state matrix below with both `profile` and `read:accounts`.
   Compare [upstream credential tests](https://github.com/mastodon/mastodon/blob/v5.0.4/spec/requests/api/v1/accounts/credentials_spec.rb).
   No status lookup may restore revoked credentials or silently sign a
   browser into a disabled account.

| Situation | Expected outcome |
| --- | --- |
| Active | Default and opted-in reads agree. Credential updates report the same state. |
| Unconfirmed, including also awaiting approval | Default 403. Opted-in read reports `pending_confirmation` and both actual flags. |
| Confirmed, awaiting approval | Default 403. Opted-in read reports `pending_approval`. Approval changes the next read without a new account. |
| Disabled or suspended | Compare `login_disabled` and `account_suspended` for a still-valid owner token. Enforce existing revocation, deletion and policy boundaries. Test overlapping conditions. |
| App-only, wrong scope, expired, revoked or missing token | Match the reference error for each applicable case. No credential data. |
| States without a local equivalent | Record whether `account_deleted`, `memorial` and `2fa_required` can occur. Never manufacture accounts or disclose deleted profiles to populate a code. |

For every restricted state, exercise Home, streaming, posting, edits and
profile updates as negative controls. Keep legitimate confirmation and
resend routes available only under their existing rules.

## 3. Complete the app sign-up journey

Follow the [OAuth API](https://docs.joinmastodon.org/methods/oauth/) and
[pinned browser scenarios](https://github.com/mastodon/mastodon/blob/v5.0.4/spec/system/oauth_spec.rb).

- Extend [authorization](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/oauth.rs) with
  `prompt=login`, `prompt=create` and `invite_code`. An omitted prompt keeps
  today's account chooser. A signed-in member must explicitly reauthenticate
  or switch accounts for a requested fresh login or sign-up. Preserve the
  multi-account roster and existing second-factor flow.
- Validate the app, exact callback, scopes and PKCE first. Store the validated
  request, state, prompt and invite server-side behind a short-lived,
  single-use browser binding. Recheck on completion. Cover concurrent tabs,
  form errors, cancellation, stale invites, changed callbacks, replay and
  wrong verifiers. Return cancellation only to a validated callback.
- Reuse [registration](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/registration.rs) for rules,
  invitation consumption, closed and approval modes, email delivery,
  reserved names and abuse controls. Show the requesting app and permissions
  before completion. Preserve consent for existing accounts. Bind any
  combined sign-up and consent to that exact app and grant.
- On success return an authorization code even when confirmation or
  approval is pending. Exchange it using the usual token endpoint. Check
  the creator application recorded on the user against the
  [resend rule](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/emails.rs). A second app must
  never inherit that right. Verify the app can poll state, complete both
  gates and post once, including installations without outgoing mail.
- Only then expose `prompt_values_supported` with `login` and `create` in
  [OAuth discovery](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/wellknown.rs) and
  `registrations.oauth` in v2. Distinguish capability from whether
  registration is open. Audit `reason_required`, `min_age`, `message` and
  `url` against real local policy. Keep `POST /api/v1/accounts` working
  with the upstream deprecation header. Document the preferred flow in
  [client authentication](api/authentication.md).

## 4. Make Home filters work across pages

The [REST handler](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/timelines.rs) currently
supports only an older-page cursor for Home. The [database queries](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/db/src/status.rs)
use different ordering keys for published and received time and exclude
direct messages entirely.

- Implement `exclude_direct`, `exclude_reblogs`, `exclude_quotes` and
  `exclude_replies` as independent request options. Test all 16 combinations
  with a mixed feed. Apply predicates before each per-author and per-tag
  limit in both queries. Preserve blocks, mutes, exclusive lists, language
  rules, group deduplication, reply preferences and visibility checks.
- Probe Home with sender, mentioned follower, mentioned non-follower and
  unrelated viewer accounts. [Upstream delivery](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/fan_out_on_write_service.rb)
  can put direct posts on Home. Require a positive example before testing
  exclusion. Match authorized REST delivery, keep Plamenu's native Home
  explicitly message-free by default and retain Conversations. Never let
  an ordinary follow, a tag or a list grant access to a direct post.
- Implement exclusive `max_id`, `since_id` and `min_id` bounds. Test nearest
  newer versus newest results, equal timestamps, late remote arrivals,
  missing anchors and empty pages. Follow actual next and previous Link
  headers with filters and limits intact. Check for gaps and duplicates
  against a fixed fixture. Keep request filters separate from subscriptions.
- Store `displaying:own:posts` and `displaying:own:boosts` per user and expose
  them through [preferences](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/compat.rs).
  Proposed defaults for new users follow Mastodon, posts shown and boosts
  hidden. Preserve existing users' current behavior on upgrade. Verify web
  Home, columns, REST and live updates agree on saved preferences. Keep
  list, notification and conversation semantics independent.
- Add the documented warning-field preference to [source updates](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/accounts_api.rs)
  and the composer. Check partial form, multipart and JSON updates, omitted
  values, account switching and reload. Keep warning text, warning field
  visibility and sensitive media independent.
- Check query plans and the [existing performance budget](DEVELOPMENT.md)
  with sparse matching rows, many follows and many tags. Avoid unbounded
  scans and per-status queries. Regenerate SQLx metadata for changed SQL.

## 5. Give staff actionable health checks

Implement `GET /api/v2/admin/server_checks` beside
[admin metrics](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/admin_metrics.rs). Require
`admin:read`, dashboard permission and authorization for each check.
Match the [server check fields](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/admin/server_check_serializer.rb)
including nullable timestamps, ignored state, severity and setup links.

Use Plamenu's database schema, worker progress, delivery backlog, media
privacy and server rules. Link each failing check to its remediation.
Reuse the status data in a staff page. Cache costly probes and show their
age. Test healthy, stale, ignored, failed and insufficient-permission
states. Never expose credentials, internal addresses or raw exceptions.
Skip infrastructure checks for services Plamenu does not use.

## 6. Decide when to advertise API 12

- Run the focused Rust suites with nextest, the new reference cases, the
  existing 113 checks and an independent OAuth browser client against the
  same build. Require zero unexplained failures or skips. Verify an older
  client and one that uses API 12 discovery. Keep the full multi-peer fleet
  a separate manual check.
- Test fresh and upgraded databases. Use additive settings migrations,
  expire abandoned OAuth requests, check downgrade behavior and retain
  existing credentials and preferences. Run `./dev sqlx-check`,
  `./dev check`, `./dev gate-inventory` and `./dev docs-check`. Update
  inventories when tests change. Run affected browser and accessibility
  journeys in English and Russian, including mobile and no-script paths.
- Change the numeric marker in [instance metadata](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/api.rs)
  and [its tests](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/tests/api.rs) last. Re-run discovery and
  client journeys with 12 visible. Evaluate the separate
  [compatibility prefix](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/lib.rs) against clients
  that branch on it. Keep Plamenu's product version independent. Publish
  tested capabilities and known differences in the API guide.
- If a regression appears, withdraw the affected discovery claims and
  restore the previous behavior. Keep valid grants usable, allow in-flight
  sign-ups to finish safely or restart, and account for cached discovery
  responses. Do not remove newly stored preferences during rollback.

## Interface work to ship alongside the API

These recommendations adapt the [Mastodon redesign](https://blog.joinmastodon.org/2026/12/mastodon-5.0/)
to Plamenu's [posting tools](members/posting.md), [columns and bookmark folders](members/index.md).
The first two changes have the greatest immediate benefit.

| Order | User task and design decision | How to verify |
| --- | --- | --- |
| First | **Know who can read a post.** Correct “Only your followers” in English and Russian to include mentioned accounts. Show an audience label beside the author on restricted cards, quotes and thread views. Show the sender the resolved recipients of a direct reply and warn before widening the audience. Retain Local only. | Test follower, mentioned non-follower, stranger and blocked viewer. Compare each label with actual permissions. Avoid revealing private recipients in previews, quoted cards, accessible names or streams. Explain that messages lack end-to-end encryption. |
| With step 4 | **Control Home without losing context.** Put temporary filters near the feed and persistent own-post and boost settings in reading preferences. Let readers hide interaction counts while retaining the selected state and access to actions. | Verify the same account in one column, multiple columns and after refresh. Distinguish an empty filtered feed from a failed load. Show how to clear filters. Keep numeric API counts intact. |
| Next | **Write while reading.** Keep the full-page form visible. Offer a New post column beside Home. Show audience, language and quote policy together, with immutable visibility indicated during editing. Retain inline replies, preview, scheduling, transcripts, captions and media descriptions. | Preserve the draft when changing Home filters or returning from an inline reply. Cover account switches and cancellation. Keep a working full-page form. |
| Next | **Find a feed or act on a post.** Rename Live feeds to Public feeds to distinguish broadcasting. Label lists Custom Feeds. Offer custom feed and group shortcuts with a direct create action. Add follow/unfollow on a post's tags, quick copy and per-author boost controls. Use existing mute, copy and list handlers. | Test mobile and desktop, keyboard, back navigation and no-script fallbacks. Preserve folder selection, list exclusivity, reading position and column order. Plamenu already labels its inbox Messages. |
| Later | **Recognize the server and adjust readability.** Surface server identity and the active account in collapsed navigation. Add selectable accent and contrast controls using existing palette tokens. | Check light, dark, forced colors, reduced motion, text zoom, both locales and mobile widths. Preserve recognizable controls without a wholesale icon or typeface replacement. |

Keep **durable drafts** separate from in-page recovery.
Before persisting text or attachments, define per-account ownership, private
draft handling, expiry, logout behavior, conflict resolution and cleanup.
Do not place sensitive drafts into a shared browser store by default.

## Other functionality worth adopting

| Priority | Proposed scope | Boundary and acceptance test |
| --- | --- | --- |
| High | **WebAuthn independently of TOTP.** Allow a security key as the first second factor. Update [enrollment](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/webauthn.rs), login, OAuth, recovery and removal together. | First verify recovery codes and last-factor safeguards. Exercise key-only, TOTP-only, both, loss and passwordless sign-in. Removing one factor must not silently drop the other. |
| High | **Relay consent.** Add broadcast-only and author opt-in to [relay management](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/relays.rs). Explain the destination, who operates it and which public posts qualify. | Keep existing subscriptions stable. Test opt-in, withdrawal and queued delivery, including edits and deletion of previously shared posts. Exclude restricted posts. Suppress import on broadcast-only relays. |
| Next | **Moderation.** Combine report context, account actions, consequences, action-specific templates and appeal history. Show the registration app when authorized. | Preview the effect before confirmation. Preserve permissions, audit records and existing general templates. Show who handled an appeal only to authorized staff. |
| Next | **External discovery.** Separate offering this server to directories from [acquiring remote content](operators/discovery.md). Support explicit NodeInfo directory and recommendation choices, crawler policy and structured metadata on eligible public pages. | Default external promotion off. Check opted-out profiles, unlisted posts, private replies, suspended accounts and cache invalidation. Crawling directives cannot enforce privacy. |
| Investigate | **Federation reach and cost.** Test proof-only forwarding and inbound ML-DSA-44 HTTP signatures separately from existing proof verification. Measure account deletion fan-out before designing targeted delivery. | Keep broad delivery for incomplete history, migrations and [self-destruct](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/self_destruct.rs). Verify deletion reaches fetch-only peers. Measure the compatibility cost of requiring signed actor fetches before changing defaults. |
| Defer | **External moderation list synchronization.** Upstream still marks it experimental. | Require source attribution, previewed differences, local overrides, removal semantics, failure handling and rollback before automatic enforcement. |

Avoid adding tracking merely to count follow sources. Preserve Plamenu's
native music, video, groups, reactions, local-only publishing and rich text.
Reconsider labels such as Like or Save only after testing how they coexist
with emoji reactions, bookmark folders and saved music.
