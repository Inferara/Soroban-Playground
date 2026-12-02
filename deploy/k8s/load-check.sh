#!/usr/bin/env bash
# Checks against the running IDE, from a machine outside the cluster. Builds need a signed-in
# user, so neither mode starts one through the public routes.
#
#   KUBECONFIG=... deploy/k8s/load-check.sh client-address [url]
#     1. From this machine, 16 sign-ins are started, each claiming a different X-Real-Ip. One
#        address may have 15 under way, so by the 16th the server must refuse (429). If the
#        claimed addresses were believed, all would be accepted.
#     2. Then a pod inside the cluster starts one through Traefik. That is another real client,
#        so it must be accepted. If the server didn't believe Traefik (a wrong TRUSTED_PROXIES),
#        everyone would look like Traefik, and this one would be refused too.
#     Nobody can sign in from this machine's public address for 5 minutes afterwards.
#
#   KUBECONFIG=... deploy/k8s/load-check.sh parallel N
#     Sends N builds to the gate at once, to watch the node under load. The gate runs
#     GATE_MAX_JOBS at a time and refuses connections over GATE_MAX_CONNECTIONS.
set -uo pipefail
export MSYS_NO_PATHCONV=1

mode=${1:?usage: load-check.sh client-address [url] | parallel N}
here=$(cd "$(dirname "$0")/../.." && pwd)
curl_image=curlimages/curl@sha256:935d9100e9ba842cdb060de42472c7ca90cfe9a7c96e4dacb55e79e560b3ff40
status=0

case "$mode" in
    client-address)
        url=${2:-https://stellar-ide.world-access.ru}
        host=${url#https://}; host=${host%%/*}
        login="/auth/login?with=google"
        answers=
        for i in $(seq 1 16); do
            answers="$answers $(curl -s -o /dev/null -w '%{http_code}' --max-time 30 \
                -H "X-Real-Ip: 203.0.113.$i" -H "X-Forwarded-For: 203.0.113.$i" "$url$login")"
        done
        case "$answers" in
            *" 429") echo "ok    claimed addresses are ignored: this machine's sign-ins were refused at the limit" ;;
            *) echo "FAIL  16 sign-ins from this machine weren't refused at the limit:$answers"; status=1 ;;
        esac

        # Another real client, from inside the cluster through Traefik.
        traefik=$(kubectl -n kube-system get svc traefik -o jsonpath='{.spec.clusterIP}')
        pod=load-check-$RANDOM
        kubectl -n stellar-ide run "$pod" --image="$curl_image" --restart=Never --command -- \
            curl -s -o /dev/null -w '%{http_code}' --max-time 30 --resolve "$host:443:$traefik" "https://$host$login" >/dev/null
        kubectl -n stellar-ide wait --for=jsonpath='{.status.phase}'=Succeeded "pod/$pod" --timeout=120s >/dev/null
        answer=$(kubectl -n stellar-ide logs "$pod" 2>&1)
        kubectl -n stellar-ide delete pod "$pod" --wait=false >/dev/null
        if [ "$answer" = 302 ]; then
            echo "ok    another client (a pod, through Traefik) was accepted while this machine was refused"
        else
            echo "FAIL  the sign-in from inside the cluster wasn't accepted ($answer); Traefik's address may not be trusted"
            status=1
        fi
        ;;
    parallel)
        n=${2:?how many builds}
        . "$here/deploy/k8s/gate-relay.sh"
        cd "$here" || exit 1
        pod=$(kubectl -n stellar-ide get pod -l app=soropg -o jsonpath='{.items[0].metadata.name}')
        out=$(mktemp -d)
        trap 'rm -rf "$out"' EXIT
        start=$(date +%s)
        for i in $(seq 1 "$n"); do
            python3 deploy/k8s/gate-job.py request Build frontend/templates/lib.rs | gate_relay "$pod" \
                | python3 deploy/k8s/gate-job.py reply > "$out/job$i" 2> "$out/job$i.wasm" &
        done
        wait
        echo "$n builds in $(( $(date +%s) - start )) s"
        for i in $(seq 1 "$n"); do
            grep -q '^wasm: ' "$out/job$i.wasm" || { echo "not built: job$i ($(tail -n 1 "$out/job$i.wasm"))"; status=1; }
        done
        ;;
    *) echo "unknown mode $mode"; status=2 ;;
esac
exit $status
