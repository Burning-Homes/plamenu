"""Local membership, non-disclosure and signed requests from a nonmember server."""

import pytest
import requests
from plamenu_e2e import config, unique
from plamenu_e2e.api import ApiError
from plamenu_e2e.apsign import signed_ap_get
from plamenu_e2e.private_forums import approve, fresh, no_leaks, thread, web


def test_local_membership(cli, plamenu_user, plamenu_api, marker, db):
    name = unique("closed")
    cli.group_add(name, owner=plamenu_user.username, private=True)
    owner = web(plamenu_user)
    group = plamenu_api.lookup(name)["id"]
    member = fresh(cli)
    outsider = fresh(cli)
    outsider.follow(plamenu_api.get("/api/v1/accounts/verify_credentials")["id"])
    sent = plamenu_api.post_status(
        marker, visibility="private", group_id=group, title="Title"
    )
    assert plamenu_api.get_status(sent["id"])["visibility"] == "private"
    assert marker in owner.get(f"{config.PLAMENU_URL}/groups/{group}/private").text
    assert member.follow(group)["requested"]
    for api in (member, outsider):
        no_leaks(api, group, sent, marker, db)
        with pytest.raises(ApiError):
            api.post_status(
                marker, visibility="private", group_id=group, title="Denied"
            )
    with pytest.raises(ApiError):
        plamenu_api.post_status(
            marker, visibility="public", group_id=group, title="Denied"
        )
    assert approve(
        owner, group, member.get("/api/v1/accounts/verify_credentials")["id"]
    )
    assert marker in member.get_status(sent["id"])["content"]
    reply = member.post_status(
        marker + " reply", visibility="private", in_reply_to_id=sent["id"]
    )
    assert plamenu_api.get_status(reply["id"])["in_reply_to_id"] == sent["id"]
    assert signed_ap_get(sent["uri"]).status_code == 404
    assert requests.get(sent["uri"], verify=False).status_code in (401, 403, 404)
    assert (
        marker
        not in signed_ap_get(
            plamenu_api.get("/api/v1/accounts/verify_credentials")["uri"]
            + "/outbox?page=true"
        ).text
    )
    assert not outsider.followers(group)
    assert (
        "no-store"
        in member.http.get(
            f"{config.PLAMENU_URL}/api/v1/statuses/{sent['id']}"
        ).headers["Cache-Control"]
    )
    assert (
        marker
        not in signed_ap_get(f"{plamenu_api.lookup(name)['uri']}/outbox?page=true").text
    )
    assert not thread(
        outsider, plamenu_api.get("/api/v1/accounts/verify_credentials")["id"], marker
    )
    member.unfollow(group)
    no_leaks(member, group, sent, marker, db)
    no_leaks(member, group, reply, marker, db)
