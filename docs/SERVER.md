# Self-hosted server

`etymon-server` is the hostable, multi-repository object plane. It serves the
same CAS object and refs formats that `etymon clone`, `fetch`, `push` and `pull`
already use, from one data volume and one HTTP listener.

The server is single-node in this MVP. `etyemond` remains the local
per-repository control daemon; the server does not expose its operation-log,
lease or integration semantics.

## Status

Implemented: multiple repositories under one data root, static per-repository
tokens, TLS and trusted-proxy transport, health and readiness, structured
request logs, graceful shutdown, URL remotes, token discovery, Docker and
systemd packaging, end-to-end push/clone/pull tests, per-repository quotas,
partial-upload sweeping (#59), scheduled GC, repack and verified snapshots
(#60), Prometheus metrics (#61), and the security review (#62).

Rate limiting is the one advertised status code still not enforced; see Limits.

## Data layout

```text
<data>/
  tokens.toml
  repos/
    <repo>/
      .etymon/
        objects/        # the CAS object database
        refs            # the canonical refs document
        repo            # repository header
  backups/              # verified snapshots, <repo>/<timestamp>/
```

A repository is a directory directly under `repos/`. The name is one path
segment:

- lowercase ASCII letters, digits, `.`, `_` and `-`;
- at most 64 bytes;
- it may not start with `.` or `-`;
- it may not contain `..`, `/`, `\`, whitespace or a control character.

The name is validated before any filesystem lookup. A request never reaches a
path outside `repos/`.

## Configuration

The server reads one TOML file passed with `--config`; environment variables are
not used for server settings.

```toml
[server]
data = "/srv/etymon"
listen = "0.0.0.0:8443"
tls_cert = "/etc/etymon/tls/fullchain.pem"
tls_key = "/etc/etymon/tls/privkey.pem"
tokens = "/srv/etymon/tokens.toml"
public_url = "https://etymon.example.com"
trusted_proxies = ["127.0.0.1/32", "10.0.0.0/8"]
log_format = "json" # or "text"

[quotas]
max_repo_bytes = 0          # 0 is unlimited
max_repo_objects = 0
partial_max_age_seconds = 3600
partial_max_bytes = 0
partial_max_count = 0

[maintenance]
enabled = false
gc_interval_seconds = 0       # 0 disables this task
repack_interval_seconds = 0
backup_interval_seconds = 0
backup_keep = 7
```

`tls_cert` and `tls_key` are either both present or both absent. A bearer token
is refused on a plaintext connection. Plaintext is accepted only from a
`trusted_proxies` CIDR when the request carries `X-Forwarded-Proto: https`; the
proxy must strip any client-supplied forwarding header. A request from an
untrusted address that carries the header is still plaintext.

The default listen address is `127.0.0.1:8443`. The default token path is
`<data>/tokens.toml`.

## Routes

```text
GET|HEAD|PUT|PATCH|POST /v1/repos/<repo>/objects/<oid>
GET|PUT                  /v1/repos/<repo>/refs
GET                      /healthz
GET                      /readyz
GET                      /metrics
```

The object and refs routes keep the exact CAS semantics in `docs/CAS.md`:
`ETag`, `Range`, `Content-Range`, `X-Total`, `X-Partial-Length`,
`X-Received` and `X-Expected-Offset`. A `PUT /refs` requires a matching
`If-Match`; a stale document answers `409`.

### Status codes

| status | meaning |
| --- | --- |
| `200` | read succeeded |
| `201` | object or refs write succeeded |
| `202` | partial upload accepted |
| `204` | no content where the route allows it |
| `304` | `If-None-Match` matched |
| `400` | malformed target, name, id or body |
| `401` | missing or invalid token |
| `403` | valid token without the required scope |
| `404` | unknown repository, object or route |
| `405` | method not allowed on the route |
| `409` | stale refs precondition or wrong upload offset |
| `413` | object or request body too large |
| `416` | range not satisfiable |
| `422` | object bytes are not canonical |
| `429` | rate limit exceeded (reserved, not enforced) |
| `503` | readiness check failed |
| `507` | repository or partial-upload quota exceeded |

Errors have a short plain-text body and `Cache-Control: no-store`. They never
include a token or a token hash.

## Authentication

`tokens.toml` stores only hashes:

```toml
[[token]]
name = "agent-a"
hash = "blake3:<64 hex characters>"
repos = ["demo"]
scopes = ["read", "append"]
```

- `read` allows `GET` and `HEAD`.
- `append` allows `PUT`, `PATCH` and `POST`.
- `admin` is accepted for every operation.
- A token is bound to the listed repositories. A token for `demo` is refused
  for `other` even when its hash matches.

`Authorization: Bearer <token>` is the only accepted form. The server hashes the
presented token with BLAKE3 and compares the hash in constant time. The token
file is read at startup; restart the server after changing it.

`etymon-server token create --repo demo --name agent-a --scope read` prints a
new token once and appends its hash to the file.

## Quotas and partial uploads

A write that would exceed `max_repo_bytes` or `max_repo_objects` is refused with
`507` before the object is stored. The byte check uses the declared object size
and the store's durable counter; the object check reads the current object
count. A chunked upload is checked against the final total in `Content-Range` or
`X-Total`.

`partial_max_bytes` and `partial_max_count` bound interrupted uploads per
repository. The server prunes abandoned partials every 60 seconds: it removes
anything older than `partial_max_age_seconds`, then the oldest uploads until the
byte and count limits hold. `0` disables that limit. Pruning runs only for
repositories the process has opened.

## Maintenance

`[maintenance].enabled` starts one background thread. Each task has its own
interval; `0` disables it. A failing repository is logged and the next one is
tried.

- **GC** takes the exclusive collection guard and the log writer, collects the
  current roots, and removes unreachable objects.
- **Repack** takes the same guard and rewrites every object with the current
  format and dictionary.
- **Backup** takes the shared collection guard and copies the durable state into
  `backups/<repo>/<timestamp>/data`, then writes a
  `etymon-server-backup: 1` manifest with one BLAKE3 digest per file. The
  snapshot directory is mode `0700` and its files are `0600`.
  `backup_keep` keeps the newest snapshots; `0` keeps all.

A backup is a valid prefix of a live repository, not an instant. To restore,
stop the server, copy `data/` back into a fresh `repos/<repo>/.etymon`, and run
`etymon fsck` before restarting.

## Health, readiness and metrics

Metrics are `etymon_server_requests_total`, `etymon_server_response_bytes_total`
and `etymon_server_request_duration_seconds_{sum,count}`.

- `GET /healthz` answers `200` while the process is alive. It requires no token.
- `GET /readyz` answers `200` when the data root is writable; otherwise `503`.
- `GET /metrics` exposes Prometheus counters and duration summaries. Labels are
  method, route, repository, principal and status class (`2xx`, `4xx`, ...); an
  object id, request id or token is never a label. Requests to `/metrics` itself
  are counted after the response is rendered.

## Logs

One structured line per request. `log_format = "text"` renders a human line;
`log_format = "json"` renders one JSON object per line. Fields are time (Unix milliseconds), request id, method, route,
repository, principal name, status, bytes and duration. `Authorization`, token
values, token hashes and object payloads are never logged.

## Shutdown

`SIGTERM` or `SIGINT` stops accepting new connections, lets the current request
finish, flushes logs and exits `0`. A second signal exits immediately with
status `130`. An in-flight upload either completes or leaves a resumable
partial file.

## Deployment

The release includes a Docker image and a systemd unit. Both use one data volume
and the same `server.toml`.

### Docker

The release workflow publishes `ghcr.io/yoanndev90/etymon-server` for amd64 and
arm64. Build the same image locally with:

```sh
docker build -t etymon-server .
```

The root `docker-compose.yml` runs one container with an `etymon-data` volume and
the example configuration in `packaging/docker/server.toml`:

```sh
docker compose up --build
```

A direct run mounts the configuration and a token file:

```sh
docker run --rm -p 8443:8443 \
  -v etymon-data:/data \
  -v /etc/etymon:/etc/etymon:ro \
  ghcr.io/yoanndev90/etymon-server:latest \
  --config /etc/etymon/server.toml
```

The image runs as uid 10001, owns `/data`, and uses `curl --fail
http://127.0.0.1:8443/healthz` as its healthcheck. The container configuration
uses plaintext on `0.0.0.0:8443`; put TLS in the container or configure a trusted
reverse proxy before accepting tokens.

### systemd

`packaging/systemd/etymon-server.service` is the unit;
`packaging/systemd/server.toml` is the matching configuration. The install
commands are in `packaging/systemd/README.md`. The data directory is
`/var/lib/etymon`; the example configuration is `/etc/etymon/server.toml`.

## Repository creation

An operator creates an empty repository before the first push:

```sh
etymon-server --config /etc/etymon/server.toml repo create demo
```

The command creates `repos/demo/.etymon` with the repository header and an empty
object database. The first `etymon push` uploads objects and then replaces the
empty refs document.

## Remote client

```sh
etymon remote add origin https://etymon.example.com/v1/repos/demo
etymon remote login origin            # reads the token on stdin
etymon clone https://etymon.example.com/v1/repos/demo demo
etymon push origin main
```

A token is discovered in this order: `ETYMON_TOKEN`, `ETYMON_TOKEN_FILE`, then
the repository credentials written by `etymon remote login` (or `--token-file`
on that command). A token file and the credentials file must be mode `0600`.
The token is never part of the URL and never appears in `ps` output.

## Backup and restore

The maintenance backup copies each repository's durable `.etymon` state,
including `refs`, objects, dictionaries and the log, and writes a BLAKE3
manifest. It does not copy the token file or caches. Restore manually as
described under Maintenance, then run `etymon fsck` on each repository.

## Threat model

The server is an exposed service. Tests cover cross-repository isolation,
repository-name traversal and encoded separators, a symlinked repository that
points outside the data root, token scopes, plaintext token refusal,
trusted-proxy spoofing, header size, object body size, log fields that exclude
tokens, and private backup permissions.

The MVP still has no rate limiter (`429` is reserved), no multi-tenant
isolation, no OIDC, no SSH and no web UI. A slow client is bounded by a 30-second
read and write timeout. Run it behind a proxy that enforces request limits and
TLS if it is exposed beyond a trusted network.

## Limits

- One object is at most 1 GiB.
- One refs document is at most 1 MiB.
- Repository names are at most 64 bytes.
- The server is Linux-only, like the rest of Etymon.
- Request body and partial-upload limits are part of #59; until then use `PATCH`
  for large objects.
