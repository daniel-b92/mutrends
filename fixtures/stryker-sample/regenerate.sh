#!/usr/bin/env bash
# Recreates reports/*.json by running StrykerJS on a temporary copy of this project.
# The committed reports are only replaced once all runs have succeeded.
# Needs Node.js 22.12 or newer and access to the npm registry.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cp -r "$here"/{package.json,package-lock.json,stryker.config.json,src,test} "$work"
cd "$work"
npm ci
mkdir new-reports

stryker() {
  local name=$1
  shift
  npx stryker run "$@"
  cp reports/mutation/mutation.json "new-reports/$name.json"
}

# State A: the committed sources.
stryker full --incremental
cp reports/stryker-incremental.json baseline.json

# State B: apply the changes, then run three ways.
patch -p1 < "$here/changes.patch"

stryker incremental --incremental

cp baseline.json reports/stryker-incremental.json
stryker incremental-scoped --incremental --mutate src/pricing.js:10-16

stryker full-after

mkdir -p "$here/reports"
cp new-reports/*.json "$here/reports/"
