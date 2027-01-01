#!/usr/bin/env bash
# Matches the mutants of consecutive reports from collect.sh, and of the first and the last
# one, with the `match_reports` example of mutrends-ingest. See README.md.
#
#   ./measure.sh
#
# Writes results/measure/<before>..<after>.{txt,diff,renames} and prints a summary. Pairs with a
# missing report are skipped. Same environment variables as collect.sh (REPO_DIR, RESULTS_DIR).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=${REPO_DIR:-$HOME/git/bruno-vs-code-extension}
results=${RESULTS_DIR:-$here/results}
out=$results/measure
# Keep in sync with `mutate` in stryker.config.json.
scope=(shared server/src client/src)

cargo build --quiet --release --manifest-path "$here/../../Cargo.toml" \
    -p mutrends-ingest --example match_reports
match=$here/../../target/release/examples/match_reports
mkdir -p "$out"

mapfile -t commits < <(grep -v '^\s*\(#\|$\)' "$here/commits.txt" | cut -d' ' -f1)
name() { printf '%02d-%s' "$1" "${commits[$1]:0:8}"; }

pairs=()
for ((i = 1; i < ${#commits[@]}; i++)); do pairs+=("$((i - 1)) $i"); done
pairs+=("0 $((${#commits[@]} - 1))")

printf '%-27s %8s %8s %8s %8s %6s %10s %9s %9s %8s %8s\n' \
    pair before after matched renamed moved same-path only-old only-new skipped outside
for pair in "${pairs[@]}"; do
    read -r a b <<<"$pair"
    before=$results/reports/$(name "$a").json
    after=$results/reports/$(name "$b").json
    if [ ! -f "$before" ] || [ ! -f "$after" ]; then
        echo "skip: $(name "$a")..$(name "$b") (report missing)"
        continue
    fi
    base=$out/$(name "$a")..$(name "$b")
    # With the algorithm of `match_files`. Else lines that only one of the two takes for unchanged
    # would count as outside the hunks. `-U0` can have the same effect. The other options override
    # the user's git config, attributes and environment. Keep them in sync with the module docs and
    # `USAGE` of `match_reports`.
    env -u GIT_DIFF_OPTS git -C "$repo" diff --histogram --indent-heuristic -U1 --no-relative \
        --src-prefix=a/ --dst-prefix=b/ --no-renames --no-color --no-ext-diff --no-textconv --text \
        "${commits[$a]}" "${commits[$b]}" \
        -- "${scope[@]}" >"$base.diff"
    # Renamed and moved files, which `match_files` follows. Keep the options in sync with the module
    # docs and `USAGE` of `match_reports`, too.
    git -C "$repo" diff -M50% -l1000 --diff-filter=R --name-status --no-relative --no-color \
        "${commits[$a]}" "${commits[$b]}" -- "${scope[@]}" >"$base.renames"
    "$match" "$before" "$after" "$base.diff" "$base.renames" >"$base.txt"

    field() { sed -n "s/^$1: *\([0-9]*\).*/\1/p" "$base.txt"; }
    printf '%-27s %8s %8s %8s %8s %6s %10s %9s %9s %8s %8s\n' "$(name "$a")..$(name "$b")" \
        "$(field 'mutants before')" "$(field 'mutants after')" "$(field matched)" \
        "$(field '  in a renamed file')" "$(field '  in moved lines')" \
        "$(sed -n 's/^matched at the same path: *\([^ ]*\) of before.*/\1/p' "$base.txt")" \
        "$(field 'in a file only before')" "$(field 'in a file only after')" \
        "$(grep -c '^skipped ' "$base.txt" || true)" \
        "$(field 'unmatched outside the hunks')"
done
echo
echo "renamed:   matches in a file that git takes for renamed."
echo "moved:     matches in another file that the lines moved to; each is listed in its .txt file."
echo "same-path: mutants of the old report's files that the new one still has that matched at their"
echo "           path, without the skipped files; n/a if those files have no mutants."
echo "skipped:   files of an unsupported type, or C# files with renumbered lines; each is listed in"
echo "           its .txt file."
echo "outside:   unmatched mutants outside every changed hunk; each is listed in its .txt file."
