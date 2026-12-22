#!/usr/bin/env bash
# Collects one StrykerJS report per commit in commits.txt, for the ID stability test
# (phase 1, task 5 of the roadmap). See README.md.
#
#   ./collect.sh                 # all commits that have no report yet
#   ./collect.sh 188dc118        # only the given commits (prefixes of the SHAs in commits.txt)
#
# Resumable: a commit whose report exists is skipped. To redo one, delete its report.
#
# Environment:
#   REPO_DIR             the measured repository (default ~/git/bruno-vs-code-extension)
#   WORK_DIR             snapshots and the installed tools (default ${TMPDIR:-/tmp}/mutrends-stability)
#   RESULTS_DIR          reports and logs (default results/ next to this script)
#   STRYKER_CONCURRENCY  default 10
#   KEEP_SNAPSHOTS=1     keep the extracted commit after its run
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=${REPO_DIR:-$HOME/git/bruno-vs-code-extension}
work=${WORK_DIR:-${TMPDIR:-/tmp}/mutrends-stability}
results=${RESULTS_DIR:-$here/results}
concurrency=${STRYKER_CONCURRENCY:-10}
tools=$work/tools
stryker=$tools/node_modules/@stryker-mutator/core/bin/stryker.js

mkdir -p "$results/reports" "$results/logs" "$work/snapshots"

# Stryker and TypeScript (its tsconfig preprocessor needs it) are installed apart from the
# snapshots, so that a snapshot needs no node_modules. Reinstalled when the lock file changes.
if ! cmp -s "$here/package-lock.json" "$tools/package-lock.json" || [ ! -f "$stryker" ]; then
    rm -rf "$tools"
    mkdir -p "$tools"
    cp "$here/package.json" "$here/package-lock.json" "$tools/"
    (cd "$tools" && npm ci --ignore-scripts --no-audit --no-fund)
fi

mapfile -t commits < <(grep -v '^\s*\(#\|$\)' "$here/commits.txt" | cut -d' ' -f1)

# The pairs are only consecutive if each commit is the first parent of the next one.
for i in "${!commits[@]}"; do
    git -C "$repo" rev-parse --quiet --verify "${commits[$i]}^{commit}" >/dev/null ||
        { echo "not a commit in $repo: ${commits[$i]}" >&2; exit 1; }
    if [ "$i" -gt 0 ]; then
        parent=$(git -C "$repo" rev-parse "${commits[$i]}^1")
        [ "$parent" = "${commits[$((i - 1))]}" ] ||
            { echo "${commits[$((i - 1))]} is not the first parent of ${commits[$i]}" >&2; exit 1; }
    fi
done

wanted() { # wanted <sha>: whether the arguments select this commit
    [ $# -eq 1 ] && return 0
    local sha=$1 prefix
    shift
    for prefix in "$@"; do [[ $sha == "$prefix"* ]] && return 0; done
    return 1
}

for i in "${!commits[@]}"; do
    sha=${commits[$i]}
    wanted "$sha" "$@" || continue
    name=$(printf '%02d-%s' "$i" "${sha:0:8}")
    report=$results/reports/$name.json
    if [ -f "$report" ]; then
        echo "skip: $name (report exists)"
        continue
    fi

    # A clean extraction of the commit, without untracked files or node_modules. The report's
    # paths are relative to the directory Stryker runs in, so it runs at the repository root.
    snapshot=$work/snapshots/$sha
    rm -rf "$snapshot"
    mkdir -p "$snapshot"
    git -C "$repo" archive --format=tar "$sha" | tar -x -C "$snapshot"
    cp "$here/stryker.config.json" "$snapshot/stryker.mutrends.config.json"

    echo "run:  $name, log: $results/logs/$name.log"
    started=$(date +%s)
    if ! (cd "$snapshot" && node "$stryker" run stryker.mutrends.config.json \
        --concurrency "$concurrency") >"$results/logs/$name.log" 2>&1; then
        echo "Stryker failed for $name, see $results/logs/$name.log" >&2
        exit 1
    fi
    duration=$(($(date +%s) - started))

    # Only a complete report is kept, so that an interrupted run starts over.
    node "$here/check-report.mjs" "$snapshot/reports/mutation/mutation.json" "$sha" \
        "$duration" "$concurrency" "$tools" >"$results/reports/$name.meta.json"
    cp "$snapshot/reports/mutation/mutation.json" "$report.tmp"
    mv "$report.tmp" "$report"
    echo "done: $name in ${duration}s: $(node -e 'const m = require(process.argv[1]);
        console.log(`${m.mutants} mutants in ${m.files} files`)' "$results/reports/$name.meta.json")"

    [ -n "${KEEP_SNAPSHOTS:-}" ] || rm -rf "$snapshot"
done
