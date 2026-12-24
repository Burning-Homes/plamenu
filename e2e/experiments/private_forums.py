"""Opt-in federation lab. Requires Lemmy 1.0 and the private-test Catodon overlay."""

import os
import time

import pytest
import requests
from plamenu_e2e import config, interop, unique
from plamenu_e2e.apsign import signed_ap_get
from plamenu_e2e.private_forums import approve, fresh, no_leaks, thread, web
from plamenu_e2e.steps import wait_for

LEM = os.getenv("LEMMY1_URL", "https://lemmy1.local")


@pytest.fixture(scope="module")
def lem():
    client = requests.Session()
    client.verify = False

    def call(route, *, get=False, **data):
        res = (
            client.get(LEM + "/api/v4/" + route, params=data, timeout=15)
            if get
            else client.post(LEM + "/api/v4/" + route, json=data, timeout=15)
        )
        assert res.ok, (route, res.status_code, res.text[:450])
        return res.json()

    jwt = call(
        "account/auth/login", username_or_email="frank", password="lemmy-frank-pass-123"
    )["jwt"]
    client.headers["Authorization"] = "Bearer " + jwt
    return call


def exercise_remote(api, group, post, read, marker, db, cli):
    wait_for(lambda: api.relationship(group)["following"], desc="remote approval")
    post(marker)
    copy = wait_for(
        lambda: thread(api, group, marker), desc="member-only post received"
    )
    assert copy["visibility"] == "private"
    no_leaks(fresh(cli), group, copy, marker, db)
    sent = api.post_status(
        "return " + marker, group_id=group, visibility="private", title="Member thread"
    )
    received = wait_for(
        lambda: read("return " + marker), desc="host sees member submission"
    )
    assert (received.get("uri") or received["post"]["ap_id"]) == sent["uri"]
    assert signed_ap_get(sent["uri"]).status_code == 404
    api.unfollow(group)
    no_leaks(api, group, copy, marker, db)


def cat_read(catodon, forum, marker):
    return next(
        (
            post
            for post in catodon.call("notes/forums-timeline", forumId=forum)
            if marker in (post.get("text") or "")
        ),
        None,
    )


def lem_read(lem, forum, marker):
    return next(
        (
            p
            for p in lem("post/list", get=True, community_id=forum)["items"]
            if marker in (p["post"].get("body") or "")
        ),
        None,
    )


def test_catodon_host(catodon, plamenu_user, plamenu_api, marker, db, cli):
    name = unique("quiet")
    forum = catodon.call(
        "forums/create",
        username=name,
        name="Private",
        forumVisibility="discoverable_private",
    )["id"]
    group = interop.resolve_group(plamenu_api, f"{name}@catodon.local")["id"]
    assert plamenu_api.follow(group)["requested"]
    req = wait_for(
        lambda: catodon.call("forums/follow-requests/list", forumId=forum),
        desc="Catodon queue",
    )[0]
    assert req["follower"]["username"] == plamenu_user.username
    catodon.call(
        "forums/follow-requests/accept", forumId=forum, userId=req["follower"]["id"]
    )
    exercise_remote(
        plamenu_api,
        group,
        lambda m: catodon.post_note(
            m, name="Private", forumId=forum, visibility="followers"
        ),
        lambda m: cat_read(catodon, forum, m),
        marker,
        db,
        cli,
    )


def test_lemmy_host(lem, plamenu_user, plamenu_api, marker, db, cli):
    name = unique("quiet")
    forum = lem("community", name=name, title="Private", visibility="private")[
        "community_view"
    ]["community"]["id"]
    group = interop.resolve_group(plamenu_api, f"{name}@lemmy1.local")["id"]
    assert plamenu_api.follow(group)["requested"]
    req = wait_for(
        lambda: next(
            (
                x
                for x in lem("community/pending_follows/list", get=True)["items"]
                if x["community"]["id"] == forum
            ),
            None,
        ),
        desc="Lemmy queue",
    )
    assert req["person"]["name"] == plamenu_user.username
    # The 1.0 debug worker scans instances every five seconds. Its first
    # cursor deliberately skips existing activities, including an early Accept.
    time.sleep(6)
    lem(
        "community/pending_follows/approve",
        community_id=forum,
        follower_id=req["person"]["id"],
        approve=True,
    )
    exercise_remote(
        plamenu_api,
        group,
        lambda m: lem("post", name="Private", body=m, community_id=forum),
        lambda m: lem_read(lem, forum, m),
        marker,
        db,
        cli,
    )


def exercise_host(user, api, cli, db, marker, join, ready, read, post, acct):
    name = unique("quiet")
    cli.group_add(name, owner=user.username, private=True)
    forum = api.lookup(name)
    group = forum["id"]
    owner = web(user)
    join(name, forum["uri"])
    remote = wait_for(lambda: api.lookup(acct), desc="requesting actor")
    wait_for(lambda: approve(owner, group, remote["id"]), desc="approve in Plamenu")
    wait_for(ready, desc="peer membership")
    sent = api.post_status(
        marker, visibility="private", group_id=group, title="Private discussion"
    )
    received = wait_for(lambda: read(marker), desc="post reaches approved origin")
    assert (received.get("uri") or received["post"]["ap_id"]) == sent["uri"]
    post("return " + marker)
    copy = wait_for(
        lambda: thread(api, group, "return " + marker),
        desc="remote submission delivered",
    )
    assert copy["account"]["acct"] == acct
    no_leaks(fresh(cli), group, copy, marker, db)
    assert signed_ap_get(sent["uri"]).status_code == 404
    return sent, received


def test_plamenu_hosts_catodon(catodon, plamenu_user, plamenu_api, cli, db, marker):
    remote = {}

    def join(name, uri):
        remote.update(catodon.show_user(name, config.PLAMENU_DOMAIN))
        assert "private" in remote["forumVisibility"]
        catodon.follow(remote["id"])

    sent, received = exercise_host(
        plamenu_user,
        plamenu_api,
        cli,
        db,
        marker,
        join,
        lambda: catodon.show_user(remote["username"], config.PLAMENU_DOMAIN)[
            "isFollowing"
        ],
        lambda m: cat_read(catodon, remote["id"], m),
        lambda m: catodon.post_note(
            m, name="Private", forumId=remote["id"], visibility="followers"
        ),
        "cleo@catodon.local",
    )
    catodon.post_note(
        "answer " + marker, replyId=received["id"], visibility="followers"
    )
    reply = wait_for(
        lambda: thread(plamenu_api, sent["group_id"], "answer " + marker),
        desc="Catodon member reply",
    )
    assert reply["in_reply_to_id"] == sent["id"]


def test_plamenu_hosts_lemmy(lem, plamenu_user, plamenu_api, cli, db, marker):
    remote = {}

    def join(name, uri):
        remote.update(lem("resolve_object", get=True, q=uri)["community"])
        assert remote["visibility"] == "private"
        lem("community/follow", community_id=remote["id"], follow=True)

    def ready():
        view = lem("community", get=True, id=remote["id"])["community_view"]
        return (view.get("community_actions") or {}).get(
            "follow_state"
        ) == "accepted" or view.get("subscribed") == "subscribed"

    sent, received = exercise_host(
        plamenu_user,
        plamenu_api,
        cli,
        db,
        marker,
        join,
        ready,
        lambda m: lem_read(lem, remote["id"], m),
        lambda m: lem("post", name="Private", body=m, community_id=remote["id"]),
        "frank@lemmy1.local",
    )
    lem("comment", post_id=received["post"]["id"], content="answer " + marker)
    reply = wait_for(
        lambda: thread(plamenu_api, sent["group_id"], "answer " + marker),
        desc="Lemmy member reply",
    )
    assert reply["in_reply_to_id"] == sent["id"]
