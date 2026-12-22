# Monitor the server

Monitor public HTTPS readiness, resource use, delivery queues, and backups.

## Probes

- `GET /health` is liveness: the process answers.
- `GET /ready` checks PostgreSQL and worker-supervisor health. Use it for
  external uptime alerts, container health, and traffic admission.

Probe `/ready` through the public HTTPS origin so DNS, Caddy, TLS, the backend,
and PostgreSQL are all exercised. Also retain a local probe to distinguish edge
failure from application failure.

## Staff checks

The staff dashboard and `GET /api/v2/admin/server_checks` show checks
allowed by the viewer's role. The API requires `admin:read` and dashboard
access. Results include the check time. Workers are checked on demand and
other successful probe runs can be cached for five minutes.

| Key | What to check if pending | Additional permission |
| --- | --- | --- |
| `database_schema` | Compare applied migration versions and checksums with the running binary. | View DevOps |
| `workers` | Look for restart loops in supervisor logs. | View DevOps |
| `media_storage` | Check directory existence and permissions. Test actual uploads and private media access separately. | View DevOps |
| `delivery_queue` | Review jobs overdue by five minutes and worker capacity. | Manage federation |
| `rules` | Publish the server rules. | Manage rules |

To mark a recommendation as ignored, set the top-level TOML option
`ignored_server_checks = ["rules"]`. The check still runs and reports its
status. Clients see `ignored: true` and category `ignored`. A check with
status `error` could not finish. Investigate the server logs.

## Alert on

- sustained `/ready` failure or elevated HTTP 5xx responses;
- repeated service/container restarts or worker crash messages;
- PostgreSQL connection exhaustion, slow queries, and database storage;
- media and temporary-transcode free space;
- outbound delivery queue age, due work, and large per-host backlogs;
- repeated media-cleanup failures, deferred deletions and retained storage debt;
- repeated `video delivery analytics batch dropped` warnings if creators have
  opted in; analytics failures must not stop playback and can undercount totals;
- mail queue failure when account recovery depends on e-mail;
- backup age and the last successful restore rehearsal;
- certificate expiry and DNS changes for both the social and Webxdc hosts.

## Logs and queue inspection

Plamenu writes structured text to stdout and stderr. Set `RUST_LOG` in the
deployment environment to adjust filtering; avoid debug logging indefinitely
on a busy server because URLs and operational context can be sensitive.

On the binary deployment, follow logs with `journalctl -u plamenu -f`. Compose
uses `docker compose … logs -f plamenu`; Incus uses
`incus console plamenu --show-log`. Use the equivalent facility for another
runtime.

Inspect outbound work without changing it:

```bash
sudo -u plamenu plamenu --config /etc/plamenu/plamenu.toml \
  federation queue inspect
sudo -u plamenu plamenu --config /etc/plamenu/plamenu.toml \
  federation reachability
```

The [queue guide](../QUEUES.md) explains retry, leasing, host fairness, and the
few operations with different guarantees.

## Capacity signals

No general minimum hardware requirement has been established. Measure CPU,
memory, database growth, and media storage under the workload you expect.
Video processing and account archives also need temporary space. Keep room
for a restore and alert before storage is exhausted.

[Creator delivery analytics](../members/channels.md) offers optional bounded
UTC body-byte/response aggregates. It records no viewer identities and does
not measure P2P bytes, unique views or confirmed wire transfer. Use process,
network and database resource measurements for capacity planning instead of
treating these best-effort counters as a billing or performance ledger.

The [native video scale drill](../VIDEO_SCALE_VERIFICATION.md) defines an
explicit sustained mixed-delivery workload and budgets before measurement.
Its local HTTP-body/range and process measurements are not decoded browser
startup/seek/rebuffer, P2P savings, whole-machine load or a production sizing
guarantee. Reproduce the relevant workload on your own failure domains.

Increase the default database pool only after observing pool waits and checking
PostgreSQL memory and connection headroom. CPU saturation in password hashing
or media processing is not fixed by adding database connections.
