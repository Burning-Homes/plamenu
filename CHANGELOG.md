# Changelog

## Unreleased

- Create a year in review from Notifications between December 10 and 31 UTC.
  Revisit earlier reports and share a summary card. Mastodon-compatible
  clients can generate and read the same reports.
- Open the posts sharing a trending link from News. Notification policies
  now apply to accounts moderated individually or through a domain rule.

- Show places attached to posts from Catodon and other servers. On public
  top-level posts, including quotes and polls, you can now share a country
  and optionally a town, preview the location, change it or remove it.
  Plamenu sends no coordinates for these posts.

- Create a private group from the web or with `group add --private`.
  Approved members can exchange text threads and replies across servers.
  The group profile remains visible. Existing public groups keep their
  current visibility, including those that approve new members.

- Catodon now recognizes Plamenu discussion groups as forums. Plamenu
  recognizes public Catodon forums that require approval or membership.
  Removing a local author's thread from a remote forum leaves the original
  post intact. Timed community bans retain their expiry and copies of forum
  bans no longer sever personal follows.
- Show event warnings, attendance totals and hybrid venues from Catodon.
  Respect closed attendance and allow invited guests to RSVP directly.
  Accepting an invitation now uses the same request ID on both servers.

- Show a consistent mirrored pixel pattern for each account when its avatar
  is missing or fails to load.

- Open hashtags from Pixelfed and other servers on Plamenu's tag timeline,
  including links with query parameters or URL-encoded tag names.

- Arrange up to 12 independently scrolling columns on Home, including feeds,
  lists, groups and an optional composer for writing replies in place.
  The gear beside Home also offers automatic feed updates with or without
  columns. Both beta features require JavaScript and are off by default.

- Play embeddable Plamenu videos and announced livestreams directly in the
  Mastodon web feed, even when the video also has a chat room.

- Sign in to the web interface without typing a username or password using a
  compatible hardware security key enrolled for passwordless sign-in in Security settings.

- Optionally organize bookmarks into private folders. Choose multiple folders
  when saving a post, with the same choices available without JavaScript.

- Find and reuse uploads from the composer and inline replies with visual previews,
  search, favorites and recent items. Reused attachments keep their alt text.
- See storage usage by file type in Settings. Staff can inspect usage across
  accounts, set role allowances, and promote uploads to the instance library
  while keeping the uploader credited.

- Advertise the live source resolution so PeerTube shows video and offers the
  correct quality in its player.
- Use stream frames for live previews on Plamenu and PeerTube, and keep the last
  preview when a broadcast goes offline.
- Manage stream health, output quality, announcements, replays, clips and chat
  from the live dashboard.
- Watch streams in theater mode, see the live audience, and clip the last 30
  seconds from the player when the broadcaster enables clips.
- Join the same chat from Plamenu or a compatible federated watch page,
  including PeerTube with XXIV Chat 0.8.50.

- Give audio a consistent JavaScript player with labelled playback icons, a seek
  slider, elapsed time and volume controls; preserve native controls without JavaScript.
- Keep the music player compact when opening its queue. Show queue options above
  scrolling panels, keep them inside the viewport, and dismiss the queue when
  returning to the page. Reconcile stopped playback with the displayed queue state.

- Reorganize Music around discovery, a personal library, live radio and podcasts.
  Move specialist tools into explained Music settings, add browse categories and
  cover grids, and simplify track pages around one persistent player.
- Add a playlist picker so songs can be added without copying links, plus direct
  queue additions and individual playlist playback with current access checks.
  Make shuffle and repeat ordinary player controls; keep destinations and precise seeking in
  Advanced playback. Preserve server-rendered forms and English/Russian labels.

## [0.7.0] — 2026-10-27

- Add a music catalogue with native audio publication, artist and album metadata,
  libraries, playlists, subscriptions, listening history and a persistent player.
  Discovered podcast episodes can be played and cached.
- Expand video and live-broadcast workspaces with channel management, simpler
  authoring, adaptive playback controls and more reliable live replica playback.
- Add personal and instance Webxdc app libraries, version selection, public
  catalogues, moderator publication and guarded imports.
- Improve threaded conversations, event notifications and bulk registration
  moderation. Make translation available regardless of declared post language
  and support more OpenAI-compatible translation configurations.
- Improve keyboard navigation, focus and error recovery, screen-reader labels,
  narrow-screen layouts and localization across account, posting and media flows.
- Reduce repeated database work and test/build setup costs; improve discovery,
  federation and fixture reliability. Refresh dependencies and integrations.
- Replace development diaries with a concise handbook for users, administrators
  and hosters, including installation, backups, upgrades and troubleshooting.

### Upgrading and limitations

This is an experimental release. Back up the database, media, configuration and
matching encryption secret, and rehearse the upgrade on a restored copy. Forward
migrations may prevent binary-only rollback; see the [upgrade guide](docs/operators/upgrading.md).

Validation includes a complete audit followed by focused repair checks, not a
clean full pass on the final release revision. Accepted gaps remain in browser
and federation coverage and human accessibility verification; no WCAG conformance
claim is made. The WebAuthn dependency advisory RUSTSEC-2026-0387 remains a temporary
accepted exception pending a published upstream upgrade. See [known limitations](docs/KNOWN_ISSUES.md).

## [0.6.0] — 2026-09-11

Initial public release.
