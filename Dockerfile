# syntax=docker/dockerfile:1

FROM rust:1.89-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p etymon-server

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin etymon \
    && mkdir -p /data /etc/etymon \
    && chown -R etymon:etymon /data
COPY --from=build /src/target/release/etymon-server /usr/local/bin/etymon-server
COPY packaging/docker/server.toml /etc/etymon/server.toml
USER etymon
VOLUME ["/data"]
EXPOSE 8443
ENTRYPOINT ["etymon-server"]
CMD ["--config", "/etc/etymon/server.toml"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:8443/healthz || exit 1
