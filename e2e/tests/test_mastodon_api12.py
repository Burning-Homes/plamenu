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
    assert instance["configuration"]["collections"] == {
        "max_items": 25,
        "max_name_length": 40,
        "max_description_length": 100,
    }
    assert instance["registrations"]["oauth"] is True
    metadata = api.get("/.well-known/oauth-authorization-server")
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
