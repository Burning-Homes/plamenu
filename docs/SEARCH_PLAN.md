# Search redesign and delivery plan

This is the original design and the [delivery record](#delivery-record)
for the first-party web search built on checkout `973ede6c`. The sketches
and the initial scope table below describe the design goals. Use the
[member guide](members/discovery.md) for the interface as built, the
[coverage notes](#coverage-and-design-decisions) for differences and the
[operator guide](operators/search.md) for rollout or fallback.

| For review | Start here |
| --- | --- |
| Can someone use it without knowing operators? | [Interface](#one-field-progressively-more-control) and [task trials](#usability-and-correctness-checks) |
| Can I jump to the exact setting? | [Settings and access](#settings-are-destinations) |
| What can I find and how is it ordered? | [Scope inventory](#scopes-and-controls-to-deliver) and [ranking](#matching-and-result-order) |
| What should we build next? | [Milestone checklist](#delivery-order) and [delivery record](#delivery-record) |
| How do we know it is fast and accurate? | [Benchmark protocol](SEARCH_BENCHMARKS.md) |

## What a good search feels like

Someone can paste an address and immediately see the object they meant.
Someone who remembers three words from a post can recognize it in a short
excerpt. Someone who knows exactly what they want can construct a repeatable
query without learning a language. All three start in the same field.

| Example | First useful outcome | Next action |
| --- | --- | --- |
| `@alex@social.example` | Exact accessible account, or a clear lookup outcome | Open profile or search their posts |
| `#rust` | Exact tag with a few matching posts | Open timeline or refine Posts |
| `rust` | Strongest matches across types, with meaningful labels | See all within any scope |
| `"night sailing"` | Matching phrase in title, text or media description | Narrow to bookmarks and a date range |
| `notification volume` | Personal setting with its section and explanatory text | Open at the control or its prerequisite |
| `characters per post` | Staff setting for a permitted operator | Open Posting limits at the right field |
| `chess` | Matching app, group or discussion | View the app, then choose whether to start a session |
| A shared article URL | Resolved object when supported | Also find posts sharing this link |
| Empty text, Videos, followed channels, 5–20 minutes | Matching videos with visible lengths | Sort by publication date and save |

### One field, progressively more control

Use the existing search form and server-rendered page. Keep Enter predictable.
Typing may suggest a destination. Enter submits the query unless the user
actively selected a suggestion. A blank, unconstrained search offers scopes,
saved searches, optional recent searches and examples. It does no catalogue scan.

```text
[ Search for anything                            ] [↵]
 All    People    Posts    Groups    Videos    More ▾
 Filters                                  Relevance ▾

 Best matches
   #rust                    Hashtag     Open timeline
   Rust Programming         Group       !rust@…
   Rust language            Account     Following

 Posts                                    See all →
   …matching excerpt…                     2 hours ago
   …matching excerpt…                     Yesterday

 Videos                                   See all →
   Understanding Rust lifetimes           18:42
```

- **All** starts with up to three best matches, then up to three sections
  of at most three additional items each. Cap the combined preview at 12.
  A lone strong match can stand alone. Never pad the page. Link to other
  matching scopes compactly. Keep all enabled scopes reachable through More
  even if a preview was skipped. Avoid exact totals that require a full count.
- **A selected scope** keeps the text, offers its subtypes and relevant sorts,
  and has a real next page. Start with 20 items. Use compact results by default
  and let Posts switch to full cards. Show the matched field and a short escaped
  excerpt, respecting warnings and hidden media. Use lightweight thumbnails,
  metadata and links. No embedded players in previews.
- **Filters** starts with the two or three most useful controls for that scope.
  Put the rest under named disclosures. Apply once. Show removable active
  constraints and Clear all outside the panel. The sort is always visible.
  Keep the current scope visible when the navigation collapses.
- **Narrow screens** get a single-column filter view with Apply and Cancel.
  Use available column width, including the 368 px Home column. Support 320 px,
  zoom, long Russian labels, keyboard-only operation, back/forward and restored
  focus. No horizontal page scroll. Without JavaScript, use normal forms,
  disclosure elements, links and a pager. Follow the
  [accessibility](ACCESSIBILITY.md) and [localization](LOCALIZATION.md) guides.
- **Feedback** distinguishes no eligible matches, invalid filters, partial
  results, failed resolution and a temporarily unavailable source. Offer a
  precise next step such as removing a date filter or searching a different
  scope. Never silently relax constraints or confirm a hidden object's existence.

```text
[ field recordings                               ] [↵]
 All    People    Posts    Audio    More ▾
 [Tracks ×] [5–20 min ×] [Saved ×]          Clear all
 Filters (3)                                Shortest ▾
   Artist       [                           ]
   Duration     [ 5 min ] to [ 20 min ]
   Library      [ Saved                     ▾ ]
   ▸ Release, genre and format
   [Cancel]                           [Apply filters]
```

### Settings are destinations

Keep **Settings** under More and in ordinary All results. The scope opens
with **My settings** and, only when permitted, **Administration**. Search by
visible name, description, section and a small translated synonym list.
Surface a strong match in Best matches. Reserve at most one of those three
slots for settings. For a weaker meaningful match, offer a short Settings link
with the best label and See all. Do not let incidental help text take over a
content search. Explicit Settings searches show all eligible matches.

```text
⚙ Notification sound volume
  My settings › Preferences › Notifications
  Zero silences the cue while keeping live unread indicators enabled.

⚙ Characters per post
  Administration › Server settings › Posting limits
```

1. Inventory controls across profile, preferences, languages, privacy, account
   and security, notifications, Home layout, video, music, apps and staff pages.
   Include options outside the central settings form. Record unavailable,
   device-only and JavaScript-dependent destinations explicitly. Track coverage
   by page, field and reason for any exclusion.
2. Give each destination a stable key, GET route, enclosing sections, field
   anchor, Fluent label/help/breadcrumb keys, aliases, prerequisites and access
   predicate. Reuse those identifiers in the actual form helpers. Build a small
   in-memory index of static translated text per locale. No page crawling,
   live form values, tokens, user-entered text, staff records or action URLs.
3. Filter **before** matching, counting, ranking and suggesting. Reuse feature
   availability, account and exact route permission checks. In
   `web/admin/mod.rs`, a privileged role opens the dashboard. In
   `web/admin/settings.rs`, the page also requires `MANAGE_SETTINGS`. Other
   sections use their own checks. Recheck on navigation and on saved-query
   replay. Never send a privileged index to the browser. Guests get neither
   settings scope nor hints.
4. Use stable field anchors, for example the proposed
   `/admin/settings?open=posting#setting-max-characters`. Reuse the existing
   `IndexQuery.open` and `SectionCtx` rendering. Add equivalent server-side
   opening for nested disclosures on other pages. Accept only registered
   targets. The anchor belongs to the labelled control wrapper. Use
   `:target`, scroll margin, a quiet outline and a brief “Found setting”
   cue. Keep the label visible under sticky headers. With JavaScript, move
   focus once to the appropriate target after layout. Support reduced motion,
   forced colors and the no-script path. Back returns to the search.
5. A hidden dependent control must never be enabled by navigation. For
   notification volume, follow the `data-show-when` chain through notification
   sound and live notifications. Show the first unmet prerequisite and explain
   how to reach the requested option. Preserve the requested destination when
   it becomes available. Never submit, toggle, or focus a destructive action.
6. Add an inventory test for missing translation keys, missing or duplicate
   anchors and unclassified new controls. Exercise every registered destination
   with an eligible fixture. Test an ordinary member, limited moderator,
   settings manager, role revocation between search and click, disabled feature,
   and both locales. Verify that landing changes no setting.

## Search semantics

### One query behind controls and typing

Define a versioned, typed query with text/phrases, scope and subtype, filters,
sort, personalization and source selection. Keep page cursor and presentation
separate. Bind viewer, locale, time zone, permissions and execution deadline
at execution. Store stable object IDs for selected feeds, collections, accounts
and groups. Display friendly names and disambiguate collisions in a picker.

- Parse once. Both controls and operators edit the same representation.
  Render recognized filters as editable chips and keep a complete text view
  available for copying and editing. Round-trip through an ordinary form with
  no JavaScript. Do not add a second copy of an operator on resubmission.
- Preserve current post operators, quoting, exclusions and local-domain
  aliases. Treat `from:me` as a post query in All. Distinguish `has:video`
  (posts carrying video) from `type:video` (videos). Scope changes retain
  compatible constraints. If one would be lost, name it and offer to remove
  it or cancel the switch. An explicit incompatible query gets a helpful error.
- Combine independent filters with AND, alternatives within a picker with OR,
  and provide Any, All and Exclude for tags. Support phrases, OR and negation
  first. Add bounded grouping after testing operator precedence. Preserve
  literal punctuation, full URLs and quoted colons. Offer a literal search
  for unrecognized operator-like input.
- Date pickers include both selected calendar days in the viewer's zone.
  Convert to a half-open interval ending at the next local midnight. Preserve
  existing strict `before:` and `after:` behavior. Test DST and relative dates.
  Duration ranges include their endpoints. An unknown duration fails a bound.
  Provide Unknown separately where useful. No fabricated zeros.
- Accept filter-only searches. Bound input size, nesting, lists, ranges and
  sort choices before SQL. Bind values and allowlist fields. Resolve references
  only in the viewer's eligible set. An inaccessible saved reference must never
  expand a query to everyone.
- Ordinary navigation can use GET. Keep capability URLs, app invitations,
  private share tokens and private notes out of query strings, logs, history,
  saved searches and outbound referrers. Provide a redacted, non-persistent
  submission path for sensitive input including without JavaScript. Submit
  free-form input by POST, classify it server-side and redirect only safe
  searches to a shareable GET. Keep existing GET links working. Review form
  and access logging, and update the Home column submit handler that currently
  constructs a URL from every field before supporting these links.

| Operator family | Examples to support |
| --- | --- |
| Scope and source | `type:person`, `type:account-collection`, `type:album`, `in:library`, `in:following`, `in:bookmarks`, `server:example.org` |
| Relationships and containers | `from:me`, `group:!rust@example.org`, `feed:"Close friends"`, `collection:"Developers"`, `owner:@alex@example.org`, `contains:@alex@example.org` |
| Content | `title:"Night sailing"`, `bio:photography`, `tag:rust`, `domain:codefloe.com`, `language:en`, `has:media`, `-is:reply`, `replies:>=5`, `likes:>=50` |
| Dates and media | `during:2026-06-10`, `after:2025-01-01`, `before:2026-01-01`, `duration:5m..20m`, `captions:en`, `channel:@science@example.org` |
| Catalogue and order | `artist:"Brian Eno"`, `album:"Music for Airports"`, `genre:ambient`, `year:1980..1989`, `members:100..5000`, `sort:newest`, `type:setting` |

### Scopes and controls to deliver

Start each scope with the primary controls below. Add the advanced controls
in its follow-up pass. For each field record source, availability, eligibility,
cost, sort and missing-value semantics before exposing it. Where remote
metadata is incomplete, explain coverage. Where no trustworthy data exists,
record the gap and required work. Never present a filter that does nothing.

| Scope | Primary search and filters | Advanced controls and order |
| --- | --- | --- |
| People | Handle, username, display name, eligible bio and public fields. Following, followers, mutuals, neither, server, custom feed and account collection | Person, organization, bot, service, profile attributes, follow policy, featured tags, joined, active and moved. Sort by relevance, activity, join/follow date, name or known followers. Private notes only in an explicit personal search |
| Posts | Title, body, warning, alt text and poll options. Public index, library, own, following, mentions, favourites, bookmarks/folder, boosts, voted polls. Author, server, group, language and dates | Feed, collection, participation, threads, replies, quotes, articles, events, media, missing alt text, edits, visibility, sensitivity, word/length and engagement bounds. Search fields, mentions, tags, shared URL, linked domain, eligible previews and transcripts. Sort by relevance, published, received, active discussion, engagement or date saved |
| Groups | Handle, name, description and topics. Joined, managed, server, language | Membership policy, activity, size and sensitivity. Sort by relevance, activity, members, creation or name. Link to Posts in group |
| Hashtags | Exact and prefix matches, followed, related topics | Recent use and name. Jump to tag timeline or Posts with tag constraints |
| Videos | Videos, channels, live, upcoming, replay, clips, playlists. Title, description, channel, followed channels, duration, date, language | Publisher, captions, transcript, resolution, category, licence, playlist, accessibility and optional watch state. Sort by published, duration, views, discussion, recently watched or scheduled start |
| Audio | Tracks, artists, albums, playlists, podcasts, episodes, radio, audio posts. Title, credits, artist, album, genre, duration and release year | Notes, tags, show, description, eligible transcript, format, quality, explicit, downloadable, uploads, saved, liked, subscribed, playlist and optional play state. Sort by release, added, artist, album, track order, duration or personal plays |
| Collections | Account, post, music library/playlist and video playlist. Title, description, type, owner, mine and server | Tags, dates, item count, visibility and Contains. Sort by relevance, title, creation, updated or size. Distinguish searching within a collection from finding collections containing an item |
| Apps | Webxdc name, summary, category, personal and instance libraries, permitted catalogue entries | Publisher/source, version and package size. Separate My sessions by name, app, owned, joined, invited and recent activity. No session state indexing |
| Events | Title, organizer, group, place, online, event start/end, upcoming, ongoing, past and cancelled | Attendance, invitations, registration, language, capacity. Soonest upcoming by default for browsing. Offer announced, updated or distance with explicit location and usable coordinates |
| Servers | Domain, name, software and capabilities | Languages, registration, reachable services, size, connections and followed accounts. Link to locally known objects from this origin |
| Settings | My settings and authorized administration. Labels, help, sections and aliases | Filter by area. Sort by match or section. Navigate directly to the control |

### Matching and result order

1. Apply access, consent, moderation, user filters and explicit constraints
   before display. Anonymous search retains its current public-search gate and
   restricted scope. Do not make private messages, drafts, unlisted link-only
   objects, hidden collection members or imported history generally searchable.
   A personal relationship never grants read access. Check each item separately
   from its container. Preserve distinctions between a post favourite and a
   music like, channel and owner, group and person.
2. For a submitted full URL or handle, use exact resolution first. Preserve
   bare handle ambiguity, person preference for `@` and group lookup for `!`.
   A standalone tag, partial handle or known domain strongly favors that
   type. Plain words stay broad. A hashtag within a phrase is not a command
   to discard other terms.
3. Assign comparable match tiers across scopes. Start with exact identifiers,
   exact primary names/titles, primary phrase, all primary terms, prefixes,
   then secondary fields. Body is primary for an ordinary note. A strong
   description match belongs in Settings even if the label differs.
   Try typo tolerance only as a measured fallback, never for identifiers.
4. Within each tier use the scope's text score, optional relationship or saved
   boost, and modest freshness. Favor upcoming start for events. Cap popularity
   as a tie-breaker. Do not compare raw scores from unrelated indexes or
   treat a missing remote count as zero. Provide a personalization switch.
   Listening and viewing history require explicit, enabled personal filters.
5. Merge catalogue hints into their actual types with provenance. Deduplicate
   by verified canonical identity and known publication links before allocating
   slots. Prefer the richer eligible representation. A video can appear in
   Videos and Posts but only once in All. Distinct actors with the same handle
   stay distinct. Never merge on title, handle text or artwork alone.
6. Fill Best matches by intent and tier. Order sections by strongest remaining
   hit, then quality of the next two, then stable scope order. Avoid repeating
   one author or thread in previews when comparable alternatives exist. Keep
   weaker types accessible through More. No diversity reshuffling in explicit
   chronological sorts. Use dedicated scopes for exhaustive paging and
   type-specific orders.
7. Use stable tie-breakers and cursors that include the sort tuple and query
   version. Bind the cursor to the query and viewer. Freeze time-dependent
   scoring for a paging session and recheck access on each page. Test ties,
   withdrawals and new arrivals. If a relevance window is bounded, disclose
   its coverage and offer a deterministic date-based path through older hits.

### Resolving and searching further

Keep three concepts separate in both code and labels. **Origin** filters
locally known objects by their home server. **Source** distinguishes locally
stored objects from cached Discover entries. **Search wider** sends a reviewed
query to selected remote services and labels their responses.

Use the existing resolver, music lookup, podcast and app handling where safe.
Recognize posts, articles, profiles, groups, events, both collection kinds,
video channels, broadcasts, playlists, tracks, albums, artists, servers,
feeds and invitations. Offer a preview or appropriate handoff. Show
**Find posts sharing this link** even when an ordinary article cannot resolve.
Never join, install, follow, subscribe, play or import into a personal library
on search. Preserve existing network and instance policy checks.

Ordinary keyword search, suggestions, paging and automatic refresh stay local.
A deliberate address lookup may contact its origin. Wider search starts from
the existing People/Groups source picker. Show recipients and the exact public
text before sending. Exclude private qualifiers, settings, tokens and saved
references. Support other types only where a source advertises the capability.
Handle timeouts and partial replies without obstructing local results.

## Delivery order

Each numbered milestone can span several changes. Keep the web redesign
behind a reversible switch until the first slice passes its checks. Add each
scope with its own tests, localization, benchmark and disable path. Use
[the measurement plan](SEARCH_BENCHMARKS.md) throughout. Keep the existing
Mastodon and Lemmy endpoints, response shapes, auth, limits, ordering and
autocomplete behavior covered by separate regression tests.

### S0 — Capture behavior and costs

- [x] Trace `web/pages.rs::search`, `web/view.rs::search_form`,
  `routes/search.rs`, `discovery/search.rs` and the DB search modules.
  Record which scopes can search each field, eligible viewers, indexes,
  fallback paths and dependency on network or missing metadata.
- [x] Add the current web route to the benchmark harness unchanged. Freeze
  representative input/output fixtures and the judged queries. Measure the
  original UI, SQL, CPU, memory, payloads and write costs.
- [ ] Run a paced comparison with matched Home and posting traffic.
- [x] Exercise the empty, mixed, filtered, settings, failed and narrow states
  with browser journeys.
- [ ] Run the [task trials](#usability-and-correctness-checks) with people
  and record what they struggle to find.

**Exit** — A fresh, reproducible baseline, a table of coverage gaps and a
test corpus with expected results. Separate measured limitations from guesses.

### S1 — Build one working search from end to end

- [x] Extract a first-party search module under `crates/server/src`.
  Give each source a small interface for supported filters, a bounded fetch
  of eligible IDs and match evidence, and batched hydration of visible cards.
  Keep the web handler responsible for forms and rendering. Keep the shared
  search policy independent of HTTP, user interface strings and saved state.
- [x] Implement the typed query, normalization and form round trips for All,
  People, Posts and Settings. Reuse current DB and visibility helpers.
  Prototype compact rendering, Best matches, scope switching and paging.
  Leave other existing results reachable throughout the transition.
- [x] Deliver the first settings registry entries for GIF autoplay, notification
  volume and characters per post. Exercise actual pages, permissions, nested
  dependencies, anchors, keyboard and no-script use. Measure the cost of a
  settings hit and miss with the completed registry.

**Exit** — A reviewer can find a person, a post and either permitted setting
in one column, return with state intact, and perform the same tasks without
JavaScript. Compare against S0. Correct the layout or cost before expansion.

### S2 — Finish core retrieval and navigation

- [x] Deliver All, People, Posts, Groups, Hashtags and complete settings
  inventory. Merge the existing Discover results by type. Add the ranking,
  deduplication and cursor rules above. Check exact remote handles and URL
  lookup independently from ordinary search.
- [x] Implement the common filters and the People, Posts and Groups controls.
  Add the syntax editor, values and operator suggestions, useful validation,
  named pickers, date and language handling, and compact/full Posts.
- [x] Add debounced local suggestions and a keyboard shortcut after measuring
  their cost. Support shortcut opt-out and avoid text inputs and composers.
  Protect in-progress edits in `web/assets/app.js` and the Home update path.
- [x] Add contextual links from profiles, groups, feeds, tags, bookmarks and
  servers. Verify server origin against the author, group membership against
  actual thread attribution, and linked domains against shared URLs.

**Exit** — Run the complete core search matrix, including a broad term with
an old exact title and heavy filtering. Verify that Settings never appears
in a client API response. Pass ranking, load, visibility and interaction gates.

### S3 — Extend one catalogue at a time

| Work item | Integration points under `crates/server/src` | Required proof before enabling in All |
| --- | --- | --- |
| S3a Collections | `collections.rs`, `post_collections/`, `music_collections.rs`, `video_playlists.rs` | Find by title, search inside and reverse lookup. Withdraw a member, revoke access and repeat |
| S3b Videos and live | `web/video_explore.rs`, `video_channels.rs`, `web/live.rs`, `web/video_history.rs` | Distinguish owner/channel, duration bounds and unknown values. No link-only streams or duplicate social cards |
| S3c Audio | `audio.rs`, `web/music*.rs`, `music_remote/`, `music_podcasts/` | Artist, album, track and episode navigation. Private audio stays protected even inside an accessible playlist |
| S3d Apps | `web/webxdc.rs`, `webxdc.rs`, DB Webxdc library | Distinguish app package from session. No install, join, package download or exposed private session |
| S3e Events and servers | `events.rs`, `web/discovery/`, `discovery/` | Upcoming order across time zones, cancelled events, server origin versus source, no implicit remote requests |

- [x] For each row, deliver primary controls, then advanced fields, filters,
  sorts, contextual links and URL handling. Track any unavailable metadata
  explicitly. Add an ambiguous query that also matches earlier scopes.
- [x] Measure the combined All workload in several iterations and each
  resource family with a focused request. Keep a costly scope available
  explicitly while fixing preview cost. The intermediate runs do not
  isolate each individual catalogue's incremental cost.
- [x] Complete the URL handoffs and link-sharing search. Extend Search wider
  only through supported sources. Verify local results when a peer fails.

**Exit** — Every supported row is reachable directly and discoverable in All.
Publish the actual coverage matrix with measured cost and unresolved gaps.

### S4 — Save searches and reuse them safely

- [x] Store named private queries with version, canonical filters, scope,
  relative dates and order. Support edit, duplicate, rename, delete, export of
  safe query text and rejection of unknown versions.
  This is the first stored format. Add an explicit reader before changing it.
  Keep history separately optional, bounded, individually removable and clearable.
- [x] Add to Home column. Default live searches to a stable chronological
  order. Coalesce identical work per viewer, stagger polls, pause hidden
  columns, respect edits and show a new-results indicator. Never replay remote
  lookups.
- [ ] Measure the eleven-column case under load.
- [x] Document an example of one query used for a page and a column. Define
  allowed operations for later consumers. A future feed needs an incremental
  cursor, a collection needs explicit snapshot versus dynamic membership,
  and notifications need deduplication, limits and delivery-time rechecks.
  Keep those three future products out of this rollout. No background
  evaluator, links that grant access, recursive collections or unsolicited
  notifications.

**Exit** — Replaying a saved query after losing permission cannot expose or
broaden results. Search columns remain usable alongside posting and Home.

### S5 — Qualify and roll out

- [x] Check compatibility with `crates/server/tests/search.rs`,
  `search_api.rs`, discovery and resource suites, `e2e/tests/test_search.py`
  and the expanded `accessibility/tests/search-journey.spec.mjs`. Cover both
  locales, JS on/off, full page and Home. Validate Fluent keys and docs.
- [x] Rehearse index and schema rollout on representative data. Record build
  time, locks, disk headroom, write amplification and rollback compatibility.
  Keep a reversible route switch and per-source controls. Disable suggestions,
  expensive previews or refresh independently if the server degrades.
- [x] Rehearse a two-account cohort, expansion, reduced previews and
  fallback on a disposable clone. Verify the saved search after re-enabling.
- [ ] Expand on an operator-selected deployment. Watch aggregate
  latency, pool wait, timeouts, partial responses and impact on existing
  traffic. Disable affected paths on a privacy failure, ranking regression or
  sustained budget breach. Recheck baseline after rollback.
- [x] Update [Search and Discover](members/discovery.md), relevant member
  pages, operator controls and compatibility notes. Attach the measurement
  report, reviewed examples, exclusions and known limits before default-on.

**Exit** — A fresh qualification passes on the intended hardware profiles,
the fallback is exercised, and no new scope silently changes access policy.

## Usability and correctness checks

Run these tasks without coaching or showing syntax first. Test with people
familiar and unfamiliar with Plamenu. Record completion, first wrong turn,
time to useful result, keyboard path and narrow-screen issues. Automated
browser tests check behavior separately. Until human sessions happen, mark
usability unverified. A proposed first trial is five participants, with four
of five completing each core task unaided. Treat repeated confusion as a
design problem even if the task eventually succeeds.

1. Open an exact actor, then distinguish a person and community sharing a name.
2. Find a bookmarked post from last year using a remembered phrase, then
   remove the date filter and go back without losing the original search.
3. Find a person in an account collection and search a group for posts by them.
4. Find short captioned videos from followed channels without entering text.
5. Find notification volume when live notifications are disabled. Find the
   right setting from wording that appears only in its description.
6. As a permitted operator distinguish the ordinary post limit from the
   long-form limit. Repeat with a moderator who lacks this permission.
7. Find a playlist containing a song, save a search and add it to Home.
8. Resolve a remote link, then explain which server received which information.
   Search a locally known origin without contacting it.

## Delivery record

| Stage | Implemented | Evidence and boundaries |
| --- | --- | --- |
| S0 | Baseline at `973ede6c` with four HTML probes | [Behavior before the change](#what-the-old-field-searched), [harness patch](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/investigations/search-s0.patch), [measurements](SEARCH_BENCHMARKS.md) |
| S1 | Shared typed query, filters, compact cards, localized settings directory, responsive forms | [Web handlers](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/search/mod.rs), [browser journeys](https://codefloe.com/plamenu/plamenu/src/branch/main/accessibility/tests/search-journey.spec.mjs) |
| S2 | Actor, post, community, hashtag, cached Discover and settings retrieval. Cursor navigation, completion and context links | [Retrieval](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/search/run.rs), [web integration tests](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/tests/web/universal_search.rs), [cached-source tests](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/tests/discovery_posts.rs), [relevance judgments](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/tests/web/fixtures/search_judgments.json) |
| S3a–e | Typed catalogue previews and dedicated scopes, URL handoffs and reviewed wider search | [Coverage notes](#coverage-and-design-decisions), [catalogue predicates](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/search/catalogue/mod.rs), [remote journeys](https://codefloe.com/plamenu/plamenu/src/branch/main/e2e/tests/test_search.py) |
| S4 | Private saved queries, optional device history, Home columns and live update controls | [Storage and replay](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/search/saved.rs), [interaction diagnostics](https://codefloe.com/plamenu/plamenu/src/branch/main/bench/search_interactions.mjs) |
| S5 | Local validation, migration rehearsal, independent fallbacks, member and operator guides | [Measurements and exclusions](SEARCH_BENCHMARKS.md), [controls](operators/search.md). Sustained load testing, production rollout and human trials remain open. |

### What the old field searched

At `973ede6c`, a GET to `/search` read a single `q`. An empty field did
no retrieval. Public search had to be enabled for a guest. Ordinary keyword
search for a member rendered separate sections in this order, omitting empty
ones. There was no combined order of relevance or next page.

| Old section | Matching and order |
| --- | --- |
| Collection | A recognized collection **URL** could produce a card before the lists. There was no collection name index in this field. |
| People | Exact handles and explicit `!` group lookup used the account resolver. Other terms used the account full-text index over display name, username and domain. Relationship strength preceded text rank and stable name ordering. A person and group could share a handle. |
| Discover | Cached eligible profiles, communities, posts and videos matched titles, summaries, usernames, topics or a canonical identifier. The matching canonical URI came first, then descending local entry ID. The policy check started with up to 200 candidates. |
| Hashtags | Literal beginning of the tag, shortest first, then lowercase name. |
| Posts | Date, author, text and supported post operators selected from eligible indexed public posts and the viewer's library. The previous path capped candidates at 2,000 before final document and visibility checks. The results used descending local post ID. |

The list sections could each contribute 20 results. Guests had accounts and
hashtags only. A submitted URL took a separate resolution path. Music,
applications, preferences, saved searches and most collection and media
controls required a different page. The Mastodon-compatible endpoints have
their own result shapes, authentication, limits and matching rules. They
remain separate from first-party scopes, settings and saved searches.

### Coverage and design decisions

The [query vocabulary](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/search/query.rs) is the
allowlist for UI controls, serialization, operator validation and sort choices.
The [ranking and page code](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/search/mod.rs) applies the
same stable ordering to the candidates from each source. Scope choice is
always available, including when a preview is skipped or times out.

| Area | Behavior and limits |
| --- | --- |
| All | Up to three strong results, one per category, then three groups of at most three. Best matches avoid a repeated post author. Within a preview, another author gets a chance before repeats. Explicit sort orders are left intact. Canonical identifiers and known track publication links prevent duplicate cards. There is no fuzzy rewrite of a name or address. |
| People and groups | Handles, names, public profile text and fields, relationships, server, feeds, collections, profile attributes and time filters. A bio or public-field search needs a discoverable profile. Each indexed bio or field is capped at 64,000 characters. All samples up to 120 matches per secondary arm for a plain overview. Open People for the full read. Private notes require an explicit signed-in POST. Group language and tags use public attributed posts, and group size uses locally known followers. |
| Posts | A combined document covers title, content warning, body, alt text and poll choices. Preview title, link, caption and transcript searches have explicit field selectors. Consent, library relationship and visibility are separate checks. Relevance considers up to 2,000 candidates, with a separate exact-title path for older titles. A date or received order avoids that ranking window. Counts describe the local instance's knowledge. |
| Tags and cached sources | Related tags sample up to 200 recent eligible public posts. Cached hints are restricted to compatible scopes and filters. Seek and ordering precede a bounded batch of 200 hints for rechecking current policy. A hint stays in its category with an explicit open action. Wider text search requires a separate review and a supported People or Groups source. |
| Collections | Account and post collections, music libraries and playlists, video playlists. `contains:` finds a container, `collection:` searches inside. Contents, counts and access differ by family. A playlist never conveys permission to play a private track. |
| Videos | Channels, published media, broadcasts, upcoming, replay, clips and playlists. Channel and publisher are distinct. Known duration, captions, resolution, metadata and optional viewing history are filterable. A date range uses publication time. Scheduled order uses the known start. Link-only broadcasts are omitted. |
| Audio | Tracks, artists, albums, libraries, playlists, podcasts, episodes, radio and social audio. Credits, release, genre and media filters apply when the provider can establish them. Known encoding uses explicit formats. Download requires a local original. Listening history requires enabled personal history. |
| Apps | Personal and instance libraries, permitted catalogue metadata and accessible sessions. Session membership and activity are separate from package data. No inspection of app state, package execution, automatic installation or joining. |
| Events | Start-date range, ongoing or past based on available times, cancellations, place, online status, group, organizer, attendance, registration and capacity. Browsing favors upcoming starts. No proximity order without reliable coordinates. |
| Servers | Known domains, follows, connections, known account counts and verified directory capabilities. No guesses about software, registration, language, reachability, remote population or server names. |
| Settings | [Destination inventory](https://codefloe.com/plamenu/plamenu/src/branch/main/crates/server/src/web/search/destinations.rs) plus generated push and delivery options. Visible labels, help, section names and aliases in English and Russian. Permission and feature gates run before scoring. Page-only management tools have a page link. Values, individual records, credentials and submission actions are excluded. |

A page cursor carries the ordered position and an ID ceiling used as the
reference time. It detects a different query or viewer. It never grants
access or holds a transaction open across requests. A changed sort key can
move an existing item. Every page rechecks access. Saved searches have no
cursor and resolve their references again. The page and a Home column can
both run `type:post in:bookmarks within:week`. A live column starts in received
order when relevance was selected. It re-evaluates the rolling interval on
the next check. A URL lookup or personal note cannot be saved or refreshed.

A future feed could evaluate a stored query against an incremental cursor.
A collection would have to choose between a snapshot and live membership.
A notification would need delivery-time eligibility checks, deduplication
and limits. None of those consumers runs in this change.
