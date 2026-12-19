#!/usr/bin/env bash
# Install etymon, etyemond and etymon-server from a GitHub release, then optionally install a
# systemd timer that runs `etymon update --quiet` once a day.
set -euo pipefail

repository="${ETYMON_REPOSITORY:-YoannDev90/etymon}"
version="${ETYMON_VERSION:-}"
install_dir="${ETYMON_INSTALL_DIR:-}"
auto_update=0
quiet=0

usage() {
    cat <<'EOF'
Usage: install.sh [options]

Options:
  --version TAG       Install a specific release, such as v0.4.0 or 0.4.0.
  --dir DIR           Install the binaries into DIR.
  --auto-update       Install and enable a daily systemd update timer.
  --no-auto-update    Do not install a timer (the default).
  --quiet             Print less.
  -h, --help          Show this help.

Environment:
  ETYMON_VERSION       Same as --version.
  ETYMON_INSTALL_DIR   Same as --dir.
  ETYMON_REPOSITORY    GitHub repository, default YoannDev90/etymon.
  ETYMON_GITHUB_TOKEN  Token for the GitHub API, or GITHUB_TOKEN.
EOF
}

die() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

while (($#)); do
    case "$1" in
        --version)
            [[ $# -ge 2 ]] || die "--version needs a value"
            version="$2"
            shift 2
            ;;
        --version=*)
            version="${1#*=}"
            shift
            ;;
        --dir)
            [[ $# -ge 2 ]] || die "--dir needs a value"
            install_dir="$2"
            shift 2
            ;;
        --dir=*)
            install_dir="${1#*=}"
            shift
            ;;
        --auto-update)
            auto_update=1
            shift
            ;;
        --no-auto-update)
            auto_update=0
            shift
            ;;
        --quiet | -q)
            quiet=1
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "unknown option: $1"
            ;;
    esac
done

[[ "$(uname -s)" == Linux ]] || die "etymon releases are Linux-only"

case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "no release archive for $(uname -m)" ;;
esac

if [[ -z "$install_dir" ]]; then
    if [[ "$(id -u)" -eq 0 ]]; then
        install_dir=/usr/local/bin
    else
        [[ -n "${HOME:-}" ]] || die "HOME is not set; use --dir"
        install_dir="${HOME}/.local/bin"
    fi
fi

if command -v curl >/dev/null 2>&1; then
    download() {
        curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"
    }
    api() {
        local args=(-fsSL --retry 3 --connect-timeout 15)
        if [[ -n "${ETYMON_GITHUB_TOKEN:-${GITHUB_TOKEN:-}}" ]]; then
            args+=(-H "Authorization: Bearer ${ETYMON_GITHUB_TOKEN:-${GITHUB_TOKEN:-}}")
        fi
        curl "${args[@]}" -H "Accept: application/vnd.github+json" "$1"
    }
elif command -v wget >/dev/null 2>&1; then
    download() {
        wget -q --timeout=30 -O "$2" "$1"
    }
    api() {
        local args=(-q --timeout=30 -O -)
        if [[ -n "${ETYMON_GITHUB_TOKEN:-${GITHUB_TOKEN:-}}" ]]; then
            args+=(--header "Authorization: Bearer ${ETYMON_GITHUB_TOKEN:-${GITHUB_TOKEN:-}}")
        fi
        wget "${args[@]}" --header "Accept: application/vnd.github+json" "$1"
    }
else
    die "curl or wget is required"
fi

if [[ -n "$version" ]]; then
    case "$version" in
        v*) tag="$version" ;;
        *) tag="v${version}" ;;
    esac
else
    release_json="$(api "https://api.github.com/repos/${repository}/releases/latest")" ||
        die "cannot read the latest release"
    tag="$(printf '%s\n' "$release_json" |
        sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p;t done;d;:done q')"
    [[ -n "$tag" ]] || die "the latest release has no tag"
fi

[[ "$tag" =~ ^v[0-9A-Za-z._-]+$ ]] || die "invalid release tag: $tag"

stage="etymon-${tag}-linux-${arch}"
base="https://github.com/${repository}/releases/download/${tag}"
temporary="$(mktemp -d)"
trap 'rm -rf "$temporary"' EXIT

[[ $quiet -eq 1 ]] || printf 'Downloading %s...\n' "$stage"
download "${base}/${stage}.tar.gz" "${temporary}/${stage}.tar.gz" ||
    die "cannot download the archive"
download "${base}/${stage}.tar.gz.sha256" "${temporary}/${stage}.tar.gz.sha256" ||
    die "cannot download the checksum"

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$temporary" && sha256sum -c "${stage}.tar.gz.sha256") >/dev/null ||
        die "checksum verification failed"
elif command -v shasum >/dev/null 2>&1; then
    (cd "$temporary" && shasum -a 256 -c "${stage}.tar.gz.sha256") >/dev/null ||
        die "checksum verification failed"
else
    die "sha256sum or shasum is required"
fi

tar -xzf "${temporary}/${stage}.tar.gz" -C "$temporary"
mkdir -p "$install_dir"
install_dir="$(cd "$install_dir" && pwd -P)"
install -m 0755 "${temporary}/${stage}/etymon" "${install_dir}/etymon"
install -m 0755 "${temporary}/${stage}/etyemond" "${install_dir}/etyemond"
if [[ -f "${temporary}/${stage}/etymon-server" ]]; then
    install -m 0755 "${temporary}/${stage}/etymon-server" "${install_dir}/etymon-server"
fi

"${install_dir}/etymon" --version >/dev/null

if [[ $quiet -eq 0 ]]; then
    printf 'Installed etymon, etyemond and etymon-server in %s\n' "$install_dir"
    case ":${PATH}:" in
        *":${install_dir}:"*) ;;
        *) printf 'Add %s to PATH to run etymon from any directory.\n' "$install_dir" ;;
    esac
fi

install_timer() {
    local unit_dir=$1
    shift
    local -a systemctl_cmd=("$@")
    mkdir -p "$unit_dir"
    cat >"${unit_dir}/etymon-update.service" <<EOF
[Unit]
Description=Update etymon
Wants=network-online.target
After=network-online.target

[Service]
Type=oneshot
ExecStart="${install_dir}/etymon" update --quiet
EOF
    cat >"${unit_dir}/etymon-update.timer" <<'EOF'
[Unit]
Description=Update etymon once a day

[Timer]
OnCalendar=daily
RandomizedDelaySec=1h
Persistent=true
Unit=etymon-update.service

[Install]
WantedBy=timers.target
EOF
    "${systemctl_cmd[@]}" daemon-reload
    "${systemctl_cmd[@]}" enable --now etymon-update.timer
}

if [[ $auto_update -eq 1 ]]; then
    if [[ "$(id -u)" -eq 0 ]] && command -v systemctl >/dev/null 2>&1 &&
        [[ -d /run/systemd/system ]]; then
        install_timer /etc/systemd/system systemctl
        [[ $quiet -eq 1 ]] || printf 'Enabled the daily etymon-update.timer (system).\n'
    elif command -v systemctl >/dev/null 2>&1 &&
        systemctl --user show-environment >/dev/null 2>&1; then
        install_timer "${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user" systemctl --user
        [[ $quiet -eq 1 ]] || printf 'Enabled the daily etymon-update.timer (user).\n'
    else
        printf 'systemd is not available; install a timer for: %s update --quiet\n' \
            "${install_dir}/etymon" >&2
    fi
fi
