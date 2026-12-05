#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."

repo="${ETYMON_REPO:-YoannDev90/etymon}"
remote="${ETYMON_WIKI_REMOTE:-https://github.com/${repo}.wiki.git}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

node site/scripts/wiki-export.mjs

if ! git clone "$remote" "$tmp/wiki"; then
  echo "cannot clone $remote" >&2
  echo "Enable the wiki in the repository settings and create one page, then retry." >&2
  exit 1
fi

find "$tmp/wiki" -maxdepth 1 -name '*.md' -delete
cp site/wiki/*.md "$tmp/wiki/"

git -C "$tmp/wiki" add -A
if git -C "$tmp/wiki" diff --cached --quiet; then
  echo "wiki already up to date"
  exit 0
fi

git -C "$tmp/wiki" \
  -c user.name="${GIT_AUTHOR_NAME:-openhands}" \
  -c user.email="${GIT_AUTHOR_EMAIL:-openhands@all-hands.dev}" \
  commit -m "docs: sync wiki from site"
git -C "$tmp/wiki" push origin HEAD
