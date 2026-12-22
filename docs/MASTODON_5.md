# Mastodon 5.0.4 and Plamenu

This comparison covers Mastodon 5.0.4 and Plamenu 0.7.0-dev at 508152aa
with the credential response fix. It separates live interoperability from a
review of the two web clients and their source. A passing federation test
does not imply that a client can use every Mastodon API feature.

See the [API 12 implementation plan](MASTODON_API_12_PLAN.md) for the work order,
acceptance tests and interface recommendations.

**Baseline note.** The gaps below describe the initial comparison. See
[implementation status](MASTODON_API_12_PLAN.md#implementation-status)
for changes since then, remaining decisions and current verification.

## Live results

The December 22, 2026 run passed **113 of 113** selected cases on an
isolated pair with fresh databases. The federation inventory accounted for
48 inbound, 43 outbound and 12 bidirectional cases. Ten additional checks
covered client and local behavior, including Mastodon.py. The run included
post edits, quotes and revocation, collection consent, account migration,
moderation, streaming and signing-key rotation. It excluded scenarios
requiring an additional foreign server.

The upgraded standing instance was checked separately for migrations,
API version, streaming health, a live worker and readable account keys.
The comparison below draws on upstream release materials and source review.
It does not measure browser usability or accessibility conformance.

## What to tackle first

1. **Make the audience visible before and after posting.** Plamenu’s English
   followers-only hint says “Only your followers”. The access check also
   admits mentioned accounts. Say “Your followers and people you mention”.
   Show a persistent audience label on restricted posts, including at narrow
   widths and without JavaScript. For direct replies, show the recipients
   visible to the viewer and make any additional recipients apparent before
   sending. Keep the explanation that private mentions lack end-to-end
   encryption. Never infer a private recipient list from a public thread.
2. **Give readers control of Home.** Add separate preferences to hide
   interaction totals, the reader’s own posts and their boosts. Keep the
   reader’s own like and boost state visible. Support the four Home API
   filters below before pagination, including when fetching the next page.
3. **Support app-driven sign-up.** An app needs to distinguish an account
   waiting for email confirmation from one waiting for approval. Test that
   path with a real OAuth client, including denied, expired and revoked
   credentials, before advertising API 12.

The first issue is observable today in
[the English hints](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/locales/en-US/main.ftl),
[the visibility check](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/entities.rs) and
[the posting guide](members/posting.md). It affects what people think they
are sharing even when delivery works exactly as intended.

## What changed for readers and authors

| Area | Mastodon 5 | Plamenu at baseline |
| --- | --- | --- |
| Audience | Labels beside the author identify followers-only posts. Messages and private replies name the first recipient and count the others. The unlisted option sits under Public as a search and discovery choice. | [Post cards](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/view.rs) use a visibility icon with a tooltip. The composer offers Unlisted and an additional Local only audience. Check actual search behavior before promising search exclusion. |
| Composition | A centered composer minimizes while the author reads the thread. Audience, language and quote permissions sit above the text. Authors can mark media sensitive at the attachment. Upstream [reverted the default warning-field setting](https://github.com/mastodon/mastodon/commit/57e2c2ef5159d581dd561c05f7365b48fcaefb6d) before 5.0.4. | Visibility and quote policy are already separate. The [Home columns](members/index.md) composer can keep a draft beside the feed, switch to a reply and restore the draft in the same page. The ordinary composer lacks the same minimize and resume interaction. A default sensitive-media flag serves a different purpose from opening the warning field. |
| Navigation | The server name and icon lead a collapsible sidebar. Users create and switch custom feeds there. | [Navigation](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/layout.rs) leads with Plamenu and links to Lists. Home can show individual lists and groups in a configurable layout of up to 12 columns. Retain inline replies and offer faster access to saved feeds. |
| Feed actions | Follow a tag or mute an author in place. The share action makes copying a link easier to find. | The post menu already offers mute and copy link. Tag following is less direct. [Reading preferences](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/db/src/user.rs) include boost collapsing and timeline order, without the separate own-post and count controls. |
| Look and feel | Five accents combine with light, dark and high contrast modes. Inter, Phosphor icons and brief like and boost animations replace older styling. | Plamenu has system color schemes, reduced motion and forced-color styles. Selectable accents and an independent contrast switch would add choice. Audience text has a clearer immediate benefit than changing fonts or icons. |

Mastodon renamed Lists to Custom Feeds, Favourites to Likes, Bookmarks to
Saved Posts, Private Mentions to Messages and Live Feeds to Public Feeds.
The last change is particularly useful for Plamenu because it also offers
live broadcasts. These are web labels. Existing API paths and activity
names still matter to clients.

See the [release walkthrough](https://blog.joinmastodon.org/2026/12/mastodon-5.0/)
and [design rationale](https://blog.joinmastodon.org/2026/10/5.0-a-closer-look/).
The shipped composer can minimize. Mastodon describes docking and inline
replies as future work.

## Client compatibility

The live `/api/v2/instance` responses advertised Mastodon API **12** and
Plamenu API **11** at baseline. The [qualification record](MASTODON_API_12_PLAN.md#504-compatibility-qualification-22-december-2026) covers the move to API 12 and the 5.0.4 prefix.
The [Mastodon developer notes](https://blog.joinmastodon.org/2026/11/mastodon-5-0-for-devs/)
describe the contract.

| Surface | Finding |
| --- | --- |
| CredentialAccount | The live comparison caught a missing `state`. The fix adds all five fields for active accounts on credential reads and updates. Ordinary public accounts omit them. [Authentication](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/auth.rs) still rejects nonfunctional accounts. |
| Registration | Plamenu has registration and OAuth consent. [OAuth](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/oauth.rs) lacks the new `prompt=create` handoff and [credential lookup](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/accounts_api.rs) lacks opt-in `allow_nonfunctional` state reporting. Mastodon deprecated direct account creation through the REST endpoint. |
| Home | [Plamenu Home](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/timelines.rs) does not apply `exclude_direct`, `exclude_reblogs`, `exclude_quotes` or `exclude_replies` like [Mastodon Home](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/timelines/home_controller.rb). Account timeline filters do not cover Home. |
| Collections | Creation and consent work. Plamenu’s [limits](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/db/src/collection.rs) match the peer’s 25 members, 40 name characters and 100 description characters. The [instance response](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/api.rs) lacks `configuration.collections`, so apps cannot discover them there. |
| Announcements and push | Mastodon exposes `reactions_allowed` and can disable announcement reactions. Plamenu lacks that field. Plamenu still returns a legacy empty `Application.vapid_key` alongside the real VAPID public key in instance configuration. Mastodon removed the legacy field. |

## Administration and federation

- **Distribution consent.** Plamenu [subscribes at server level](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/relays.rs).
  Mastodon adds author opt-in and broadcast-only relays. The latter send
  public posts without importing the relay’s feed.
- **Account security.** Plamenu supports passwordless login, but
  [security-key enrollment](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/webauthn.rs) still
  requires TOTP. Mastodon allows WebAuthn as a second factor without TOTP.
- **Moderation.** Mastodon combines account and report actions, scopes
  prepared replies to particular actions and adds Server Health with
  `/api/v2/admin/server_checks`. Plamenu has [delivery diagnostics](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/admin/instances.rs)
  and [general warning templates](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/db/src/warning_preset.rs).
  Mastodon’s domain-list synchronization remains experimental.
- **Federation.** Mastodon 5 forwards proof-bearing activities without a
  legacy LD signature, adds inbound ML-DSA-44 HTTP signature verification
  and can target account deletions using signed actor-fetch history.
  Plamenu already [handles integrity proofs](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/routes/inbox.rs)
  and [key revocation and expiry](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/ap/src/actor.rs). ML-DSA-44
  proof verification alone does not establish HTTP signature support.
  Test those transports separately, along with deletion delivery to a peer
  that fetched an actor without following it.

These comparisons use the [5.0 release notes](https://github.com/mastodon/mastodon/releases/tag/v5.0.0)
and the [5.0.4 changelog](https://github.com/mastodon/mastodon/blob/v5.0.4/CHANGELOG.md).
