<!-- etymon-source: guides/hosted-server.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon-server` is the hostable, multi-repository object plane. It speaks the
same CAS object and refs formats as `etymon clone`, `fetch`, `push` and `pull`,
and serves every repository under one data root from one listener. It is
single-node; the local `etyemond` daemon remains the per-repository control
plane.

The full contract is in
[docs/SERVER.md](https://github.com/YoannDev90/etymon/blob/main/docs/SERVER.md).

## Quick start with Docker

The release workflow publishes `ghcr.io/yoanndev90/etymon-server` for amd64 and
arm64. The repository also has a compose file:

```sh
docker compose up --build
```

The default configuration is `packaging/docker/server.toml`: data in `/data`,
plaintext on `0.0.0.0:8443`, and tokens read from `/data/tokens.toml`. Put TLS
in the container or behind a trusted reverse proxy before accepting tokens.

Create a repository and a token inside the container:

```sh
docker compose exec etymon-server \
  etymon-server --config /etc/etymon/server.toml repo create demo
docker compose exec etymon-server \
  etymon-server --config /etc/etymon/server.toml \
  token create --repo demo --name agent --scope read --scope append
```

The token is printed once. Only its BLAKE3 hash is stored.

## Quick start with systemd

Install the binary, the unit and the example configuration:

```sh
sudo install -m 0755 etymon-server /usr/local/bin/etymon-server
sudo useradd --system --home-dir /var/lib/etymon --shell /usr/sbin/nologin etymon
sudo install -d -o etymon -g etymon /var/lib/etymon /etc/etymon
sudo install -m 0640 -o root -g etymon packaging/systemd/server.toml /etc/etymon/server.toml
sudo install -m 0644 packaging/systemd/etymon-server.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now etymon-server
```

The example expects a certificate and key in `/etc/etymon/tls/`. See
[packaging/systemd/README.md](https://github.com/YoannDev90/etymon/blob/main/packaging/systemd/README.md).

## Configure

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
```

`tls_cert` and `tls_key` are both present or both absent. A bearer token is
refused on a plaintext connection. Plaintext is accepted only from a
`trusted_proxies` CIDR when the request carries `X-Forwarded-Proto: https`; the
proxy must strip client-supplied forwarding headers.

`log_format = "json"` writes one JSON object per request. Text logs use
`key=value` fields. `Authorization`, token values and object payloads are never
logged.

## Health and shutdown

```sh
curl -fsS https://etymon.example.com/healthz
curl -fsS https://etymon.example.com/readyz
```

`/healthz` is liveness and `/readyz` checks that the data root is writable. Both
need no token. `SIGTERM` or `SIGINT` stops accepting, lets the current request
finish and exits `0`; a second signal exits immediately with status `130`.

## Client remotes

A repository URL carries the repository name in its base path:

```sh
etymon remote add origin https://etymon.example.com/v1/repos/demo
etymon clone https://etymon.example.com/v1/repos/demo demo
etymon push origin main
etymon pull origin main
```

Bare `host:port` remotes still work. A URL with `https://` uses the system roots
unless `--tls-ca` pins a certificate.

A token is discovered in this order:

1. `ETYMON_TOKEN`;
2. `ETYMON_TOKEN_FILE`, a private file containing only the token;
3. the repository credentials written by `etymon remote login`.

```sh
printf '%s\n' "$TOKEN" | etymon remote login origin
etymon remote logout origin
```

A token file or the credentials file must be mode `0600`. Tokens are never sent
over plaintext and never appear in a URL.

## Current limits

The MVP implements repository isolation, static per-repository scopes, TLS,
proxy trust, health checks, structured logs, URL remotes, token discovery,
quotas, partial-upload sweeping, scheduled GC/repack/backup and Prometheus
metrics. Rate limiting is not implemented; `docs/SERVER.md` describes the
current security boundaries.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
