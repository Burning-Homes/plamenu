"""API 12 behavior on a fresh Plamenu / Mastodon account pair over HTTPS."""

from itertools import product

import pytest
from plamenu_e2e import config, mastodon, unique
from plamenu_e2e.steps import wait_for


def fresh_peer():
    username = unique("api")
    mastodon.create_account(username)
    return mastodon.api_as(f"{username}@{config.MASTODON_DOMAIN}"), username


def check_bootstrap(api):
    instance = api.get("/api/v2/instance")
    assert instance["api_versions"]["mastodon"] == 12
    assert api.get("/api/v1/instance")["version"] == instance["version"]
    configuration = instance["configuration"]
    assert isinstance(configuration["limited_federation"], bool)
    assert configuration["urls"]["about"].startswith("https://")
    assert all({"src", "size"} <= icon.keys() for icon in instance["icon"])
    assert instance["configuration"]["collections"] == {
        "max_items": 25,
        "max_name_length": 40,
        "max_description_length": 100,
    }
    assert instance["registrations"]["oauth"] is True
    metadata = api.get("/.well-known/oauth-authorization-server")
    assert metadata["userinfo_endpoint"] == f"{api.base_url}/oauth/userinfo"
    assert {"client_secret_post", "client_secret_basic"} <= set(
        metadata["token_endpoint_auth_methods_supported"]
    )
    assert {"query", "form_post", "fragment"} <= set(
        metadata["response_modes_supported"]
    )
    assert set(metadata["prompt_values_supported"]) == {"login", "create"}
    prefs = api.get("/api/v1/preferences")
    assert prefs["displaying:own:posts"] is True
    assert prefs["displaying:own:boosts"] is False
    me = api.get("/api/v1/accounts/verify_credentials", allow_nonfunctional="true")
    assert me["state"] == {
        "functional": True,
        "confirmed": True,
        "approved": True,
        "error_code": None,
        "error": None,
    }
    assert "state" not in api.get(f"/api/v1/accounts/{me['id']}")
    assert "vapid_key" not in api.get("/api/v1/apps/verify_credentials")
    for params in ({}, {"q": ""}, {"q": "  "}):
        response = api.http.get(
            api.base_url + "/api/v2/search", params=params, timeout=10
        )
        assert response.status_code == 400
        assert isinstance(response.json()["error"], str)


@pytest.mark.federation(direction="both", peer="mastodon")
def test_api12_discovery_and_credential_state(plamenu_user, plamenu_api):
    peer, username = fresh_peer()
    check_bootstrap(peer)
    check_bootstrap(plamenu_api)
    for api, remote in (
        (peer, plamenu_user.acct),
        (plamenu_api, f"{username}@{config.MASTODON_DOMAIN}"),
    ):
        resolved = api.resolve_account(remote)
        assert resolved and "state" not in resolved
    # 5.0.4 reverted this documented field before release. Plamenu supports it.
    for enabled in (True, False):
        updated = plamenu_api.update_profile(
            **{"source[spoiler_field]": str(enabled).lower()}
        )
        assert updated["source"]["spoiler_field"] is enabled
        me = plamenu_api.get("/api/v1/accounts/verify_credentials")
        assert me["source"]["spoiler_field"] is enabled


def check_filters(api, ids, *, reference):
    home = "/api/v1/timelines/home"

    def seen(**query):
        return {row["id"] for row in api.get(home, **query)} & set(ids.values())

    # Mastodon's Home consumes the raw Rails query strings as conditions.
    # Plamenu treats explicit false and 0 as false, including for direct posts.
    for flag in ("false", "0", "true", "1"):
        found = seen(exclude_replies=flag)
        assert (ids["replies"] in found) == (not reference and flag in ("false", "0"))
    for flags in product((False, True), repeat=4):
        query = {}
        expected = {ids["root"]}
        for key, excluded in zip(
            ("replies", "quotes", "reblogs", "direct"), flags, strict=True
        ):
            if excluded:
                query[f"exclude_{key}"] = "true"
            else:
                expected.add(ids[key])
                if key == "direct" and not reference:
                    query["exclude_direct"] = "false"
        assert seen(**query) == expected, query


@pytest.mark.federation(direction="both", peer="mastodon")
def test_api12_home_exclusions_on_federated_feed(
    alice, plamenu_user, plamenu_api, marker
):
    peer, username = fresh_peer()
    acct = f"{username}@{config.MASTODON_DOMAIN}"
    for api, remote in ((peer, plamenu_user.acct), (plamenu_api, acct)):
        target = api.resolve_account(remote)
        api.follow(target["id"])
        wait_for(
            lambda api=api, target=target: api.relationship(target["id"])["following"],
            desc="accepted follow",
        )

    # Boost an unrelated author's post, so both Home feeds can contain a
    # followed user's boost independently from their own-boost preferences.
    original = alice.post_status(f"Original {marker}")
    for api, other, remote, reference in (
        (peer, plamenu_api, plamenu_user.acct, True),
        (plamenu_api, peer, acct, False),
    ):
        root = api.post_status(f"Root {marker}")
        reply = api.post_status(f"Reply {marker}", in_reply_to_id=root["id"])
        quote = api.post_status(f"Quote {marker}", quoted_status_id=root["id"])
        direct = api.post_status(f"@{remote} Message {marker}", visibility="direct")
        target = other.resolve_status(original["uri"])
        other.reblog(target["id"])
        boost = wait_for(
            lambda api=api: api.home_reblog_containing(marker), desc="remote boost"
        )
        ids = {
            "root": root["id"],
            "replies": reply["id"],
            "quotes": quote["id"],
            "direct": direct["id"],
            "reblogs": boost["id"],
        }
        wait_for(
            lambda api=api: api.home_status_containing(f"Quote {marker}"),
            desc="quote on Home",
        )
        check_filters(api, ids, reference=reference)


def check_profile_paging(api, remote, marker):
    me = api.get("/api/v1/accounts/verify_credentials")
    path = f"/api/v1/accounts/{me['id']}/statuses"
    ids = []
    tag = unique("paging")
    for n in range(6):
        if n == 2:
            post = api.post_status(f"@{remote} Message {marker}", visibility="direct")
        else:
            post = api.post_status(f"Profile {marker} {n} #{tag}", visibility="public")
        ids.append(post["id"])

    def page(**params):
        return [post["id"] for post in api.get(path, **params)]

    tag_path = f"/api/v1/timelines/tag/{tag}"

    def tagged(**params):
        return [post["id"] for post in api.get(tag_path, **params)]

    wait_for(
        lambda: tagged(local="true") == [ids[5], ids[4], ids[3], ids[1], ids[0]],
        desc="local tag timeline after indexing",
    )
    assert tagged(min_id=ids[0], limit=2) == [ids[3], ids[1]]
    assert tagged(since_id=ids[0], limit=2) == [ids[5], ids[4]]
    assert tagged(max_id=ids[4], limit=2) == [ids[3], ids[1]]
    assert tagged(remote="true") == []
    assert tagged(only_media="true") == []

    assert page() == ids[::-1]
    assert page(min_id=ids[-1]) == []
    filters = {"limit": 2, "exclude_direct": "true", "exclude_reblogs": "true"}
    assert page(**filters, min_id=ids[0]) == [ids[3], ids[1]]
    assert page(**filters, max_id=ids[4]) == [ids[3], ids[1]]
    assert page(**filters, since_id=ids[0]) == [ids[5], ids[4]]
    assert page(**filters, min_id=ids[0], max_id=ids[3]) == [ids[1]]
    response = api.http.get(api.base_url + path, params=filters, timeout=10)
    response.raise_for_status()
    for relation, cursor, anchor in (
        ("next", "max_id", ids[4]),
        ("prev", "min_id", ids[5]),
    ):
        link = response.links[relation]["url"]
        assert f"{cursor}={anchor}" in link
        assert "exclude_reblogs=true" in link
        # 5.0.4 applies exclude_direct but omits it from AccountStatusesFilter::KEYS.
        if api.base_url == config.PLAMENU_URL:
            assert "exclude_direct=true" in link


@pytest.mark.federation(direction="both", peer="mastodon")
def test_profile_status_filters_and_pagination(plamenu_api, plamenu_user, marker):
    peer, username = fresh_peer()
    for api, remote in (
        (peer, plamenu_user.acct),
        (plamenu_api, f"{username}@{config.MASTODON_DOMAIN}"),
    ):
        assert api.resolve_account(remote)
        check_profile_paging(api, remote, marker)


@pytest.mark.federation(direction="both", peer="mastodon")
def test_missed_rename_and_reassigned_handle(plamenu_api, db, marker):
    """An address changes hands before Plamenu hears about the rename."""
    first, second, renamed = (unique("claim") for _ in range(3))
    mastodon.create_account(first)
    mastodon.create_account(second)
    address = f"{first}@{config.MASTODON_DOMAIN}"
    moved = f"{renamed}@{config.MASTODON_DOMAIN}"
    original = plamenu_api.resolve_account(address)
    assert original and original["acct"] == address
    plamenu_api.follow(original["id"])
    wait_for(
        lambda: plamenu_api.relationship(original["id"])["following"],
        desc="the original Mastodon actor to accept the follow",
    )
    post = plamenu_api.post_status(f"@{address} before {marker}", visibility="direct")
    assert [m["id"] for m in post["mentions"]] == [original["id"]]
    mastodon.reassign_fixture_handle(first, second, renamed)
    # Simulate expiry of the WebFinger cache without changing the binding.
    db.conn.execute(
        "UPDATE accounts SET last_webfingered_at = now() - interval '2 days' WHERE id = %s",
        (original["id"],),
    )
    current = plamenu_api.resolve_account(address)
    assert current and current["acct"] == address
    assert current["id"] != original["id"] and current["uri"] != original["uri"]
    assert plamenu_api.lookup(address)["id"] == current["id"]
    # WebFinger can change before the cached actor document. In that
    # window the former owner must be accessible by ID without routing the
    # retired address back to it. Expire only this fixture's cached document.
    mastodon.expire_fixture_actor(renamed)
    previous = plamenu_api.account(original["id"])
    assert previous["uri"] == original["uri"]
    if previous.get("invalid_handle"):
        assert previous["acct"] == f"{original['id']}@handle.invalid"
        assert previous["username"] == original["id"]
    else:
        assert previous["acct"] == moved
    wait_for(
        lambda: plamenu_api.lookup(moved),
        desc="profile refresh to verify the displaced actor's new address",
    )
    restored = plamenu_api.account(original["id"])
    assert restored["uri"] == original["uri"]
    assert restored["acct"] == moved and not restored.get("invalid_handle")
    assert plamenu_api.lookup(moved)["id"] == original["id"]
    assert plamenu_api.relationship(original["id"])["following"]
    assert not plamenu_api.relationship(current["id"])["following"]
    prior = plamenu_api.get_status(post["id"])
    assert [m["id"] for m in prior["mentions"]] == [original["id"]]
    edit = plamenu_api.http.put(
        f"{plamenu_api.base_url}/api/v1/statuses/{post['id']}",
        json={"status": f"@{address} edited {marker}"},
        timeout=15,
    )
    assert edit.status_code == 422 and "recipient" in edit.json()["error"]
    after = plamenu_api.post_status(f"@{address} after {marker}", visibility="direct")
    assert [m["id"] for m in after["mentions"]] == [current["id"]]
    plamenu_api.unfollow(original["id"])


@pytest.mark.federation(direction="both", peer="mastodon")
def test_mention_guard_mute_expiry_and_collection_reports(plamenu_user, plamenu_api):
    peer, username = fresh_peer()
    for api, other, remote in (
        (peer, plamenu_api, plamenu_user.acct),
        (plamenu_api, peer, f"{username}@{config.MASTODON_DOMAIN}"),
    ):
        account = api.resolve_account(remote)
        own_id = api.get("/api/v1/accounts/verify_credentials")["id"]
        response = api.http.post(
            api.base_url + "/api/v1/statuses",
            json={
                "status": f"@{remote} check",
                "allowed_mentions": [own_id],
                "visibility": "direct",
            },
            timeout=30,
        )
        assert response.status_code == 422
        assert [a["id"] for a in response.json()["unexpected_accounts"]] == [
            account["id"]
        ]

        path = f"/api/v1/accounts/{account['id']}"
        api.post(f"{path}/mute", duration="600")
        try:
            muted = next(
                a for a in api.get("/api/v1/mutes") if a["id"] == account["id"]
            )
            assert muted["mute_expires_at"]
        finally:
            api.post(f"{path}/unmute")

        collection = other.post(
            "/api/v1/collections",
            name="Shared recommendations",
            sensitive="false",
            discoverable="true",
        )["collection"]
        try:
            found = api.get(
                "/api/v2/search",
                q=collection["uri"],
                resolve="true",
                type="collections",
            )["collections"]
            assert [item["uri"] for item in found] == [collection["uri"]]
            assert found[0]["account_id"] == account["id"]
            report = api.post(
                "/api/v1/reports",
                account_id=account["id"],
                forward="true",
                **{
                    "collection_ids[]": found[0]["id"],
                    "forward_to_domains[]": "unrelated.invalid",
                },
            )
            assert report["collection_ids"] == [found[0]["id"]]
            assert report["forwarded"] is False
        finally:
            other.delete(f"/api/v1/collections/{collection['id']}")
