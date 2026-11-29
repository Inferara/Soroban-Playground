#!/usr/bin/env bash
# Checks against the public URL, run from a machine outside the cluster.
#
#   KUBECONFIG=... deploy/k8s/load-check.sh client-address [url]
#     1. From this machine, three builds, each claiming a different X-Real-Ip. The first one
#        takes at least 90 s (its build script waits), so it is still running when the other
#        two arrive. All three come from this machine, so the server must count them as one
#        client: the second waits and the third is refused ("You already have a job
#        waiting"). If the claimed addresses were believed, the third would be accepted.
#     2. While the first one still runs, a pod inside the cluster sends a build through
#        Traefik. That is another real client, so it must be accepted and built. If the
#        server didn't believe Traefik (a wrong TRUSTED_PROXIES), everyone would look like
#        Traefik, and this build would be refused too.
#
#   deploy/k8s/load-check.sh parallel N [url]
#     Starts N builds at once with no headers, to watch the node under load. Builds count
#     against the caller, so from one machine only one runs at a time.
set -uo pipefail

mode=${1:?usage: load-check.sh client-address|parallel N [url]}
here=$(cd "$(dirname "$0")/../.." && pwd)
curl_image=curlimages/curl@sha256:935d9100e9ba842cdb060de42472c7ca90cfe9a7c96e4dacb55e79e560b3ff40

project_json() { # $1 = seconds the build script waits (0 = no build script)
    python3 - "$here" "$1" <<'EOF'
import json, sys
root, wait = sys.argv[1], int(sys.argv[2])
read = lambda p: open(f"{root}/{p}", encoding="utf-8").read()
files = {
    "Cargo.toml": read("frontend/templates/Cargo.toml"),
    "src/lib.rs": read("frontend/templates/lib.rs"),
    "src/test.rs": read("frontend/templates/test.rs"),
}
if wait:
    files["build.rs"] = "fn main() {\n    std::thread::sleep(std::time::Duration::from_secs(%d));\n}\n" % wait
print(json.dumps({"code": files["src/lib.rs"], "files": files}))
EOF
}
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
build() { # $1 = name, $2 = body, rest = extra curl arguments
    local name=$1 body=$2; shift 2
    curl -sS -N --max-time 900 -H 'Content-Type: application/json' "$@" --data "$body" "$url/compile" > "$out/$name" 2>&1
}
built() { grep -q "SOROBAN_WASM_BASE64_START" "$out/$1"; }
refused() { grep -q "You already have a job waiting" "$out/$1"; }

case "$mode" in
    client-address)
        url=${2:-https://stellar-ide.world-access.ru}
        host=${url#https://}; host=${host%%/*}
        slow=$(project_json 90)
        quick=$(project_json 0)
        status=0

        build slow "$slow" -H "X-Real-Ip: 203.0.113.11" -H "X-Forwarded-For: 203.0.113.11" &
        sleep 5
        build second "$quick" -H "X-Real-Ip: 203.0.113.12" -H "X-Forwarded-For: 203.0.113.12" &
        sleep 3
        build third "$quick" -H "X-Real-Ip: 203.0.113.13" -H "X-Forwarded-For: 203.0.113.13"
        if refused third; then
            echo "ok    claimed addresses are ignored: the third build from this machine was refused"
        else
            echo "FAIL  the third build was not refused, so a claimed address was believed:"
            tail -n 5 "$out/third"
            status=1
        fi

        # Another real client, from inside the cluster through Traefik.
        traefik=$(kubectl -n kube-system get svc traefik -o jsonpath='{.spec.clusterIP}')
        pod=load-check-$RANDOM
        kubectl -n stellar-ide run "$pod" --image="$curl_image" --restart=Never --env="BODY=$quick" --command -- \
            sh -c "curl -sS -N --max-time 600 --resolve $host:443:$traefik -H 'Content-Type: application/json' --data \"\$BODY\" https://$host/compile" >/dev/null
        kubectl -n stellar-ide wait --for=jsonpath='{.status.phase}'=Succeeded "pod/$pod" --timeout=600s >/dev/null
        kubectl -n stellar-ide logs "$pod" > "$out/cluster" 2>&1
        kubectl -n stellar-ide delete pod "$pod" --wait=false >/dev/null
        if built cluster; then
            echo "ok    another client (a pod, through Traefik) was accepted and built while this machine's job ran"
        else
            echo "FAIL  the build from inside the cluster wasn't accepted; Traefik's address may not be trusted:"
            tail -n 5 "$out/cluster"
            status=1
        fi
        if ! kill -0 %1 2>/dev/null; then
            echo "FAIL  the slow build ended before the other client's build was checked; the result proves nothing"
            status=1
        fi
        wait
        built slow && built second && echo "ok    this machine's two accepted builds both finished" \
            || { echo "FAIL  one of this machine's accepted builds didn't finish"; status=1; }
        ;;
    parallel)
        n=${2:?how many builds}
        url=${3:-https://stellar-ide.world-access.ru}
        quick=$(project_json 0)
        start=$(date +%s)
        for i in $(seq 1 "$n"); do build "job$i" "$quick" & done
        wait
        echo "$n builds in $(( $(date +%s) - start )) s"
        for i in $(seq 1 "$n"); do built "job$i" || echo "not built: job$i"; done
        status=0
        ;;
    *) echo "unknown mode $mode"; status=2 ;;
esac
exit $status
