# Self-hosted server

`etymon-server` is the hostable, multi-repository object plane. It serves the
same CAS object and refs formats that `etymon clone`, `fetch`, `push` and `pull`
already use, from one data volume and one HTTP listener.

The server is single-node in this MVP. `etyemond` remains the local
per-repository control daemon; the server does not expose its operation-log,
lease or integration semantics.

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
  backups/              # verified server backups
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

The server reads TOML. Command-line flags override environment variables, which
override the file, which overrides the defaults.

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
gc_interval_seconds = 0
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
| `429` | rate limit exceeded |
| `503` | readiness check failed |
| `507` | repository quota exceeded |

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
file is read at startup and on `SIGHUP`; a malformed reload keeps the previous
table and logs an error.

`etymon-server token create --repo demo --name agent-a --scope read` prints a
new token once and appends its hash to the file.

## Health, readiness and metrics

- `GET /healthz` answers `200` while the process is alive. It requires no token.
- `GET /readyz` answers `200` when the data root is writable, the token file is
  loaded and the configured repositories are inspectable; otherwise `503` with
  the failing component.
- `GET /metrics` exposes Prometheus text. Labels are bounded to repository,
  method, status class and principal name; an object id or a token is never a
  label.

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
etymon-server repo create --data /srv/etymon demo
```

The command creates `repos/demo/.etymon` with the repository header and an empty
object database. The first `etymon push` uploads objects and then replaces the
empty refs document.

## Remote client

```sh
etymon remote add origin https://etymon.example.com/v1/repos/demo
etymon clone https://etymon.example.com/v1/repos/demo demo
etymon push origin main
```

A token is supplied through `ETYMON_TOKEN`, `--token-file` or
`etymon remote login origin`. It is never part of the URL and never appears in
`ps` output.

## Backup and restore

A server backup copies every repository, including `.etymon/refs`, plus the
token file. It verifies a BLAKE3 manifest before it is considered complete.
Restore into a fresh data root and run:

```sh
etymon fsck --recursive
```

on each restored repository, then start the server and check `/readyz`.

## Threat model

The server is an exposed service. The current review covers:

- cross-repository object and refs access;
- path traversal through repository names, object ids and encoded separators;
- symlinks inside the data root;
- token timing, hashing and file permissions;
- request, header and body size limits;
- slow clients;
- reverse-proxy trust and `X-Forwarded-Proto` spoofing;
- rate limits;
- error messages that leak repository existence;
- logs that leak secrets;
- backup and restore permissions.

Each risk has a test in `crates/etymon-server/tests/`. The MVP does not provide
multi-tenant isolation, OIDC, SSH or a web UI.

## Limits

- One object is at most 1 GiB.
- One request body is at most 64 MiB; larger objects use `PATCH`.
- One refs document is at most 1 MiB.
- Repository names are at most 64 bytes.
- The server is Linux-only, like the rest of Etymon.
