#!/usr/bin/env bash
# src/template.Cargo.lock: one lock file for both contract templates. The sandbox image is built
# with it, and every job gets it as its Cargo.lock.
#
#   scripts/template-lock.sh check    fails if the lock file doesn't cover the templates
#   scripts/template-lock.sh update   adds what the templates need and it lacks, nothing else
#   scripts/template-lock.sh upgrade  moves everything to the newest versions
#
# After update or upgrade the sandbox image has to be rebuilt and deployed together with the
# server: until then every job compiles the crates that changed, and all that depend on them.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for template in default sdk30; do
    source=frontend/templates/Cargo.toml
    [ "$template" = default ] || source=frontend/templates/$template/Cargo.toml
    mkdir -p "$work/$template/src"
    touch "$work/$template/src/lib.rs"
    sed "s/^name = \"project\"/name = \"template_$template\"/" "$source" > "$work/$template/Cargo.toml"
done
printf '[workspace]\nmembers = ["default", "sdk30"]\nresolver = "2"\n' > "$work/Cargo.toml"
cp src/template.Cargo.lock "$work/Cargo.lock"

case "${1:-}" in
    check)
        cargo metadata --quiet --locked --format-version 1 --manifest-path "$work/Cargo.toml" > /dev/null \
            || { echo "src/template.Cargo.lock doesn't cover the templates: run scripts/template-lock.sh update" >&2; exit 1; }
        ;;
    update) cargo metadata --format-version 1 --manifest-path "$work/Cargo.toml" > /dev/null ;;
    upgrade) cargo update --manifest-path "$work/Cargo.toml" ;;
    *) sed -n '2,11s/^# \{0,1\}//p' "$0" >&2; exit 2 ;;
esac
[ "$1" = check ] || cp "$work/Cargo.lock" src/template.Cargo.lock
