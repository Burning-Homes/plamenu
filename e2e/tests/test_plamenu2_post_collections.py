"""Post collections across two Plamenu databases and signing identities."""

from datetime import UTC, datetime, timedelta

import pytest
from plamenu_e2e import interop
from plamenu_e2e.api import ApiError
from plamenu_e2e.steps import step, wait_for

ROOT = "/api/v1/post_collections"


def _read(api, url):
    result = api.search(url, resolve=True)
    assert not result["collections"] and not result["statuses"]
    (collection,) = result["post_collections"]
    assert collection["uri"] == url and not collection["local"]
    return ROOT + "/" + collection["id"]


def _uris(api, path, **params):
    return [s["uri"] for s in api.get(path, **params)["statuses"]]


def _missing(api, path):
    return api._request("GET", path, none_on=(404, 410)) is None


@pytest.mark.federation(direction="both")
def test_post_collections_roundtrip(
    plamenu_api, plamenu_user, plamenu2_api, plamenu2_user, marker
):
    a, b = plamenu_api, plamenu2_api
    b_on_a, a_on_b = interop.mutual_follow(a, plamenu_user.acct, b, plamenu2_user.acct)
    with step("Publish text and a poll in a pinned collection"):
        note = a.post_status(f"First {marker}", visibility="public")
        poll = a.post_poll(f"Second {marker}", ["One", "Two"])
        row = a.post(
            ROOT, title=marker, visibility="public", status_id=note["id"], pinned="true"
        )
        path = ROOT + "/" + row["id"]
        a.post(path + "/items", status_id=poll["id"])
        remote = _read(b, row["uri"])
        assert _uris(b, remote) == [note["uri"], poll["uri"]]
        assert b.get(remote)["statuses"][1]["poll"]["options"][1]["title"] == "Two"
        index = b.get(f"/api/v1/accounts/{a_on_b['id']}/post_collections")
        assert any(c["uri"] == row["uri"] and c["pinned"] for c in index)

    with step("Reorder and edit, then read through the existing remote ID"):
        a.patch(path + "/items/" + poll["id"], direction="up")
        a.patch(path, title="Revised " + marker, pinned="false")
        wait_for(
            lambda: (
                b.get(remote)["title"] == "Revised " + marker
                and _uris(b, remote) == [poll["uri"], note["uri"]]
            ),
            desc="Update invalidates the remote snapshot",
        )
        with pytest.raises(ApiError, match="404"):
            b.patch(remote, title="Not mine")

    with step("B curates A's public note and A withdraws it"):
        received = interop.ingested(b, note["uri"])
        other = b.post(
            ROOT,
            title="Replies " + marker,
            visibility="public",
            status_id=received["id"],
        )
        reverse = _read(a, other["uri"])
        assert _uris(a, reverse) == [note["uri"]]
        assert a.get(reverse)["account_id"] == b_on_a["id"]
        a.delete(reverse + "/items/" + note["id"])
        wait_for(
            lambda: not _uris(b, ROOT + "/" + other["id"]),
            desc="author withdrawal on collector",
        )
        assert not _uris(a, reverse, refresh="true")
        # The withdrawn membership no longer occupies an ordering slot.
        with pytest.raises(ApiError, match="404"):
            b.delete(ROOT + "/" + other["id"] + "/items/" + received["id"])
        with pytest.raises(ApiError, match="422"):
            b.post(ROOT + "/" + other["id"] + "/items", status_id=received["id"])
        b.delete(ROOT + "/" + other["id"])
        wait_for(lambda: _missing(a, reverse), desc="Delete removes the collection")
        assert a.get_status(note["id"])["uri"] == note["uri"]

    with step("Withdrawal from public view retracts a list without deleting its posts"):
        a.patch(path, visibility="private")
        wait_for(lambda: _missing(b, remote), desc="private collection retracted")
        assert not b.search(row["uri"], resolve=True).get("post_collections")
        assert len(_uris(a, path)) == 2
        a.delete(path)
        assert a.get_status(poll["id"])["poll"]


@pytest.mark.federation(direction="both")
def test_post_collection_visibility_and_paging(
    plamenu_api, plamenu_user, plamenu2_api, marker
):
    a, b = plamenu_api, plamenu2_api
    with step("Draft collections stay private and reject nonpublic posts"):
        c = a.post(ROOT, title=marker)
        path = ROOT + "/" + c["id"]
        acct = interop.resolve(b, plamenu_user.acct)
        assert b.get(f"/api/v1/accounts/{acct['id']}/post_collections") == []
        assert not b.search(c["uri"], resolve=True).get("post_collections")
        for visibility in ("private", "unlisted"):
            hidden = a.post_status(f"{visibility} {marker}", visibility=visibility)
            with pytest.raises(ApiError, match="422"):
                a.post(path + "/items", status_id=hidden["id"])
    with step("Fetch multiple pages, preserve order and hide a deleted post"):
        # Keep the private URL above private. A real negative fetch is cached
        # by the peer, so publish the multi-page fixture at its own URL.
        c = a.post(ROOT, title=marker + " pages")
        path = ROOT + "/" + c["id"]
        starts = (datetime.now(UTC) + timedelta(days=7)).isoformat(timespec="seconds")
        posts = [
            a.post_status(f"{marker} opening", visibility="public"),
            a.post_status(f"Essay {marker}", post_kind="article", title=marker),
            a.post_event(f"Meetup {marker}", starts, location="Library"),
        ]
        posts.extend(
            a.post_status(f"{marker} part {i}", visibility="public") for i in range(18)
        )
        for post in posts:
            a.post(path + "/items", status_id=post["id"])
        a.patch(path, visibility="public")
        # This reader does not follow A. Discover and import via the actor
        # index without first pasting the URL or receiving a Create.
        (discovered,) = b.get(f"/api/v1/accounts/{acct['id']}/post_collections")
        assert discovered["uri"] == c["uri"]
        remote = ROOT + "/" + discovered["id"]
        assert _uris(b, remote) == [post["uri"] for post in posts[:20]]
        rendered = b.get(remote)["statuses"]
        assert rendered[1]["object_type"] == "Article"
        assert rendered[2]["object_type"] == "Event"
        assert rendered[2]["event"]["location"] == "Library"
        assert _uris(b, remote, page=2) == [posts[-1]["uri"]]
        a.delete_status(posts[0]["id"])
        assert _uris(b, remote, refresh="true") == [post["uri"] for post in posts[1:]]
        b.block(acct["id"])
        assert _missing(b, remote)
