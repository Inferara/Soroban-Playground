#!/bin/sh
# Checks a Scout report of the known-bad contract (frontend/templates/scout-check/lib.rs): every
# detector in expected.txt must be in it as a finding, that is as rustc prints the lint that fired:
# `#[warn(unsafe_unwrap)]`. A report that lacks one means Scout isn't really analysing contracts.
# Used by the sandbox image build and by deploy/k8s/verify.sh.
#
# Usage: scout-check.sh <expected.txt> <file with Scout's output>
set -eu

expected=$1
report=$2
# An empty or missing list would check nothing.
[ -n "$(tr -d '\r[:space:]' < "$expected")" ] || { echo "no expected findings in $expected" >&2; exit 1; }
[ -f "$report" ] || { echo "no Scout report at $report" >&2; exit 1; }
missing=
for detector in $(tr -d '\r' < "$expected"); do
    lint=$(printf '%s' "$detector" | tr - _)
    if ! grep -qF "#[warn($lint)]" "$report"; then
        missing="$missing $detector"
    fi
done
if [ -n "$missing" ]; then
    echo "Scout did not report on the known-bad contract:$missing" >&2
    exit 1
fi
echo "Scout reported every expected finding on the known-bad contract: $(tr -d '\r' < "$expected" | tr '\n' ' ')"
