#!/usr/bin/env bash
# Two checks against the public URL, run from outside the cluster.
#
#   deploy/k8s/load-check.sh client-address [url]
#     Starts three builds at once, each claiming a different X-Real-Ip. They all come from
#     this machine, so the server must count them as one client: one runs, one waits, and the
#     third is refused with "You already have a job waiting". If the claimed addresses were
#     believed, all three would be accepted.
#
#   deploy/k8s/load-check.sh parallel N [url]
#     Starts N builds at once with no headers, to watch the node under load. Each build
#     counts against the caller, so run this from N different machines or expect refusals.
set -uo pipefail

mode=${1:?usage: load-check.sh client-address|parallel N [url]}
here=$(cd "$(dirname "$0")/../.." && pwd)
body=$(python3 - "$here" <<'EOF'
import json, sys
root = sys.argv[1]
read = lambda p: open(f"{root}/{p}", encoding="utf-8").read()
print(json.dumps({
    "code": read("frontend/templates/lib.rs"),
    "files": {
        "Cargo.toml": read("frontend/templates/Cargo.toml"),
        "src/lib.rs": read("frontend/templates/lib.rs"),
        "src/test.rs": read("frontend/templates/test.rs"),
    },
}))
EOF
)
out=$(mktemp -d)
build() { # $1 = name, $2.. = extra curl args
    local name=$1; shift
    curl -sS -N --max-time 600 -H 'Content-Type: application/json' "$@" --data "$body" "$url/compile" > "$out/$name" 2>&1
}

case "$mode" in
    client-address)
        url=${2:-https://stellar-ide.world-access.ru}
        for fake in 203.0.113.11 203.0.113.12 203.0.113.13; do
            build "$fake" -H "X-Real-Ip: $fake" -H "X-Forwarded-For: $fake" &
            sleep 1
        done
        wait
        refused=$(grep -l "You already have a job waiting" "$out"/* | wc -l)
        built=$(grep -l "SOROBAN_WASM_BASE64_START" "$out"/* | wc -l)
        echo "built: $built, refused as the same client: $refused"
        if [ "$refused" -ge 1 ]; then
            echo "ok    the claimed addresses were ignored; all three counted as this machine"
            status=0
        else
            echo "FAIL  the claimed addresses were believed"
            status=1
        fi
        ;;
    parallel)
        n=${2:?how many builds}
        url=${3:-https://stellar-ide.world-access.ru}
        start=$(date +%s)
        for i in $(seq 1 "$n"); do build "job$i" & done
        wait
        echo "$n builds in $(( $(date +%s) - start )) s"
        grep -L "SOROBAN_WASM_BASE64_START" "$out"/* | sed 's/^/not built: /'
        status=0
        ;;
    *) echo "unknown mode $mode"; status=2 ;;
esac
rm -rf "$out"
exit $status
