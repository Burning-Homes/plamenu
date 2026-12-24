# Search and Discover

Open **Search** and enter anything you remember. A name, a few words, a
hashtag or a pasted link all work. Press **Enter** to run the search.
If you know what you want, choose a category first. You can leave the words
empty and use just the filters.

## Find something quickly

| What you remember | How to find it |
| --- | --- |
| An account or community | Try a name, `@alex@social.example` or `!rust@social.example`. For a shared handle, try the address without the first symbol to see both possibilities. |
| A post you bookmarked last year | Choose **Posts → Filters → Search in → Bookmarks**. Set **From date** and **Through date** under **Dates and activity**. Add a phrase such as `"night sailing"`. |
| Someone you follow | Open **People → Filters → Relationship** and choose **Following**. Narrow it to a server, feed or account collection. |
| A captioned film under 20 minutes | In **Videos**, set **Search in** to **Following** and the duration maximum to **20** minutes. Under **Media and accessibility**, enter `any` or a language code such as `en` for captions. |
| A track or a podcast episode | Open **Audio**. Choose a type, then an artist, album, genre, release year or duration. For an episode, the album field searches the show title. |
| A collection containing a person or song | Choose **Collections** and use **Contains** with an account handle, exact title or item link. To search *inside* a collection, open it and use its search link. |
| An app or a game in progress | Choose **Apps**. Select **My sessions** to search your own session names and descriptions. Opening a result leaves the decision to join or install with you. |
| An event near a date | Open **Events**. Dates apply to the start of the event. Choose a place, organizer, group or participation state. |
| A preference | Try `notification volume` or a few words from the explanation. Open the setting directly from the result. |

**All** shows a short overview, with up to three best matches and up to
three groups of three more results. A single strong hit may be enough.
Use **See all** or the category tabs to go deeper. On narrow screens,
**More** holds the other categories. You can choose a category even if
it has no preview.

Exact addresses, tags and titles generally lead. A match in a name, heading
or ordinary post text usually comes ahead of a match in a description.
Your own items, bookmarks and people you follow can move up. Turn off
**Prioritize people and items I know** in **Filters** to turn off that boost.
A result found through several paths can appear once in **All**.

In a category, choose the order above the results. **Next page** continues
that order. **Recently received** uses the order posts reached your server,
which can differ from their publication dates. For very common words,
relevance considers a limited set of candidates. If you see the limit notice,
narrow the search or switch to a date order. A partial result notice means
you can retry or choose a single category.

### Search a profile’s connections

Open **Following** or **Followers** on your own profile or someone else’s.
Enter a display name, handle or server name and press **Enter**. This checks
the whole visible list known to your server, keeping the most recent follows
first. The words stay in place when you switch lists. Choose **Clear search**
to see the full list again. Hidden lists stay private.

## Refine a search

Open **Filters**. The first few controls depend on the category. Expand a
section for more options and press **Apply filters** once. Select a constraint
above the results to remove it, or use **Clear filters** to keep just the
words. When you change categories, Plamenu lists any incompatible filters
and asks before dropping them.

- Both calendar dates are included in your time zone. A minimum and maximum
  include their endpoints. An item without a known duration will not meet a
  duration bound. Use **Duration available → Unknown** to look for those items.
- In **Posts**, **Public** covers eligible indexed public posts. **Library**
  covers your own posts and posts you have a connection to, such as a bookmark,
  favourite, mention, boost or poll vote. You still need permission to read each
  post. Try **Full posts** to use the usual post controls.
- **Author** identifies the person who wrote a post. **Server** is the
  author's origin. **Group** follows the discussion's community attribution.
  **Linked domain** looks at shared links. A **Source** is where Plamenu
  obtained a search result. A server may know about posts from many origins.
- **Hashtags** matches tag beginnings. **Used alongside** looks at tags on
  up to 200 recent eligible public posts with the specified tag.
- **Servers** lists locally known origins and eligible directories. Sizes
  reflect the accounts known here. Remote language, duration, view counts,
  captions and other details can be missing.
- Your video and music histories are used for explicit history filters and
  ordering when enabled. A music like and a post favourite are separate.
- Choose **Transcripts and captions** to search the text of available
  transcripts. Long files are searched in overlapping passages, so keep
  related words close together. Ordinary post searches use the post text,
  heading, warning, media descriptions and poll options.
- In **Audio**, **Known encoding** uses formats that identify a lossy or
  lossless encoding. A container name alone may be ambiguous. The download
  filter looks for local tracks with an original file available to you.

### Settings

Choose **More → Settings** for a directory of preferences. You can search
labels, descriptions and section names. Members who can manage part of the
server can switch between **My settings** and **Administration**.

Follow a result to open the relevant section. If an option depends on
another switch, Plamenu points to that switch first. For example, notification
volume may require live notification updates and then sound. The jump changes
no values. You decide what to enable and whether to save. Browser push and
Home column options depend on the current device.

### Keyboard and text shortcuts

With JavaScript enabled, press **/** outside an editor to go to Search.
Use the arrow keys to choose a suggestion. **Enter** accepts a selected
suggestion. **Escape** closes the list and keeps your words. Search, filters,
ordering, paging and named searches also work as ordinary forms.

**Search tips** and **Edit as text** list the operators for the selected
category. These examples can be pasted into an empty Search field.

| Example | Meaning |
| --- | --- |
| `type:person in:following server:example.org` | People you follow from this server |
| `type:post feed:"Close friends" -is:reply` | Original discussions in a named custom feed |
| `from:me has:image within:week` | Your posts with images over the last seven days |
| `type:post (rust OR wasm) release -nightly` | A release mentioning either project, excluding nightly builds |
| `type:post group:!rust@example.org tag:rust,help` | Both hashtags in this group |
| `type:post anytag:rust,wasm -tag:jobs` | Either hashtag, excluding the jobs tag |
| `type:post after:2025-12-31 before:2027-01-01 replies:>=5` | At least five replies, published during 2026 |
| `type:video duration:5m..20m captions:en sort:shortest` | Videos between five and twenty minutes with English captions |
| `type:track genre:ambient year:1980..1989` | Ambient tracks released in the 1980s |
| `type:setting notification volume` | A matching setting |

Quotes keep a phrase together. Group alternative **words** with parentheses.
Filters outside the parentheses apply to every alternative. Separate multiple
authors, servers or languages with commas for alternatives. `before:` and
`after:` exclude the named day. Use `during:` for that day alone. Durations in
typed operators use seconds by default, or `s`, `m` and `h` for explicit units.
`has:video` finds posts with video attached. `type:video` opens Videos.

## Save a search or add it to Home

Choose **Save search**, give it a name and press **Save**. Open Search with
an empty field to see your private searches. Use **Rename or edit**, **Save
changes** or **Save a copy** to refine one. **More** on a saved item shows
its query text and **Delete saved search**. You can keep up to 100 searches.

For example, save `type:post in:bookmarks within:week` as *This week's
reading*. **Add to Home** creates a column in this browser. When live updates
are enabled in Home, a saved Posts search in relevance order starts with the
most recently received posts. Plamenu checks the rolling date and your
current access again. A saved search contains the query, never a copy of
the results. You can try a different query in that column. Choose **↩**
(**Return to saved search**) to restore the original. Removing the column
leaves the saved search in place.

**Recent searches** is an optional, separate list on this device. Enable it
in **Search tips**. It keeps up to ten short, plain text searches. You can
remove one, clear the list or switch it off. Suggestions and the keyboard
shortcut have separate switches.

## Privacy and remote lookup

Ordinary text searches, suggestions and column updates use data on your
server. The catalogue cannot cover the entire fediverse. Access, indexing
preferences, blocks, removals and unavailable sources can all affect results.
Signed-out visitors have a smaller set of categories when public search is
enabled. Some servers offer a simpler search during rollout.

Submitting a full address or URL can contact another server. A pasted
article URL also offers **Find posts sharing this link**. Specialized links
can take you to [Music](music.md), a podcast preview or [Apps](apps.md).
For broader discovery, choose **Search other servers**, review the words
and choose the recipients before sending. Each selected server can see the
query and the request from your server.

Ordinary search URLs can contain the words and filters you used. Check them
before sharing a link. Use **People → Filters → My private note contains** for
personal notes. Plamenu keeps this field and recognized invitation or access
links out of shareable search URLs, recent searches and named searches. Treat
private links as secrets even when pasting them in other applications.

## Discover

**Discover** offers People, Posts, Communities, Videos, Servers and Topics from
sources configured by your administrators. Choose a source, search term,
language or sort order to narrow the catalogue. **Open profile**, **Open post**
and **Open video** resolve the selected item for use in Plamenu. **View original**
visits its source website. Opening a result does not follow its author.

**New to you** uses your discovery viewing history. Use **Include seen items**
or **Reset viewing history** to revisit suggestions. This history is separate
from recent searches, video watch history and music listening history. **Hide**
dismisses a suggestion. Use account blocking for a broader safety decision.
**Next page** remains available without automatic loading.

**Explore connections** follows authors, topics and public curated collections
already represented in the catalogue. Save up to 20 topics for later. Saved
topics are private and do not change your account follows.

Paused updates, exhausted request allowance and empty catalogues are different
states. The page explains the current state. Operators can adjust acquisition
in [Discovery administration](../operators/discovery.md).

For a specific music site's catalogue or podcast website, use the search/link
box in [Music](music.md). For videos already resolved on your instance, use the
[video library](video.md).
