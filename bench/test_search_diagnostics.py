"""Search diagnostics must reject empty successes and retain overload evidence."""

import gzip
import importlib.util
import json
import sys
from collections import Counter
from pathlib import Path

import pytest

SPEC = importlib.util.spec_from_file_location("search_http", Path(__file__).with_name("search_http.py"))
search = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = search
SPEC.loader.exec_module(search)


def test_mixture_and_percentiles_include_failures():
    assert set(search.SHARED_MIX) == set(search.SHARED)
    assert Counter(search.SHARED_MIX) == {"mixed": 3, "miss": 3, "common": 2, "filtered": 2}
    counts = Counter(search.MIX)
    assert sum(counts.values()) == 20
    assert counts["mixed"] + counts["miss"] == 8
    assert counts["common"] == 4 and counts["filtered"] == counts["suggest"] == 3
    assert counts["page"] == 2
    rows = [search.Sample("mixed", i, 1, 100, "ok", 5) for i in range(1, 19)]
    rows.extend([search.Sample("mixed", 30, 5, 25, "partial", 1),
                 search.Sample("mixed", 40, 9, 0, "throttled", 0)])
    value = search.report(rows)["mixed"]
    assert value["n"] == 20 and value["outcomes"] == {"ok": 18, "partial": 1, "throttled": 1}
    assert value["p95_ms"] == 30 and value["ok_p95_ms"] == 18
    assert value["queue_p95_ms"] == 5 and value["max_ms"] == 40
    assert value["small_sample"] and "p99_ms" not in value
    assert search.report(rows * 500)["mixed"]["p99_ms"] == 40


def test_mixed_requires_three_arms_and_a_bounded_preview():
    client = object.__new__(search.Local)
    client.candidate = True
    triple = b"bench-search.invalid /tags/benchsearch0 corpus note"
    assert client.correct("mixed", triple, 9)
    assert not client.correct("mixed", triple, 13)
    assert not client.correct("mixed", b"bench-search.invalid corpus note", 9)
    assert not client.correct("setting", b"settings", 1)
    assert not client.correct("miss", b"", 0)
    assert not client.correct("filtered", b"", 0)


@pytest.mark.parametrize("flags", [
    ["--load", "1"],
    ["--shared-load", "--load", "1", "--write-fixtures"],
    ["--shared-load", "--control-port", "8080", "--write-fixtures"],
    ["--shared-load", "--control-port", "8090", "--write-fixtures", "--load", "1"],
    ["--shared-load", "--control-port", "8080", "--load", "1"],
    ["--load", "1", "--write-fixtures", "--control-port", "8080"],
    ["--load", "1", "--write-fixtures", "--cases", "miss"],
    ["--rounds", "0"],
])
def test_invalid_load_is_rejected_before_login(monkeypatch, flags):
    monkeypatch.setattr(sys, "argv", [
        "search_http.py", "--candidate-port", "8090", "--output", "unused", *flags,
    ])
    monkeypatch.setattr(search.Local, "login", lambda *_: pytest.fail("unexpected login"))
    with pytest.raises(SystemExit) as result:
        search.main()
    assert result.value.code == 2


def test_raw_timings_preserve_order_and_failures(tmp_path):
    data = [[search.Sample("mixed", 20, 2, 75, "ok", 5)],
            [search.Sample("home", 45.25, 1, 12, "partial", 0)]]
    path = tmp_path / "samples.jsonl.gz"
    search.write_samples(path, [{"attempts": 1}, {"attempts": 1}], data)
    with gzip.open(path, "rt", encoding="utf-8") as handle:
        assert [json.loads(s) for s in handle] == [
            [0, "mixed", 20, 2, 75, "ok", 5],
            [1, "home", 45.25, 1, 12, "partial", 0],
        ]
    with pytest.raises(ValueError):
        search.write_samples(path, [{"attempts": 1}], data)


def test_shared_load_pairs_the_same_streams_and_keeps_separate_results(tmp_path, monkeypatch):
    output = tmp_path / "measurements.json"
    monkeypatch.setattr(sys, "argv", [
        "search_http.py", "--candidate-port", "8090", "--control-port", "8091",
        "--write-fixtures", "--shared-load", "--load", "2", "--rounds", "2",
        "--seconds", "10", "--output", str(output),
    ])

    class Loopback:
        def __init__(self, port, candidate):
            assert candidate == (port == 8090)

        def load(self, clients, rate, seconds, mix):
            assert mix == search.SHARED_MIX
            assert seconds == 10 and rate == 1
            return [search.Sample("home", 2, 0, 100, "ok", 0)] + [
                search.Sample(task, 1, 0, 100, "ok", 1) for task in mix * clients
            ]

    monkeypatch.setattr(search, "Local", Loopback)
    search.main()
    result = json.loads(output.read_text())
    assert [r["build"] for r in result["runs"]] == ["control"] * 2 + ["candidate"] * 4 + ["control"] * 2
    assert [r["searchers"] for r in result["runs"]] == [0, 2, 0, 2, 2, 0, 2, 0]
    for build in ("control", "candidate"):
        assert set(result["combined"][build+".0.0"]) == {"home"}
        assert result["combined"][build+".0.2"]["mixed"]["n"] == 12
