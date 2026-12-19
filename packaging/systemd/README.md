# systemd

Install the binary and the example configuration, then create the service user
and data directory:

```sh
sudo install -m 0755 etymon-server /usr/local/bin/etymon-server
sudo useradd --system --home-dir /var/lib/etymon --shell /usr/sbin/nologin etymon
sudo install -d -o etymon -g etymon /var/lib/etymon /etc/etymon
sudo install -m 0640 -o root -g etymon packaging/systemd/server.toml /etc/etymon/server.toml
sudo install -m 0644 packaging/systemd/etymon-server.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now etymon-server
```

Create the token file before the first push:

```sh
sudo -u etymon etymon-server --config /etc/etymon/server.toml \
  token create --repo demo --name agent --scope read --scope append
```

`server.toml` expects a certificate and key in `/etc/etymon/tls/`. The service
runs with `ProtectSystem=strict`; only `/var/lib/etymon` is writable.
