#!/bin/sh
# Recreates the reports in reports/. Needs git, python3, the .NET SDK and dotnet-stryker 5.2.0.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$work"' EXIT

cp -r "$here/src" "$here/test" "$work"
cd "$work"
printf 'bin/\nobj/\nStrykerOutput/\n' >.gitignore
git init -q -b main

commit() {
    git add .
    git -c user.name=Sample -c user.email=sample@example.com -c commit.gpgsign=false \
        commit -qm "$1"
    git rev-parse HEAD
}

stryker() {
    name=$1
    shift
    (cd test/App.Tests &&
        dotnet-stryker --concurrency 2 --reporter json --output "$work/out/$name" "$@")
}

first=$(commit first)
stryker full

sed -i 's/count >= 10/count >= 12/' src/App/Limits.cs
second=$(commit limits)
stryker since --since:"$first" --mutate '!**/Labels.cs'

sed -i 's/price > 50/price >= 50/' src/App/Pricing/Discount.cs
commit shipping >/dev/null
# Stryker.NET 5.2.0 looks up the files of a baseline by their relative paths, but writes absolute
# ones. So the baseline is the full report with relative paths, or nothing would be reused.
mkdir -p out/baseline/baseline/main
python3 -I - out/full/reports/mutation-report.json out/baseline/baseline/main/stryker-report.json <<'PY'
import json, sys

report = json.load(open(sys.argv[1], encoding="utf-8-sig"))
root = report["projectRoot"] + "/"
report["files"] = {path.removeprefix(root): file for path, file in report["files"].items()}
json.dump(report, open(sys.argv[2], "w", encoding="utf-8"))
PY
stryker baseline --with-baseline:"$second" --version main

mkdir -p "$here/reports"
for name in full since baseline; do
    sed "s|$work|/work/sample|g" "out/$name/reports/mutation-report.json" >"$here/reports/$name.json"
done
