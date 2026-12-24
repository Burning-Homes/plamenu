"""Web membership approval and private forum delivery assertions."""

import re

import requests

from . import config, plamenu


def web(user):
    session = requests.Session()
    session.verify = False
    res = session.post(
        config.PLAMENU_URL + "/login",
        data={"email": user.email, "password": user.password},
        allow_redirects=False,
    )
    assert res.status_code == 303
    return session


def approve(session, group, account):
    page = session.get(f"{config.PLAMENU_URL}/groups/{group}/requests")
    assert page.ok, page.status_code
    if f'value="{account}"' not in page.text:
        return False
    csrf = re.search(r'name="csrf" value="([^"]+)"', page.text)[1]
    r = session.post(
        f"{config.PLAMENU_URL}/web/groups/{group}/requests/approve",
        data={"csrf": csrf, "account_id": account},
        allow_redirects=False,
    )
    assert r.status_code == 303 and "saved=1" in r.headers["location"], r.headers
    return True


def thread(client, group, marker):
    return next(
        (s for s in client.account_statuses(group) if marker in s["content"]), None
    )


def no_leaks(api, group, post, marker, db):
    assert api.get_status_or_none(post["id"]) is None
    assert not thread(api, group, marker)
    assert not api.home_status_containing(marker)
    assert not api.search(marker, resolve=False, type="statuses")["statuses"]
    assert db.status_id_containing(marker) is None


def fresh(cli):
    user = plamenu.User()
    cli.account_add(user)
    return plamenu.login(user)
