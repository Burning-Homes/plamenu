"""HTML forms, author policy and audience boundaries on the local server."""

import re

import pytest
import requests
from plamenu_e2e import config, plamenu
from plamenu_e2e.api import ApiError

ROOT = "/api/v1/post_collections"


def _session(user):
    session = requests.Session()
    session.verify = False
    session.headers["Origin"] = config.PLAMENU_URL
    login = session.post(
        config.PLAMENU_URL + "/login",
        data={"identifier": user.email, "password": user.password},
        allow_redirects=False,
        timeout=10,
    )
    assert login.status_code == 303 and session.cookies
    page = session.get(config.PLAMENU_URL + "/post-collections", timeout=10)
    token = re.search(r'name="csrf" value="([^"]+)"', page.text)
    assert token
    return session, token.group(1)


def test_post_collection_author_controls(plamenu_api, plamenu_user, cli, marker):
    user = plamenu.User()
    cli.account_add(user)
    collector = plamenu.login(user)
    original = plamenu_api.post_status(marker, visibility="public")
    collection = collector.post(ROOT, title=marker, visibility="public")
    path = ROOT + "/" + collection["id"]
    with pytest.raises(ApiError, match="404"):
        plamenu_api.post(path + "/items", status_id=original["id"])
    collector.post(path + "/items", status_id=original["id"])
    with pytest.raises(ApiError, match="422"):
        collector.post(path + "/items", status_id=original["id"])
    assert plamenu_api.get(path)["total_items"] == 1
    before = collector.post_status(marker + " before", visibility="public")
    after = collector.post_status(marker + " after", visibility="public")
    collector.post(path + "/items", status_id=before["id"])
    collector.patch(path + "/items/" + before["id"], direction="up")
    collector.post(path + "/items", status_id=after["id"])
    session, csrf = _session(plamenu_user)
    endpoint = config.PLAMENU_URL + "/web/post-collections/policy"
    assert (
        session.post(endpoint, data={"policy": "self"}, timeout=10).status_code == 403
    )
    changed = session.post(endpoint, data={"csrf": csrf, "policy": "self"}, timeout=10)
    changed.raise_for_status()

    def order():
        return [item["id"] for item in collector.get(path)["statuses"]]

    assert order() == [before["id"], after["id"]]
    collector.patch(path + "/items/" + before["id"], direction="down")
    assert order() == [after["id"], before["id"]]
    with pytest.raises(ApiError, match="422"):
        collector.patch(path + "/items/" + original["id"], direction="up")
    assert plamenu_api.get_status(original["id"])["id"] == original["id"]
    second = plamenu_api.post_status(marker + " later", visibility="public")
    with pytest.raises(ApiError, match="422"):
        collector.post(path + "/items", status_id=second["id"])


def test_post_collection_forms(plamenu_api, plamenu_user, marker):
    post = plamenu_api.post_status(marker, visibility="public")
    web, token = _session(plamenu_user)
    base = config.PLAMENU_URL
    forms = base + "/web/post-collections"
    payload = {"action": "edit", "title": "<" + marker + ">", "status_id": post["id"]}
    assert web.post(forms, data=payload, timeout=10).status_code == 403
    created = web.post(forms, data={**payload, "csrf": token}, timeout=10)
    assert created.status_code == 200 and "&lt;" + marker + "&gt;" in created.text
    assert post["content"] in created.text
    assert "pc-copy-link" not in created.text
    assert requests.get(created.url, verify=False, timeout=10).status_code == 404
    path = forms + "/" + created.url.split("/")[-1]
    web.post(
        path,
        data={
            "csrf": token,
            "action": "edit",
            "title": marker,
            "visibility": "public",
            "pinned": "on",
        },
        timeout=10,
    ).raise_for_status()
    public = requests.get(created.url, verify=False, timeout=10)
    assert public.status_code == 200 and marker in public.text
    assert f'data-copy-link="{created.url}"' in public.text
    assert 'class="pill-button pc-copy-link"' in public.text
    search = web.get(base + "/search", params={"q": created.url}, timeout=10)
    search.raise_for_status()
    result = re.search(r'<a class="pc-row"[^>]*>(.*?)</a>', search.text, re.DOTALL)
    assert result and marker in result[1] and "@" + plamenu_user.username in result[1]
    profile = web.get(base + "/@" + plamenu_user.username, timeout=10)
    assert 'class="pc-pin"' in profile.text and marker in profile.text
    assert "pc-tools" not in public.text
    web.post(
        path, data={"csrf": token, "action": "delete"}, timeout=10
    ).raise_for_status()
    assert web.get(created.url, timeout=10).status_code == 404
    assert plamenu_api.get_status(post["id"])["id"] == post["id"]
