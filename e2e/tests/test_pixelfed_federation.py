"""Real Pixelfed posts and signed PostCollection discovery, independent of starter kits."""

from functools import partial

import pytest
import requests
from plamenu_e2e import config
from plamenu_e2e.api import Api
from plamenu_e2e.media import make_png
from plamenu_e2e.steps import step, wait_for


@pytest.fixture(scope="module")
def pixelfed():
    try:
        response = requests.get(
            config.PIXELFED_URL + "/api/v1/instance", verify=False, timeout=5
        )
    except requests.ConnectionError:
        pytest.skip("Pixelfed is offline. Run ./dev up pixelfed")
    response.raise_for_status()
    assert "Pixelfed" in response.json()["version"]
    api = Api(
        config.PIXELFED_URL, (config.PIXELFED_DIR / ".petra-token").read_text().strip()
    )
    assert api.get("/api/v1/accounts/verify_credentials")["acct"] == "petra"
    return api


@pytest.fixture
def mutual(pixelfed, plamenu_api, plamenu_user):
    with step(
        "Discover both actors and confirm signed Follow and Accept in each direction"
    ):
        author = plamenu_api.get("/api/v1/accounts/verify_credentials")
        remote = pixelfed.resolve_account(plamenu_user.acct)
        assert remote and remote["url"] == author["uri"]
        petra = plamenu_api.resolve_account(f"petra@{config.PIXELFED_DOMAIN}")
        assert petra and petra["uri"] == config.PIXELFED_URL + "/users/petra"
        pairs = [(pixelfed, remote["id"]), (plamenu_api, petra["id"])]
        for api, account in pairs:
            api.follow(account)
        for api, account in pairs:
            wait_for(
                partial(_relationship, api, account, True),
                desc=f"mutual follow on {api.base_url}",
            )
    yield petra
    with step("Both servers process Undo(Follow)"):
        for api, account in pairs:
            api.unfollow(account)
        for api, account in pairs:
            wait_for(
                partial(_relationship, api, account, False),
                desc=f"both follows removed on {api.base_url}",
            )


def _relationship(api, account, expected):
    rel = api.relationship(account)
    return (
        not rel["requested"]
        and rel["following"] is expected
        and rel["followed_by"] is expected
    )


def _liked(sender, liker, status_id):
    return any(
        n["status"]["id"] == status_id
        for n in sender.notifications_from(liker, "favourite")
    )


def _index(cli, url):
    index = cli.federation_fetch(url)
    assert index["type"] == "OrderedCollection"
    page = cli.federation_fetch(index["first"]) if "first" in index else index
    return page["orderedItems"]


def _photo(api, caption):
    media = api.upload_media(
        make_png(640, 480), filename="amber.png", mime="image/png", description=caption
    )
    return api.post_status(
        caption, visibility="public", **{"media_ids[]": [media["id"]]}
    )


def _received(reader, caption, acct):
    # Observe push delivery without resolving the post URL or doing a search.
    post = wait_for(
        lambda: reader.home_status_containing(caption),
        desc=f"{acct} photo on {reader.base_url}",
    )
    assert post["account"]["acct"] == acct
    assert post["visibility"] == "public"
    (image,) = post["media_attachments"]
    assert image["type"] == "image" and image["description"] == caption
    return post


@pytest.mark.federation(direction="both", peer="pixelfed")
def test_pixelfed_photos_and_likes(mutual, plamenu_api, plamenu_user, pixelfed, marker):
    for sender, reader, author, liker, prefix in (
        (pixelfed, plamenu_api, mutual["acct"], plamenu_user.acct, "pix"),
        (plamenu_api, pixelfed, plamenu_user.acct, mutual["acct"], "pla"),
    ):
        with step(f"Deliver {author}'s photo and return a Like"):
            caption = f"{prefix} {marker}"
            original = _photo(sender, caption)
            post = _received(reader, caption, author)
            assert post["uri"] in (original["uri"], original["url"])
            reader.favourite(post["id"])
            wait_for(
                partial(_liked, sender, liker, original["id"]),
                desc=f"Like from {liker} on the original photo",
            )


@pytest.mark.federation(direction="both", peer="pixelfed")
def test_pixelfed_post_collection(
    mutual, pixelfed, plamenu_api, plamenu_user, cli, marker
):
    with step("Pixelfed curates a local photo and a delivered Plamenu photo"):
        photo = _photo(pixelfed, f"pix {marker}")
        _received(plamenu_api, f"pix {marker}", mutual["acct"])
        original = _photo(plamenu_api, f"pla {marker}")
        remote = _received(pixelfed, f"pla {marker}", plamenu_user.acct)
        collection = pixelfed.post(
            "/api/v1.2/collections",
            title=marker,
            visibility="public",
            **{"status_ids[]": [photo["id"], remote["id"]]},
        )
        path = "/api/v1.2/collections/" + collection["id"]
        url = config.PIXELFED_URL + "/c/" + collection["id"]
    try:
        assert not collection["rejected"]
        assert pixelfed.post(path + "/pin")["pinned"]
        with step("Follow the actor's links using Plamenu's signed federation client"):
            actor = cli.federation_fetch(mutual["uri"])
            for field in ("postCollections", "pinnedCollections"):
                assert url in _index(cli, actor[field])
            document = cli.federation_fetch(url)
            assert document["type"] == "PostCollection"
            assert document["attributedTo"] == actor["id"]
            assert document["name"] == marker and document["totalItems"] == 2
            # Pixelfed can use the HTML permalink for a remote status.
            local_uri, remote_uri = document["orderedItems"]
            assert local_uri == photo["uri"]
            assert remote_uri in (original["url"], original["uri"])
            page = cli.federation_fetch(url + "?page=1")
            assert page["type"] == "OrderedCollectionPage" and page["partOf"] == url
            assert page["orderedItems"] == document["orderedItems"]
        with step("Plamenu discovers and renders the mixed-origin collection"):
            lists = plamenu_api.get(f"/api/v1/accounts/{mutual['id']}/post_collections")
            assert any(c["uri"] == url and c["pinned"] for c in lists)
            found = plamenu_api.search(url, resolve=True)
            (entry,) = found["post_collections"]
            assert entry["title"] == marker and entry["uri"] == url
            remote_path = "/api/v1/post_collections/" + entry["id"]
            assert [s["uri"] for s in plamenu_api.get(remote_path)["statuses"]] == [
                photo["uri"],
                original["uri"],
            ]
        with step(
            "A private collection disappears from the public index and AP endpoint"
        ):
            pixelfed.patch(path, visibility="private")
            for field in ("postCollections", "pinnedCollections"):
                assert url not in _index(cli, actor[field])
            response = requests.get(
                url,
                headers={"Accept": "application/activity+json"},
                verify=False,
                timeout=10,
            )
            assert response.status_code == 404
            assert (
                plamenu_api._request(
                    "GET", remote_path, params={"refresh": "true"}, none_on=(404, 410)
                )
                is None
            )
    finally:
        pixelfed.delete(path)


@pytest.mark.federation(direction="both", peer="pixelfed")
def test_pixelfed_reads_plamenu_post_collection(
    mutual, pixelfed, plamenu_api, plamenu_user, marker
):
    with step("Publish a mixed collection with the real Plamenu API"):
        photo = _photo(plamenu_api, f"pla {marker}")
        _received(pixelfed, f"pla {marker}", plamenu_user.acct)
        note = plamenu_api.post_status(f"text {marker}", visibility="public")
        root = "/api/v1/post_collections"
        c = plamenu_api.post(
            root, title=marker, visibility="private", status_id=photo["id"]
        )
        path = root + "/" + c["id"]
        plamenu_api.post(path + "/items", status_id=note["id"])
        plamenu_api.patch(path, visibility="public", pinned="true")
        assert plamenu_api.get(path)["total_items"] == 2
    try:
        with step(
            "Pixelfed resolves the URL and both posts, then displays the media subset"
        ):
            result = pixelfed.get(
                "/api/v1.2/search", q=c["uri"], type="collections", resolve="true"
            )
            (found,) = result["collections"]
            assert found["title"] == marker and found["remote"]
            assert found["remote_url"] == c["uri"]
            remote = "/api/v1.2/collections/" + found["id"]
            wait_for(
                lambda: pixelfed.get(remote + "/sync")["resolved"] == 2,
                desc="both remote post references resolved",
            )
            (item,) = pixelfed.get(remote + "/items")["data"]
            assert item["status"]["uri"] in (photo["url"], photo["uri"])
    finally:
        plamenu_api.delete(path)
    wait_for(
        lambda: pixelfed._request("GET", remote, none_on=(404, 410)) is None,
        desc="Pixelfed receives collection Delete",
    )
