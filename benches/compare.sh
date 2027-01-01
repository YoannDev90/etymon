#!/usr/bin/env bash
# Compares etymon with git and jj on one real repository.
#
#   benches/compare.sh [--runs N] [--source PATH_OR_URL] [--work DIR] [--light]
#
# `--source` is a Git repository or a URL; the default is a bare clone of
# https://github.com/git/git. The script copies it once per tool, so no
# measurement touches the source, and prints one tab-separated line per
# measurement: tool, measurement, seconds, peak RSS in KiB.
#
# Every tool is warmed up once and then measured `--runs` times; the median is
# what the table in docs/BENCHMARKS.md reports. `ETYMON_NO_DAEMON=1` keeps the
# etymon numbers about the command and not about a daemon.
#
# `--light` drops the measurements that only make sense on a repository with a
# README and a symbol index (`blame`, `semantic-diff`, `affected-tests`,
# `history`, `names`), and removes each import copy as soon as it is measured.
# Use it for a repository too big to hold several copies of.
set -euo pipefail

runs=5
source=https://github.com/git/git.git
work=${TMPDIR:-/tmp}/etymon-compare
light=0
while [ $# -gt 0 ]; do
    case "$1" in
        --runs) runs=$2; shift 2 ;;
        --source) source=$2; shift 2 ;;
        --work) work=$2; shift 2 ;;
        --light) light=1; shift ;;
        *) echo "usage: $0 [--runs N] [--source PATH] [--work DIR] [--light]" >&2; exit 2 ;;
    esac
done

root=$(cd "$(dirname "$0")/.." && pwd)
etymon=$root/target/release/etymon
if [ ! -x "$etymon" ]; then
    echo "build first: cargo build --release -p etymon-cli" >&2
    exit 1
fi
command -v jj >/dev/null || { echo "jj is not installed" >&2; exit 1; }

# One process, one measurement: wall clock and the peak RSS the kernel charged it.
measure() {
    local label=$1 cwd=$2
    shift 2
    python3 - "$label" "$cwd" "$@" <<'PY'
import resource, subprocess, sys, time
label, cwd, cmd = sys.argv[1], sys.argv[2], sys.argv[3:]
start = time.monotonic()
done = subprocess.run(cmd, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
elapsed = time.monotonic() - start
rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
print(f"{elapsed:.3f}\t{rss}\t{done.returncode}")
PY
}

# A measurement that can only be taken once, such as the import itself.
once() {
    local tool=$1 label=$2 cwd=$3
    shift 3
    measure "$label" "$cwd" "$@" | awk -F'\t' -v t="$tool" -v l="$label" '{print t"\t"l"\t"$1"\t"$2}'
}

# The median of `--runs` runs, after one warm-up that is thrown away.
series() {
    local tool=$1 label=$2 cwd=$3
    shift 3
    measure warm "$cwd" "$@" >/dev/null || true
    local times=()
    for _ in $(seq "$runs"); do
        times+=("$(measure "$label" "$cwd" "$@" | cut -f1)")
    done
    local rss
    rss=$(measure "$label" "$cwd" "$@" | cut -f2)
    printf '%s\t%s\t%s\t%s\n' "$tool" "$label" \
        "$(printf '%s\n' "${times[@]}" | sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}')" "$rss"
}

etymon_ok=1
mkdir -p "$work"
if [ -d "$work/source.git" ]; then
    echo "reusing $work/source.git" >&2
else
    git clone -q --bare "$source" "$work/source.git"
fi
files=$(git -C "$work/source.git" ls-tree -r --name-only HEAD | wc -l)
commits=$(git -C "$work/source.git" rev-list --count HEAD)
echo "source: $commits commits, $files files at HEAD" >&2

rm -rf "$work/git" "$work/jj" "$work/etymon" \
    "$work/git-import" "$work/jj-import" "$work/etymon-import"
git clone -q "$work/source.git" "$work/git"
cp -a "$work/git" "$work/jj"
cp -a "$work/git" "$work/etymon"
cp -a "$work/git" "$work/jj-import"
cp -a "$work/git" "$work/etymon-import"
( cd "$work/jj" && jj git init --colocate >/dev/null 2>&1 )
( cd "$work/etymon" && ETYMON_NO_DAEMON=1 "$etymon" init >/dev/null )
( cd "$work/etymon" && ETYMON_NO_DAEMON=1 "$etymon" git import . >/dev/null )
( cd "$work/etymon-import" && ETYMON_NO_DAEMON=1 "$etymon" init >/dev/null )

printf 'tool\tmeasurement\tseconds\trss_kib\n'
{
    # The one-off cost of adopting the repository, on a fresh copy each.
    once git import "$work" git clone -q --no-hardlinks "$work/source.git" "$work/git-import"
    once jj import "$work/jj-import" jj git init --colocate
    if ! once etymon import "$work/etymon-import" env ETYMON_NO_DAEMON=1 "$etymon" git import .; then
        printf 'note\tetymon import failed, etymon rows skipped\t0\t0\n'
        etymon_ok=0
    else
        etymon_ok=1
    fi
    if [ "$light" -eq 1 ]; then
        rm -rf "$work/git-import" "$work/jj-import"
    fi

    series git status "$work/git" git status
    series jj status "$work/jj" jj status
    [ "$etymon_ok" -eq 1 ] && series etymon status "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" status

    series git log "$work/git" git log --oneline
    series jj log "$work/jj" jj log --no-graph -T 'commit_id.short() ++ "\n"'
    [ "$etymon_ok" -eq 1 ] && series etymon log "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" log --oneline

    series git diff "$work/git" git diff HEAD~1 HEAD
    series jj diff "$work/jj" jj diff -r @- --git
    [ "$etymon_ok" -eq 1 ] && series etymon diff "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" diff HEAD~1 HEAD

    if [ "$light" -eq 0 ]; then
        series git blame "$work/git" git blame README.md
        series jj blame "$work/jj" jj file annotate README.md
    fi

    # A commit that changes one file.
    series git commit "$work/git" sh -c 'echo x >> README.md && git commit -qam x'
    series jj commit "$work/jj" sh -c 'echo x >> README.md && jj commit -m x'
    [ "$etymon_ok" -eq 1 ] && series etymon commit "$work/etymon" sh -c 'echo x >> README.md && ETYMON_NO_DAEMON=1 '"$etymon"' commit -m x'

    if [ "$light" -eq 0 ]; then
        # Only etymon answers these: they are the reason to put up with the rest.
        series etymon semantic-diff "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" semantic-diff HEAD~1 HEAD
        series etymon affected-tests "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" affected-tests HEAD~1 HEAD
        series etymon history "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" history cmd_add
        series etymon names "$work/etymon" env ETYMON_NO_DAEMON=1 "$etymon" names
    fi
} | tee "$work/results.tsv"
