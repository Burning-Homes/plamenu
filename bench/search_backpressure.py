#!/usr/bin/env python3
"""Exercise timeout, disconnect and recovery against the disposable HTTP seed.

No query text, identifiers or credentials are written to the result file.
Only run this on the isolated candidate, with no other measurements active.
"""

import argparse
import concurrent.futures
import http.client
import json
import os
import time
from pathlib import Path

import psycopg
from psycopg.conninfo import conninfo_to_dict

from search_http import HOST, Local, report


def blocked(observer, blocker):
    return observer.execute(
        "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() "
        "AND state='active' AND %s=ANY(pg_blocking_pids(pid)) "
        "AND query LIKE 'WITH args_base%%'", (blocker,)).fetchone()[0]


def wait_for(observer, blocker, count, seconds):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if blocked(observer, blocker) == count:
            return True
        time.sleep(.01)
    return False


def disconnect(site, db, observer):
    connection = http.client.HTTPConnection("127.0.0.1", site.port, timeout=5)
    try:
        with db.transaction(force_rollback=True):
            # The lock opens a reproducible gap between issuing a read and
            # receiving a response. The concurrent search writes no data.
            db.execute("LOCK TABLE video_captions IN ACCESS EXCLUSIVE MODE")
            connection.request("GET", site.paths["miss"], headers={
                "Host": HOST, "Cookie": site.accounts["sparse"][0],
            })
            seen = wait_for(observer, db.info.backend_pid, 1, .95)
            connection.close()
            begin = time.monotonic()
            released = wait_for(observer, db.info.backend_pid, 0, 3)
            duration = round(1000 * (time.monotonic() - begin), 2)
    finally:
        connection.close()
    again = site.run("posts")
    return {"observed": seen, "drained": released, "post_close_ms": duration,
            "recovery": report([again]), "passed": seen and released and again.status == "ok"}


def pressure(site, db, observer, readers):
    with concurrent.futures.ThreadPoolExecutor(readers) as workers:
        with db.transaction(force_rollback=True):
            db.execute("LOCK TABLE video_captions IN ACCESS EXCLUSIVE MODE")
            pending = [workers.submit(site.run, "miss") for _ in range(readers)]
            all_waiting = wait_for(observer, db.info.backend_pid, readers, .95)
            settings = site.run("setting")
            queued = site.run("posts")
            samples = [future.result(timeout=6) for future in pending]
    recovered = [site.run(kind) for kind in ("posts", "mixed", "suggest", "home")]
    ok = (all_waiting and settings.status == "ok" and queued.status == "partial"
          and all(r.status == "partial" for r in samples)
          and all(r.status == "ok" for r in recovered))
    return {"observed": all_waiting, "independent": report([settings]),
            "queued": report([queued]), "admitted": report(samples),
            "recovery": report(recovered), "passed": ok}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate-port", type=int, required=True)
    parser.add_argument("--readers", type=int, default=5, help="Configured search permits")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--lock-fixtures", action="store_true")
    options = parser.parse_args()
    params = conninfo_to_dict(os.environ["DATABASE_URL"])
    if (not options.lock_fixtures or options.readers not in range(1, 7) or options.rounds < 1
            or params.get("host") not in ("127.0.0.1", "::1") or "hostaddr" in params
            or params.get("dbname") != "plamenu_search_candidate"):
        parser.error("Requires a disposable candidate clone on loopback and --lock-fixtures")
    output = {"readers": options.readers, "disconnect": [], "pressure": []}
    with psycopg.connect(**params, autocommit=True) as db, psycopg.connect(**params, autocommit=True) as observer:
        marker = db.execute("SELECT value FROM bench_seed WHERE key='version'").fetchone()
        if marker != ("10",):
            parser.error("Expected benchmark seed 10")
        db.execute("SET lock_timeout='2s'; SET idle_in_transaction_session_timeout='6s'")
        site = Local(options.candidate_port, True)
        # Lock only a relation read during the retrieval stage. The statuses
        # table also participates in shared session and notification reads.
        site.paths["miss"] = "/search?scope=posts&rule=field%3Atranscript&q=noresultsxyzqq"
        if site.run("miss").status != "ok":
            raise RuntimeError("Expected a complete transcript miss before applying the lock")
        for index in range(options.rounds):
            for key in (["disconnect", "pressure"] if index % 2 == 0 else ["pressure", "disconnect"]):
                row = (disconnect(site, db, observer) if key == "disconnect"
                       else pressure(site, db, observer, options.readers))
                output[key].append(row)
                options.output.write_text(json.dumps(output, indent=2) + "\n")
    if not all(row["passed"] for key in ("disconnect", "pressure") for row in output[key]):
        raise SystemExit("Unexpected response during the pressure test")


if __name__ == "__main__":
    main()
