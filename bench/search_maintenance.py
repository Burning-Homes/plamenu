#!/usr/bin/env python3
"""Rehearse the two search migrations on throwaway S0 copies. See README.md.

Requires psycopg 3, CREATE DATABASE on a loopback test PostgreSQL, and a
quiescent plamenu_s0 snapshot. Never write to or drop the source database.
"""

import argparse
import concurrent.futures
import json
import os
import time
import uuid
from pathlib import Path

import psycopg
from psycopg import sql
from psycopg.conninfo import conninfo_to_dict

MIGRATIONS = Path(__file__).resolve().parents[1] / "crates/db/migrations"
INDEXES = [
    "accounts_search_bio", "account_fields_search", "statuses_search_exact_title",
    "search_transcript", "search_caption_text", "search_card_title",
    "search_server_domains", "search_group_accounts", "saved_searches_owner", "saved_searches_pkey",
]
# Use the same mix before and after, with both short posts and titled articles.
WRITES = {
    "publish": """
        INSERT INTO statuses (id,account_id,content,title,visibility,object_type)
        SELECT %(first)s::bigint+n, %(actor)s,
            'Field recording in the meadow number '||n,
            CASE WHEN n%%5=0 THEN 'Evening news '||n END, 'public',
            CASE WHEN n%%5=0 THEN 'Article' ELSE 'Note' END
        FROM generate_series(1,%(rows)s) n""",
    "edit": """
        UPDATE statuses SET content=content||' with notes',title=title||' revised'
        WHERE id>%(first)s AND (id-%(first)s)%%3=0""",
    "restrict": """
        UPDATE statuses SET visibility='private'
        WHERE id>%(first)s AND (id-%(first)s)%%4=0""",
    "withdraw": """
        UPDATE statuses SET deleted_at=now()
        WHERE id>%(first)s AND (id-%(first)s)%%6=0""",
    "profile": """
        UPDATE accounts SET note='Artist and radio presenter '||id
        WHERE id IN (SELECT id FROM accounts WHERE discoverable IS TRUE
            ORDER BY id DESC LIMIT 500)""",
}


def scalar(db, query, *args):
    return db.execute(query, args or None).fetchone()[0]


def apply(db, path):
    start = time.perf_counter()
    with db.transaction():
        db.execute((MIGRATIONS / path).read_text())
    return round((time.perf_counter() - start) * 1000, 2)


def upgrade(db, observer):
    lsn = scalar(db, "SELECT pg_current_wal_insert_lsn()")
    wait = None
    # Request an ordinary writer's lock as soon as the index builder holds
    # a ShareLock on accounts. The probe performs no actual modification.
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        backend = db.info.backend_pid
        future = pool.submit(apply, db, "0235_search.sql")
        while not future.done():
            if scalar(observer, """SELECT EXISTS(SELECT FROM pg_locks WHERE pid=%s
                    AND relation='accounts'::regclass AND mode='ShareLock' AND granted)""",
                    backend):
                start = time.perf_counter()
                with observer.transaction():
                    observer.execute("LOCK TABLE accounts IN ROW EXCLUSIVE MODE")
                wait = round((time.perf_counter() - start) * 1000, 2)
                break
            time.sleep(.025)
        indexes = future.result()
    saved = apply(db, "0236_saved_searches.sql")
    return {
        "indexes_ms": indexes, "saved_table_ms": saved, "writer_wait_ms": wait,
        "cluster_wal_bytes": int(scalar(db, "SELECT pg_current_wal_insert_lsn()-%s::pg_lsn", lsn)),
        "indexes_bytes": dict(db.execute("""
            SELECT indexrelname,pg_relation_size(indexrelid)
            FROM pg_stat_user_indexes WHERE indexrelname=ANY(%s)""", (INDEXES,))),
    }


def workload(db, count):
    params = {"first": scalar(db, "SELECT max(id) FROM statuses"),
              "actor": scalar(db, "SELECT id FROM accounts WHERE username='bench_sparse' AND domain IS NULL"),
              "rows": count}
    observations = {}
    for name, query in WRITES.items():
        statement = "EXPLAIN (ANALYZE, BUFFERS, WAL, TIMING OFF, FORMAT JSON) " + query
        output = db.execute(statement, params).fetchone()[0][0]
        plan = output["Plan"]
        observations[name] = {
            "rows": plan["Plans"][0]["Actual Rows"], "elapsed_ms": output["Execution Time"],
            "wal_bytes": plan["WAL Bytes"], "wal_fpi": plan["WAL FPI"],
            "blocks_dirtied": plan["Shared Dirtied Blocks"],
        }
    return observations


def run(admin, params, rows, candidate):
    # Ownership is local to this invocation. On CREATE failure there is no DROP.
    name = "plamenu_search_cost_" + uuid.uuid4().hex
    admin.execute(sql.SQL("CREATE DATABASE {} TEMPLATE plamenu_s0").format(sql.Identifier(name)))
    try:
        config = dict(params, dbname=name, autocommit=True)
        with psycopg.connect(**config) as db, psycopg.connect(**config) as observer:
            if scalar(db, "SELECT max(version) FROM _sqlx_migrations") != 234:
                raise ValueError("Expected the pre-search snapshot at migration 0234")
            result = {"build": "candidate" if candidate else "control"}
            if candidate:
                result["upgrade"] = upgrade(db, observer)
            with db.transaction(force_rollback=True):
                workload(db, min(rows, 500))
            result["writes"] = workload(db, rows)
            return result
    finally:
        admin.execute(sql.SQL("DROP DATABASE {}").format(sql.Identifier(name)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--rows", type=int, default=10000)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    params = conninfo_to_dict(os.environ["DATABASE_URL"])
    if params.get("host") not in ("127.0.0.1", "::1") or "hostaddr" in params:
        parser.error("Use a dedicated loopback PostgreSQL test server")
    if min(args.rounds, args.rows) <= 0:
        parser.error("Use positive counts")
    result = {"rows": args.rows, "rounds": args.rounds, "runs": []}
    with psycopg.connect(**params, autocommit=True) as admin:
        if scalar(admin, "SELECT NOT (inet_server_addr() << inet '127.0.0.0/8' OR inet_server_addr()='::1')") and os.getenv("PLAMENU_BENCH_DOCKER") != "1":
            parser.error("For a local database behind a Docker port mapping set PLAMENU_BENCH_DOCKER=1")
        for index in range(args.rounds):
            for candidate in ([False, True] if index % 2 == 0 else [True, False]):
                row = run(admin, params, args.rows, candidate)
                result["runs"].append(dict(row, pair=index))
                args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
