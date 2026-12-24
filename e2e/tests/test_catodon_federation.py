"""Public forums, membership, moderation and event attendance over real HTTPS."""

from datetime import UTC, datetime, timedelta

import pytest
from plamenu_e2e import config, interop, unique
from plamenu_e2e.api import ApiError
from plamenu_e2e.steps import wait_for


def catodon_follows(client, username):
    remote = client.show_user(username, config.PLAMENU_DOMAIN)
    client.follow(remote["id"])

    def accepted():
        user = client.show_user(username, config.PLAMENU_DOMAIN)
        return user if user["isFollowing"] else None

    return wait_for(accepted, desc=f"Catodon to receive Accept for {username}")


def forum_thread(client, forum_id, marker):
    return next(
        (
            post
            for post in client.call("notes/forums-timeline", forumId=forum_id)
            if marker in (post.get("text") or "")
        ),
        None,
    )


@pytest.mark.federation(direction="both")
def test_plamenu_forum_recognition_posting_and_removal(
    catodon, plamenu_user, plamenu_api, cli, marker
):
    name = unique("garden")
    cli.group_add(name, owner=plamenu_user.username)
    local = plamenu_api.lookup(name)
    forum = catodon_follows(catodon, name)
    assert forum["isGroup"] and forum["forumVisibility"] == "public"
    assert forum["forumPostingRequiresFollowing"]
    sent = plamenu_api.post_status(marker, title="Seed exchange", group_id=local["id"])
    copy = wait_for(
        lambda: forum_thread(catodon, forum["id"], marker),
        desc="the Plamenu thread on the Catodon forum timeline",
    )
    assert copy["uri"] == sent["uri"]
    assert copy["forumId"] == forum["id"]

    thread = catodon.post_note(
        f"Offering seeds {marker}", name="Winter crops", forumId=forum["id"]
    )

    def received():
        for entry in plamenu_api.account_statuses(local["id"]):
            post = entry.get("reblog") or entry
            if f"Offering seeds {marker}" in post["content"]:
                return post

    hosted = wait_for(received, desc="Plamenu to announce the member's thread")
    assert (
        hosted["group_post"]
        and hosted["account"]["acct"] == f"cleo@{config.CATODON_DOMAIN}"
    )
    cli.group_remove(name, hosted["id"])
    wait_for(
        lambda: catodon.show_note(thread["id"]).get("removed"),
        desc="Catodon to apply the Plamenu moderator's removal",
    )


@pytest.mark.federation(direction="both")
def test_catodon_forum_membership_and_moderation(
    catodon, plamenu_api, plamenu_user, marker
):
    name = unique("garden")
    forum = catodon.call("forums/create", username=name, name="Gardens", isLocked=True)
    remote = interop.resolve_group(plamenu_api, f"{name}@{config.CATODON_DOMAIN}")
    assert remote["group"] and remote["locked"]
    plamenu_api.follow(remote["id"])
    requests = wait_for(
        lambda: catodon.call("forums/follow-requests/list", forumId=forum["id"]),
        desc="Catodon to hold the membership request",
    )
    follower = requests[0]["follower"]
    assert follower["username"] == plamenu_user.username
    assert follower["host"] == config.PLAMENU_DOMAIN
    assert plamenu_api.relationship(remote["id"])["requested"]
    catodon.call(
        "forums/follow-requests/accept", forumId=forum["id"], userId=follower["id"]
    )
    wait_for(
        lambda: plamenu_api.relationship(remote["id"])["following"],
        desc="Plamenu to receive approval",
    )
    post = plamenu_api.post_status(marker, title="Compost", group_id=remote["id"])
    copy = wait_for(
        lambda: forum_thread(catodon, forum["id"], marker),
        desc="the member's post in the Catodon forum",
    )
    assert copy["uri"] == post["uri"]
    wait_for(
        lambda: plamenu_api.get_status(post["id"])["group_post"],
        desc="the Catodon forum's announcement",
    )
    catodon.call("forums/notes/remove", noteId=copy["id"], reason="Duplicate")
    wait_for(
        lambda: not plamenu_api.get_status(post["id"])["group_post"],
        desc="the moderator's removal to retract the group attribution",
    )
    assert marker in plamenu_api.get_status(post["id"])["content"]
    catodon.call("forums/notes/restore", noteId=copy["id"])
    wait_for(
        lambda: plamenu_api.get_status(post["id"])["group_post"],
        desc="Catodon's Undo(Delete) to restore the thread",
    )


@pytest.mark.federation(direction="both")
def test_catodon_event_attendance(catodon, plamenu_api, marker):
    interop.follow(plamenu_api, f"cleo@{config.CATODON_DOMAIN}")
    start = datetime.now(UTC) + timedelta(days=7)
    event = {
        "name": "Walk",
        "startAt": int(start.timestamp() * 1000),
        "timezone": "Europe/Paris",
        "locations": [{"kind": "place", "name": "Station"}],
        "joinMode": "free",
    }
    host = catodon.post_note(marker, event=event, cw="Steep terrain")
    copy = interop.delivered(plamenu_api, marker)
    assert copy["spoiler_text"] == "Steep terrain"
    assert copy["event"]["location"] == "Station"
    assert copy["event"]["end_time"] is None
    assert copy["event"]["participants_count"] == host["event"]["attendeeCount"]
    plamenu_api.participate(copy["id"])
    wait_for(
        lambda: plamenu_api.participation(copy["id"]) == "accepted",
        desc="Catodon to accept the Join",
    )
    wait_for(
        lambda: (
            catodon.show_note(host["id"])["event"]["attendeeCount"]
            == host["event"]["attendeeCount"] + 1
        ),
        desc="Catodon to count the Plamenu attendee",
    )
    plamenu_api.unparticipate(copy["id"])
    wait_for(
        lambda: (
            catodon.show_note(host["id"])["event"]["attendeeCount"]
            == host["event"]["attendeeCount"]
        ),
        desc="Catodon to process Leave",
    )

    closed = unique("closed")
    catodon.post_note(closed, event={**event, "joinMode": "none"})
    copy = interop.delivered(plamenu_api, closed)
    assert copy["event"]["join_mode"] == "none"
    assert not copy["event"]["can_participate"]
    with pytest.raises(ApiError, match="422"):
        plamenu_api.participate(copy["id"])


@pytest.mark.federation(direction="both")
def test_plamenu_event_attendance(catodon, plamenu_user, plamenu_api, marker):
    catodon_follows(catodon, plamenu_user.username)
    start = datetime.now(UTC) + timedelta(days=7)
    host = plamenu_api.post_event(
        marker,
        start.isoformat(),
        title="Walk",
        location="Park",
        spoiler_text="Steep terrain",
    )
    copy = wait_for(
        lambda: catodon.timeline_note_containing(marker),
        desc="Plamenu event in the Catodon home feed",
    )
    assert copy["uri"] == host["uri"] and copy["cw"] == "Steep terrain"
    assert copy["event"]["joinMode"] == "free"
    catodon.call("events/rsvp", noteId=copy["id"], answer="attend")
    wait_for(
        lambda: catodon.show_note(copy["id"])["event"]["myRsvp"] == "accepted",
        desc="Plamenu to accept Catodon's Join",
    )
    guests = plamenu_api.event_participants(host["id"])
    assert [g["account"]["acct"] for g in guests] == [f"cleo@{config.CATODON_DOMAIN}"]
    catodon.call("events/unrsvp", noteId=copy["id"])
    wait_for(
        lambda: not plamenu_api.event_participants(host["id"]),
        desc="Plamenu to process Leave",
    )


@pytest.mark.federation(direction="both")
def test_catodon_private_event_invitation(catodon, plamenu_user, plamenu_api, marker):
    guest = catodon.show_user(plamenu_user.username, config.PLAMENU_DOMAIN)
    start = datetime.now(UTC) + timedelta(days=7)
    host = catodon.post_note(
        marker,
        visibility="specified",
        visibleUserIds=[guest["id"]],
        event={
            "name": "Private walk",
            "startAt": int(start.timestamp() * 1000),
            "joinMode": "invite",
        },
    )
    invitations = wait_for(
        lambda: plamenu_api.notifications_from(
            f"cleo@{config.CATODON_DOMAIN}", "event.invite"
        ),
        desc="the direct event to arrive as an invitation",
    )
    copy = invitations[0]["status"]
    assert marker in copy["content"] and copy["visibility"] == "direct"
    assert copy["event"]["participation"] == "invited"
    plamenu_api.participate(copy["id"])
    wait_for(
        lambda: plamenu_api.participation(copy["id"]) == "accepted",
        desc="Catodon to verify and accept the invited guest",
    )
    assert (
        catodon.show_note(host["id"])["event"]["attendeeCount"]
        == host["event"]["attendeeCount"] + 1
    )
