#!/usr/bin/env python3
"""Loopback diagnostic for disposable copies of the Plamenu benchmark seed.

Uses only bench_sparse and bench_dense and never follows redirects. The load
profile publishes private text, so it requires --write-fixtures. See README.md.
No response bodies, cookies, submitted text or authorization headers in reports.
"""

import argparse
import concurrent.futures
import gzip
import html
import http.client
import json
import math
import os
import re
import statistics
import threading
import time
import urllib.parse
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

HOST = "search.plamenu.local"
MIX = ["mixed", "suggest", "common", "miss", "filtered", "mixed", "page", "miss",
       "common", "mixed", "suggest", "filtered", "miss", "common", "mixed", "page",
       "suggest", "filtered", "miss", "common"]
# Neither suggestions nor a results cursor existed on the old route. Use
# this separate request mix for same-work comparisons across both builds.
SHARED_MIX = ["mixed", "miss", "common", "filtered", "mixed",
              "miss", "filtered", "mixed", "common", "miss"]
SHARED = {
    "mixed": "/search?q=benchsearch",
    "common": "/search?q=meadow",
    "miss": "/search?q=noresultsxyzqq",
    "filtered": "/search?q=benchsearch+in%3Apublic+-has%3Amedia",
}
EXTRA = {
    "start": "/search",
    "posts": "/search?scope=posts&q=benchsearch",
    "people": "/search?scope=people",
    "groups": "/search?scope=groups",
    "bookmarks": "/search?scope=posts&rule=in%3Abookmarks",
    "one": "/search?scope=posts&q=benchsearch+1",
    "five": "/search?scope=posts&q=benchsearch+%281+OR+2+OR+3+OR+4+OR+5%29",
    "dense": "/search?scope=posts&rule=in%3Afollowing",
    "setting": "/search?scope=settings&q=notification+volume",
    "setting-miss": "/search?scope=settings&q=noresultsxyzqq",
    "suggest": "/web/search/suggestions",
    "server": "/search?scope=servers&q=directory-20.bench.invalid",
    "collections": "/search?scope=collections",
    "events": "/search?scope=events",
    "tags": "/search?scope=tags&q=benchsearch",
    "long": "/search?scope=posts&q=%22bench+benchsearch+corpus+note%22",
    "cyrillic": "/search?scope=settings&q=" + urllib.parse.quote("громкость уведомлений"),
    "letter": "/search?q=m",
    "negative": "/search?scope=posts&rule=-has%3Amedia",
}
# Clock the full page, including time waiting for a free client. Keep the
# service component separate so an overloaded offered rate remains apparent.
clock = time.perf_counter


@dataclass
class Sample:
    task: str
    elapsed: float
    queue: float
    size: int
    status: str
    hits: int


def report(samples):
    groups = defaultdict(list)
    for entry in samples:
        groups[entry.task].append(entry)
    observations = {}
    for task, group in sorted(groups.items()):
        times = sorted(x.elapsed for x in group)
        delayed = sorted(x.queue for x in group)
        n = len(times)
        observations[task] = {
            "n": n, "outcomes": dict(Counter(x.status for x in group)),
            "p50_ms": round(statistics.median(times), 2),
            "p95_ms": round(times[math.ceil(0.95 * n) - 1], 2),
            "max_ms": round(max(times), 2),
            "queue_p95_ms": round(delayed[math.ceil(0.95 * n) - 1], 2),
            "median_bytes": statistics.median(x.size for x in group),
            "median_items": statistics.median(x.hits for x in group),
            "small_sample": n < 1000,
        }
        ok = sorted(x.elapsed for x in group if x.status == "ok")
        if ok:
            observations[task]["ok_p95_ms"] = round(ok[math.ceil(.95 * len(ok)) - 1], 2)
        if n >= 10000:
            observations[task]["p99_ms"] = round(times[math.ceil(.99 * n) - 1], 2)
    return observations


def write_samples(path, runs, groups):
    """Use a compact schema. Rows contain no request or response text."""
    with gzip.open(path, 'wt', encoding='utf-8') as handle:
        for index, (run, data) in enumerate(zip(runs, groups, strict=True)):
            if run["attempts"] != len(data):
                raise ValueError("Run does not match sample count")
            for sample in data:
                row = [index, sample.task, round(sample.elapsed, 4), round(sample.queue, 4),
                       sample.size, sample.status, sample.hits]
                print(json.dumps(row, separators=(',', ':')), file=handle)


def resources(pid, postgres_pid):
    """Linux process CPU/RSS and optional isolated PostgreSQL cgroup v2."""
    stats = {}
    if pid:
        proc = Path("/proc") / str(pid)
        values = (proc / "stat").read_text().split()
        stats["app_cpu_ms"] = (int(values[13]) + int(values[14])) * 1000 / os.sysconf("SC_CLK_TCK")
        stats["app_rss_bytes"] = int((proc / "statm").read_text().split()[1]) * os.sysconf("SC_PAGE_SIZE")
    if postgres_pid:
        group = (Path("/proc") / str(postgres_pid) / "cgroup").read_text().split("::")[1].strip()
        root = Path("/sys/fs/cgroup") / group.lstrip("/")
        if group == "/":
            raise ValueError("Use a dedicated database cgroup for resource measurements")
        cpu = dict(x.split() for x in (root / "cpu.stat").read_text().splitlines())
        stats["pg_cpu_ms"] = int(cpu["usage_usec"]) / 1000
        stats["pg_memory_bytes"] = int((root / "memory.current").read_text())
        for line in (root / "io.stat").read_text().splitlines():
            for field in line.split()[1:]:
                name, value = field.split("=")
                if name in ("rbytes", "wbytes"):
                    stats["pg_" + name] = stats.get("pg_" + name, 0) + int(value)
    return stats


def measure(action, pid, postgres):
    start = resources(pid, postgres)
    peak = {k: v for k, v in start.items() if k in ("app_rss_bytes", "pg_memory_bytes")}
    stopped = threading.Event()

    def sample_memory():
        while not stopped.wait(.25):
            for key, value in resources(pid, postgres).items():
                if key in peak:
                    peak[key] = max(peak[key], value)

    thread = threading.Thread(target=sample_memory)
    if peak:
        thread.start()
    try:
        begin = clock()
        samples = list(action())
        wall = clock() - begin
        end = resources(pid, postgres)
    finally:
        stopped.set()
        if peak:
            thread.join()
    for key in peak:
        peak[key] = max(peak[key], end[key])
    delta = {key: round(value - start.get(key, 0), 3) for key, value in end.items()
             if key not in ("app_rss_bytes", "pg_memory_bytes")}
    return {
        "wall_s": round(wall, 3), "attempts": len(samples),
        "ok_per_s": round(sum(x.status == "ok" for x in samples) / wall, 2),
        "usage": delta, "sampled_peak_bytes": peak,
        "end_bytes": {k: v for k, v in end.items() if k in ("app_rss_bytes", "pg_memory_bytes")},
        "observed": report(samples),
    }, samples


class Local:
    def __init__(self, port, candidate):
        self.port = port
        self.candidate = candidate
        self.clients = threading.local()
        self.paths = dict(SHARED)
        self.paths["home"] = "/"
        self.paths["post"] = "/web/compose"
        self.accounts = {kind: self.login(kind) for kind in ("sparse", "dense")}
        if candidate:
            self.paths.update(EXTRA)
            _, _, body = self.request(self.paths["posts"], self.accounts["sparse"][0])
            found = re.search(rb'href="(/search\?[^"]*cursor=[^"]+)"', body)
            if not found:
                raise RuntimeError("Missing seeded Posts page")
            self.paths["page"] = html.unescape(found[1].decode())

    def request(self, path, cookie="", data=None, multipart=False):
        conn = getattr(self.clients, "conn", None)
        if not conn:
            conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
            self.clients.conn = conn
        headers = {"Host": HOST, "Cookie": cookie, "Accept": "text/html", "Accept-Language": "en-US"}
        body = None
        if data:
            headers["Origin"] = "https://" + HOST
            if multipart:
                boundary = "PlamenuSearchFixture"
                headers["Content-Type"] = "multipart/form-data; boundary=" + boundary
                fields = "".join(f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n'
                                 for key, value in data.items())
                body = (fields + f"--{boundary}--\r\n").encode()
            else:
                headers["Content-Type"] = "application/x-www-form-urlencoded"
                body = urllib.parse.urlencode(data).encode()
        conn.request("POST" if data else "GET", path, body=body, headers=headers)
        response = conn.getresponse()
        return response.status, response.headers, response.read()

    def login(self, persona):
        user = "bench_" + persona
        code, headers, _ = self.request("/login", data={"identifier": user, "password": "bench-password"})
        cookie = next((c.split(";")[0] for c in headers.get_all("set-cookie", [])
                       if c.startswith("__Host-plamenu_session=")), "")
        if code != 303 or not cookie:
            raise RuntimeError(f"Expected benchmark fixture login, received {code}")
        code, _, page = self.request("/search", cookie)
        csrf = re.search(rb'name="csrf" value="([^"]+)"', page)
        if not csrf or user.encode() not in page or code != 200:
            raise RuntimeError("Unexpected session or missing CSRF token")
        return cookie, csrf[1].decode()

    def run(self, task, due=None):
        start = clock()
        cookie, csrf = self.accounts["dense" if task in ("home", "dense", "bookmarks") else "sparse"]
        data = None
        if task == "post":
            data = {"csrf": csrf, "status": f"Search fixture {time.time_ns()}", "visibility": "private"}
        if task == "suggest":
            data = {"csrf": csrf, "q": "notification vol", "scope": "all"}
        try:
            code, headers, body = self.request(self.paths[task], cookie, data, task == "post")
            end = clock()
            hits = body.count(b"data-search-hit=") if self.candidate else body.count(b'id="post-')
            if code == 429:
                reason = "throttled"
            elif task == "post":
                reason = "ok" if code == 303 and headers.get("Location", "").startswith("/@bench_sparse/") else f"write_{code}"
            elif code != 200:
                reason = "http_" + str(code)
            elif b"data-incomplete" in body or b"Some results are unavailable" in body:
                reason = "partial"
            elif b'class="settings__error"' in body:
                reason = "invalid"
            elif not self.correct(task, body, hits):
                reason = "unexpected"
            else:
                reason = "ok"
            size = len(body)
        except (OSError, http.client.HTTPException) as error:
            end = clock()
            self.clients.conn.close()
            self.clients.conn = None
            reason, hits, size = type(error).__name__, 0, 0
        return Sample(task, (end - (due or start)) * 1000, (start - (due or start)) * 1000,
                      size, reason, hits)

    def correct(self, task, body, hits):
        if task in ("suggest", "setting", "cyrillic"):
            return b"#setting-notification-volume" in body
        if task == "home":
            return b"bench_dense" in body
        if task in ("miss", "setting-miss"):
            return hits == 0 and b"No results" in body
        if task == "start":
            return hits == 0 and b"data-search-page" in body
        if task in ("one", "five"):
            return hits == (1 if task == "one" else 5) and b"corpus" in body
        if task == "server":
            return hits == 1 and b"directory-20.bench.invalid" in body
        if task == "mixed":
            return (b"bench-search.invalid" in body and b"/tags/benchsearch0" in body
                    and b"corpus note" in body and (3 <= hits <= 12 if self.candidate else hits == 20))
        if task in ("common", "letter"):
            return (1 <= hits <= 12 if self.candidate else hits == 20)
        return hits == 20

    def load(self, searchers, rate, seconds, mix):
        # Use fixed independent Home and write streams. Their offered rates
        # stay identical across pairs. Each additional client offers 'rate'
        # search requests/s. Preserve scheduling lag even after saturation.
        events = []
        for task, hz in [("home", 2), ("post", 1), ("search", searchers * rate)]:
            for i in range(int(seconds * hz)):
                item = mix[i % len(mix)] if task == "search" else task
                events.append(((i + .5) / hz, task, item))
        with concurrent.futures.ThreadPoolExecutor(2) as main, \
             concurrent.futures.ThreadPoolExecutor(max(1, searchers)) as extra:
            epoch = clock()
            pending = []
            for offset, stream, item in sorted(events):
                due = epoch + offset
                time.sleep(max(0, due - clock()))
                pending.append((extra if stream == "search" else main).submit(self.run, item, due))
            return [job.result() for job in pending]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--control-port", type=int)
    parser.add_argument("--control-pid", type=int)
    parser.add_argument("--candidate-port", type=int, required=True)
    parser.add_argument("--candidate-pid", type=int)
    parser.add_argument("--postgres-pid", type=int)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--samples", type=int, default=30)
    parser.add_argument("--cases", help="Select named serial tasks, comma-separated")
    parser.add_argument("--load", help="Comma-separated additional client counts e.g. 1,4,8,16,1")
    parser.add_argument("--shared-load", action="store_true",
                        help="Write on both disposable clones and offer identical searches to both versions")
    parser.add_argument("--write-fixtures", action="store_true")
    parser.add_argument("--rate", type=float, default=1)
    parser.add_argument("--seconds", type=int, default=20)
    parser.add_argument("--samples-output", type=Path, help="Optional gzip JSONL of anonymous per-run samples")
    parser.add_argument("--output", type=Path, required=True)
    options = parser.parse_args()
    if options.shared_load and (not options.load or not options.control_port):
        parser.error("--shared-load requires both disposable clones and --load")
    if options.load and (not options.write_fixtures or options.cases
                         or (options.control_port and not options.shared_load)):
        parser.error("Use --load only against disposable clones with --write-fixtures")
    if options.control_port == options.candidate_port:
        parser.error("Use separate loopback ports for the two versions")
    if min(options.rounds, options.samples, options.rate, options.seconds) <= 0:
        parser.error("Counts, durations and rates must be positive")
    if options.samples_output and options.samples_output.resolve() == options.output.resolve():
        parser.error("Use separate files for the summary and individual samples")
    hosts = {"candidate": (Local(options.candidate_port, True), options.candidate_pid)}
    if options.control_port:
        hosts["control"] = (Local(options.control_port, False), options.control_pid)
    result = {"rounds": options.rounds, "warm": {}, "runs": [], "combined": {}}
    selected = options.cases.split(",") if options.cases else []
    if selected and (set(selected) - set(SHARED) - set(EXTRA) - {"page"}):
        parser.error("Unknown serial test case")

    def tasks(site):
        available = list(SHARED) + (list(EXTRA) + ["page"] if site.candidate else [])
        return [name for name in available if not selected or name in selected]
    raw = defaultdict(list)
    groups = []
    if options.load:
        mix = SHARED_MIX if options.shared_load else MIX
        result.update(seconds=options.seconds, rate=options.rate, home_rate=2, post_rate=1, mix=mix)
        for index, count in enumerate(map(int, options.load.split(","))):
            if count <= 0:
                parser.error("Client counts must be positive")
            for pair in range(options.rounds):
                order = list(hosts)
                if (pair + index) % 2 == 0:
                    order.reverse()
                for name in order:
                    site, pid = hosts[name]
                    for n in ([0, count] if (pair + index) % 2 == 0 else [count, 0]):
                        row, data = measure(lambda: site.load(n, options.rate, options.seconds, mix),
                                            pid, options.postgres_pid)
                        groups.append(data)
                        key = f"{index}.{n}"
                        raw[f"{name}.{key}" if options.shared_load else key].extend(data)
                        result["runs"].append(dict(row, step=index, pair=pair, build=name, searchers=n))
    else:
        result.update(samples=options.samples)
        for name, (site, _) in hosts.items():
            result["warm"][name] = report(site.run(case) for case in tasks(site))
        for pair in range(options.rounds):
            for name in (list(hosts) if pair % 2 else list(hosts)[::-1]):
                site, pid = hosts[name]
                for task in tasks(site):
                    row, data = measure(lambda: (site.run(task) for _ in range(options.samples)), pid, options.postgres_pid)
                    groups.append(data)
                    raw[name].extend(data)
                    result["runs"].append(dict(row, pair=pair, build=name, case=task))
    result["combined"] = {name: report(data) for name, data in raw.items()}
    if options.samples_output:
        write_samples(options.samples_output, result["runs"], groups)
    options.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    bad_warm = any(set(row["outcomes"]) != {"ok"}
                   for group in result["warm"].values() for row in group.values())
    if bad_warm or any(x.status != "ok" for data in raw.values() for x in data):
        raise SystemExit("Non-successful requests included in the report")


if __name__ == "__main__":
    main()
