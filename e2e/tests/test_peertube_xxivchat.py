"""Verified video discovery, home-account handoff and socket posting at both origins."""

import json
import re
import ssl
from urllib.parse import urlsplit

import pytest
import requests
from plamenu_e2e import config, peertube, unique
from plamenu_e2e.steps import wait_for
from websockets.sync.client import connect


def post_in_room(host, router, uuid, proof):
    # The room gets only the one-use grant. The visitor's home session stays
    # on its own origin, as it does in a cross-site browser frame.
    url = host + router + "/api/tickets"
    response = requests.post(
        url,
        json={"videoUuid": uuid, "handoff": proof},
        headers={"Origin": host},
        verify=False,
        timeout=20,
    )
    response.raise_for_status()
    path = response.json()["websocketPath"]
    websocket = "wss://" + urlsplit(host).netloc + path
    with connect(
        websocket, origin=host, ssl=ssl._create_unverified_context()
    ) as socket:
        while (frame := json.loads(socket.recv(timeout=20))).get("type") != "ready":
            pass
        assert frame["self"]["kind"] == "fediverse"
        assert frame["self"]["role"] == "member"
        message = unique("hello")
        socket.send(json.dumps({"type": "chat", "body": message}))
        while (frame := json.loads(socket.recv(timeout=20))).get("type") != "chat":
            pass
        assert frame["message"]["body"] == message
        assert frame["message"]["authorKind"] == "fediverse"
    retry = requests.post(
        url,
        json={"videoUuid": uuid, "handoff": proof},
        headers={"Origin": host},
        verify=False,
        timeout=20,
    )
    assert retry.status_code == 401


@pytest.mark.requires_peer("peertube")
@pytest.mark.capability("PLAMENU_XXIVCHAT")
@pytest.mark.federation(direction="both", peer="peertube")
def test_authenticated_remote_rooms_in_both_directions(plamenu_api, plamenu_user):
    """The fixture PeerTube has XXIV Chat and Fediverse sign-in enabled."""
    native, peer = config.PLAMENU_URL, config.PEERTUBE_URL
    pt = peertube.root()
    browser = requests.Session()
    browser.verify = False
    remote = pt.create_live(unique("peerroom"))
    status_id = None
    try:
        response = browser.post(
            native + "/login",
            data={
                "identifier": plamenu_user.username,
                "password": plamenu_user.password,
            },
            timeout=20,
        )
        response.raise_for_status()
        channel = plamenu_api.post(
            "/api/v1/video_channels", username=unique("room")[:30], display_name="Chat"
        )
        form = browser.get(native + "/videos/live/new", timeout=20)
        csrf = re.search(r'name="csrf" value="([^"]+)"', form.text)[1]
        created = browser.post(
            native + "/web/videos/live",
            data={
                "csrf": csrf,
                "channel": channel["id"],
                "title": "Chat interoperability",
                "visibility": "public",
                "chat": "on",
            },
            timeout=20,
        )
        created.raise_for_status()
        status_id = re.search(r'data-status-id="(\d+)"', created.text)[1]
        uuid = re.search(r'href="/watch/([0-9a-f-]{36})"', created.text)[1]
        router = "/plugins/xxivchat/router"

        imported = plamenu_api.resolve_status(pt.ap_id(remote["uuid"]))
        href = imported["media_attachments"][0]["discussion_url"]
        assert href == f"{peer}{router}/chat/{remote['uuid']}"
        grant = browser.post(
            native + "/chat/api/handoff/issue",
            headers={"Origin": native},
            json={"statusId": imported["id"], "room": href},
            timeout=20,
        )
        grant.raise_for_status()
        post_in_room(peer, router, remote["uuid"], grant.json())

        uri = plamenu_api.get_status(status_id)["uri"]
        assert pt.get("/api/v1/search/videos", search=uri)["total"] == 1
        href = wait_for(
            lambda: pt.video(uuid).get("pluginData", {}).get("xxivchat-discussion"),
            desc="PeerTube imports the native Video discussion link",
        )
        assert href == f"{native}/chat/{uuid}"
        grant = pt.http.post(
            peer + router + "/api/handoff/issue", json={"videoUuid": uuid}, timeout=20
        )
        grant.raise_for_status()
        post_in_room(native, "/chat", uuid, grant.json())
    finally:
        pt.delete_video(remote["uuid"])
        if status_id:
            plamenu_api.delete_status(status_id)
