# Docker

The root `Dockerfile` builds the server in a Rust 1.89 image and copies only the
binary into a Debian slim runtime. The container runs as uid 10001 and owns
`/data`.

```sh
docker build -t etymon-server .
docker run --rm -p 8443:8443 -v etymon-data:/data etymon-server
```

The default `server.toml` in this directory is mounted at
`/etc/etymon/server.toml`. It uses plaintext on `0.0.0.0:8443`; mount TLS
certificates or put a trusted reverse proxy in front before accepting bearer
tokens. The healthcheck is `curl --fail http://127.0.0.1:8443/healthz`.

The release workflow publishes `ghcr.io/yoanndev90/etymon-server` for amd64 and
arm64.
