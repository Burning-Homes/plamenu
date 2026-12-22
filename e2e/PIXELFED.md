# Pixelfed post collections

## What worked on 22 December 2026

The [v0.16.0-beta1 release](https://github.com/pixelfed/pixelfed/releases/tag/v0.16.0-beta1)
at `68b94434` includes both publishing and receiving post collections. The
[v0.15.2 source](https://github.com/pixelfed/pixelfed/tree/v0.15.2/app/Services)
has the older collection feature but lacks these federation services.

The [example](https://dev.pixelfed.net/c/1035312969358928329) is **cute photos**
by wakest. Its [public metadata](https://dev.pixelfed.net/api/v1.2/collections/1035312969358928329)
and [items](https://dev.pixelfed.net/api/v1.2/collections/1035312969358928329/items)
showed seven image posts by five accounts, including a post from social.wake.st.
The HTML advertised an ActivityPub alternate at the same URL. An unsigned
ActivityPub GET returned 401. The wire observations below come from the local
beta, whose instance API reported the same version as dev.pixelfed.net.

* The [live tests](tests/test_pixelfed_federation.py) use both client APIs.
  Each side discovers and follows the other, receives a pushed photo with alt
  text, sends a Like back and processes unfollows. A separate exchange places a
  Plamenu photo alongside a Pixelfed photo. Plamenu's signed CLI follows the
  actor links, fetches the collection and checks its page. Making it private
  removes it from both public indexes and makes its ActivityPub URL return 404.
* Before implementation, Plamenu's URL search returned no collection. Its
  [search dispatch](../crates/server/src/routes/search.rs) recognizes
  `FeaturedCollection`, an account starter kit. Fetching JSON with the CLI
  does not store or render a collection.
* In a separate experiment the isolated test proxy served a temporary
  `PostCollection` on the Plamenu origin. It pointed at a real local Plamenu
  actor and two real public status IDs in order, one photo and one text-only
  Note. Pixelfed's `GET /api/v1.2/search?type=collections&resolve=true&q=…`
  imported it by URL. After background resolution, the remote collection's
  `/sync` reported two of two resolved while `/items` displayed only the photo.
  The proxy supplied the document for that initial experiment. The E2E suite
  now uses native Plamenu publication for this direction.

## Wire format and lifecycle

The [actor transformer](https://github.com/pixelfed/pixelfed/blob/v0.16.0-beta1/app/Transformer/ActivityPub/ProfileTransformer.php)
advertises `postCollections` and `pinnedCollections` on public profiles. Each
links to an [OrderedCollection](https://www.w3.org/TR/activitystreams-vocabulary/#dfn-orderedcollection)
of collection URLs. The [document builder](https://github.com/pixelfed/pixelfed/blob/v0.16.0-beta1/app/Services/PostCollectionService.php)
uses a Pixelfed extension for each individual collection. This abbreviated
example uses illustrative URLs.

```json
{
  "@context": [
    "https://www.w3.org/ns/activitystreams",
    {"pixelfed": "http://pixelfed.org/ns#", "PostCollection": "pixelfed:PostCollection"}
  ],
  "id": "https://photos.example/c/42",
  "type": "PostCollection",
  "attributedTo": "https://photos.example/users/petra",
  "name": "Field notes",
  "totalItems": 2,
  "orderedItems": ["https://photos.example/p/petra/7", "https://social.example/@lee/9"]
}
```

The curator owns the list. Each post keeps its own author and audience.
The cover image is optional. Summary, sensitivity, publication and update
times travel with the collection. Up to 20 items are inline. Larger lists use
`first` and `last` links to `OrderedCollectionPage` documents with `partOf`,
`orderedItems` and navigation links. A first page is also available for short
lists. The [receiver](https://github.com/pixelfed/pixelfed/blob/v0.16.0-beta1/app/Services/RemoteCollectionService.php)
accepts the literal type or a type array containing it. It checks the owner
and collection host, follows up to ten pages, and limits remote imports to
200 items per collection, 100 collections per actor and six pins.

The [sender](https://github.com/pixelfed/pixelfed/blob/v0.16.0-beta1/app/Services/CollectionFederationService.php)
announces public collections to the curator's followers via `Create`, delayed
`Update` and `Delete`. Embedded snapshots omit inline items and supply
`first`. Membership uses `Add` and `Remove` with the post as `object` and the
collection as `target`. Pinning uses the collection as `object` and the pin
index as `target`. A burst of additions can be summarized by an update.
The [inbox](https://github.com/pixelfed/pixelfed/blob/v0.16.0-beta1/app/Services/CollectionInboxService.php)
also handles an original author's removal request. Follow the curator to
receive changes. There is no separate followable collection actor here.

[Pixelfed curation rules](https://github.com/pixelfed/pixelfed/blob/v0.16.0-beta1/app/Services/CollectionService.php)
allow photos, videos and albums. Owners may include their own unlisted media.
Other authors' posts must be public and pass block and collection policies.
The actor's `interactionPolicy.canCollect.automaticApproval` can identify
Public, the author's followers, or the author alone. Missing policy defaults
to everyone in this beta. Its display filter drops posts without attachments.

## Plamenu implementation

The [collection service](../crates/server/src/post_collections.rs) maintains
separate references to existing public posts. It rechecks visibility, authors'
policies and blocks when reading. The curator can keep lists private, publish
them and pin up to six. Indexes and individual lists use the same signed GET
policy as other ActivityPub resources. The [web UI](../crates/server/src/web/post_collections.rs)
uses the same mutation service as the [client API](../docs/api/index.md#post-collections).

See the [Plamenu pair tests](tests/test_plamenu2_post_collections.py),
[Pixelfed tests](tests/test_pixelfed_federation.py) and
[local controls](tests/test_post_collections.py).

## Other software

The local Mastodon, Sharkey, GoToSocial, Mitra, Pleroma, Akkoma, BookWyrm,
Lemmy and PeerTube source trees had no matches for the three Pixelfed terms
in the server languages checked. I found no confirmed independent implementation.
Use the advertised properties and actual object type as the capability test.

* [Misskey Clips](https://misskey-hub.net/en/docs/for-users/features/clip/)
  are the closest user-facing match. Users can name and share lists of their
  own and other people's notes. Sharkey has a similar Clip model. I found
  no Clip handling in the local Sharkey ActivityPub code.
* [Mastodon collections](https://docs.joinmastodon.org/client/collections/)
  feature accounts. Profile pins are a separate, limited way to showcase posts.
* [PeerTube](https://docs.joinpeertube.org/api/activitypub) publishes
  `Playlist` and `PlaylistElement` with positions and optional clip boundaries.
* [BookWyrm](https://github.com/bookwyrm-social/bookwyrm/blob/3557c58c3f676813ae261ab5049ec65bb1574c42/bookwyrm/activitypub/ordered_collection.py)
  defines `BookList` and `Shelf` for books.
* [Bonfire](https://docs.bonfirenetworks.org/federation.html) documents
  collection `Add` and `Remove` support under FEP-400e. It is worth testing
  as a potential peer. Those verbs alone do not imply `PostCollection` support.
