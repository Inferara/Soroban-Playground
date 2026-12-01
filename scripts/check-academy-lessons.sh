#!/usr/bin/env bash
# Checks the Academy's security lessons (frontend/academy/<lesson>): each one ships a contract
# with a known flaw and tests that describe the fixed behaviour. For every lesson this checks
# that the code as shipped builds and fails exactly the tests listed in
# tests/academy/<lesson>/failing.txt (so the lesson really shows the flaw), and that with the
# fix in tests/academy/<lesson>/lib.rs every test passes (so the lesson can be solved).
#
# Usage: scripts/check-academy-lessons.sh <Cargo.toml> [lesson ...]
# The Cargo.toml is the one the IDE puts in a new workspace (frontend/templates/Cargo.toml).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cargo_toml=${1:?usage: check-academy-lessons.sh <Cargo.toml> [lesson ...]}
shift
if [ "$#" -eq 0 ]; then
    set -- $(cd "$root/frontend/academy" && ls -d security-*/ | tr -d /)
fi

# ACADEMY_WORK_DIR keeps the build between runs (CI caches it); otherwise a temporary one.
if [ -n "${ACADEMY_WORK_DIR:-}" ]; then
    work=$ACADEMY_WORK_DIR
else
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
fi
mkdir -p "$work/src"
cp "$cargo_toml" "$work/Cargo.toml"

# Test names cargo reports as failed, sorted, one per line ("test::name" without the module).
failed_tests() {
    sed -n 's/^test test::\([a-z0-9_]*\) \.\.\. FAILED$/\1/p' "$1" | sort
}

status=0
for lesson in "$@"; do
    lesson_dir="$root/frontend/academy/$lesson"
    expected="$root/tests/academy/$lesson/failing.txt"
    solution="$root/tests/academy/$lesson/lib.rs"
    for file in "$lesson_dir/src/lib.rs" "$lesson_dir/src/test.rs" "$expected" "$solution"; do
        [ -f "$file" ] || { echo "$lesson: missing $file" >&2; exit 1; }
    done
    cp "$lesson_dir/src/test.rs" "$work/src/test.rs"
    # Every run must account for all the lesson's tests, so a run where none ran can't pass.
    count=$(grep -c '^#\[test\]' "$lesson_dir/src/test.rs")
    [ "$count" -gt 0 ] || { echo "$lesson: src/test.rs has no tests" >&2; exit 1; }

    echo "== $lesson: as shipped"
    cp "$lesson_dir/src/lib.rs" "$work/src/lib.rs"
    (cd "$work" && cargo test 2>&1 | tee "$work/shipped.log") >/dev/null || true
    # "<passed> <failed>" from cargo's summary line; empty when the run didn't fail.
    shipped=$(sed -n 's/^test result: FAILED\. \([0-9][0-9]*\) passed; \([0-9][0-9]*\) failed;.*/\1 \2/p' "$work/shipped.log")
    if ! [[ "$shipped" =~ ^([0-9]+)\ ([0-9]+)$ ]]; then
        echo "$lesson: the shipped code should fail some tests, but it didn't fail (or didn't build):" >&2
        tail -30 "$work/shipped.log" >&2
        status=1
    elif [ "$((BASH_REMATCH[1] + BASH_REMATCH[2]))" -ne "$count" ]; then
        echo "$lesson: the shipped code ran ${BASH_REMATCH[1]} passed + ${BASH_REMATCH[2]} failed tests, not $count" >&2
        status=1
    elif ! diff <(failed_tests "$work/shipped.log") <(sort "$expected"); then
        echo "$lesson: the shipped code fails other tests than $expected lists (diff above)" >&2
        status=1
    else
        echo "fails exactly: $(tr '\n' ' ' < "$expected")"
    fi

    echo "== $lesson: with the fix"
    cp "$solution" "$work/src/lib.rs"
    if (cd "$work" && cargo test 2>&1 | tee "$work/fixed.log") >/dev/null \
        && grep -q "^test result: ok\. $count passed; 0 failed;" "$work/fixed.log"; then
        echo "all $count tests pass"
    else
        echo "$lesson: with the fix, tests should all pass:" >&2
        tail -30 "$work/fixed.log" >&2
        status=1
    fi
done
exit "$status"
