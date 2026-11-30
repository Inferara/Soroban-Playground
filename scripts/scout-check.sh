#!/bin/sh
# Checks a Scout report of the known-bad contract (frontend/templates/scout-check/lib.rs): every
# detector in expected.txt must be in it, by its name or the name's lint form (unsafe_unwrap).
# A report that lacks one means Scout isn't really analysing contracts. Used by the sandbox image
# build and by deploy/k8s/verify.sh.
#
# Usage: scout-check.sh <expected.txt> <file with Scout's output>
set -eu

expected=$1
report=$2
missing=
for detector in $(cat "$expected"); do
    lint=$(printf '%s' "$detector" | tr - _)
    if ! grep -q -e "$detector" -e "$lint" "$report"; then
        missing="$missing $detector"
    fi
done
if [ -n "$missing" ]; then
    echo "Scout did not report on the known-bad contract:$missing" >&2
    exit 1
fi
echo "Scout reported every expected finding on the known-bad contract: $(tr '\n' ' ' < "$expected")"
