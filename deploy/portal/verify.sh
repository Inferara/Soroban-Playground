#!/usr/bin/env bash
# Checks the IDE on the portal's cluster against what it is meant to be. Read-only except for
# one short-lived probe pod in the stellar-ide namespace (no network policy selects it), which
# is the control for every "blocked" result and reaches the IDE through Traefik.
#
#   deploy/portal/verify.sh <kubeconfig> [https://ide.stellarsecurityportal.com]
#
# Before the name resolves, the probe still reaches the IDE: it sends the name to the node's
# address itself (curl --resolve), and the certificate check only notes that none is issued yet.
set -uo pipefail
export MSYS_NO_PATHCONV=1

[ "$#" -ge 1 ] && [ -f "$1" ] || { echo "usage: deploy/portal/verify.sh <kubeconfig> [url]" >&2; exit 2; }
export KUBECONFIG=$1
url=${2:-https://ide.stellarsecurityportal.com}
host=${url#https://}
host=${host%%/*}
ns=stellar-ide
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
. "$here/../k8s/build-machine-address.sh"
. "$here/../k8s/gate-relay.sh"
curl_image=curlimages/curl@sha256:935d9100e9ba842cdb060de42472c7ca90cfe9a7c96e4dacb55e79e560b3ff40

failed=0
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; failed=1; }
note() { echo "--    $*"; }

# --- The pods run the pinned images and are ready.
for app in soropg egress-proxy build-tunnel; do
    ready=$(kubectl -n "$ns" get pod -l app=$app -o jsonpath='{.items[*].status.containerStatuses[*].ready}')
    if [ "$ready" = true ]; then pass "$app is ready"; else fail "$app is not ready (${ready:-no pod})"; fi
done
pod=$(kubectl -n "$ns" get pod -l app=soropg -o jsonpath='{.items[0].metadata.name}')
tunnel_pod=$(kubectl -n "$ns" get pod -l app=build-tunnel -o jsonpath='{.items[0].metadata.name}')
pinned=$(awk '$1 == "image:" && $2 ~ /\/soropg-server@/ {print $2}' "$here/10-ide.yaml" | sort -u)
running=$(kubectl -n "$ns" get pods -o jsonpath='{.items[*].spec.containers[*].image}' | tr ' ' '\n' | grep soropg-server | sort -u)
if [ "$running" = "$pinned" ]; then pass "every IDE pod runs $pinned"; else fail "the pods run ${running//$'\n'/ }, not $pinned"; fi

# --- Nothing in the namespace is privileged or adds a capability, and only the tunnel and the
# server have the Secrets meant for them.
rights=$(kubectl -n "$ns" get pods -o json | jq -r '[.items[] | select(.metadata.labels.app) | .spec.containers[] | select(.securityContext.privileged == true or (.securityContext.capabilities.add // []) != [] or .securityContext.runAsNonRoot != true) | .name] | join(" ")')
if [ -z "$rights" ]; then pass "no IDE container is privileged, adds a capability or runs as root"; else fail "containers with more rights than they should: $rights"; fi
users_of() {
    kubectl -n "$ns" get pods -o json | jq -r --arg name "$1" '.items[] | select([.spec | .. | objects | .secretName?, (.secretKeyRef?, .secretRef?, .secret? | objects | .name)] | index($name)) | .metadata.labels.app // .metadata.name' | tr -d '\r' | sort -u | tr '\n' ' '
}
for use in "stellar-ide-build-tunnel build-tunnel" "stellar-ide-gate-token soropg" "stellar-ide-secrets soropg"; do
    users=$(users_of "${use% *}")
    if [ "$users" = "${use#* } " ]; then pass "only ${use#* } has the Secret ${use% *}"; else fail "the Secret ${use% *} is used by: ${users:-no pod}"; fi
done

# --- The live network policies are the file's, with the build machine's address in place.
if ! address=$(build_machine_address "$ns"); then
    fail "couldn't read the build machine's address from its Secret"
else
    extra=$(extra_denied_addresses "$ns") || fail "couldn't read the Secret stellar-ide-extra-deny"
    file=$(sed "s|cidr: $address_placeholder|cidr: $address/32|" "$here/20-network-policies.yaml" | with_extra_denied "$extra" \
        | kubectl patch --local -f - --type merge -p '{}' -o json \
        | jq -cS -s 'map(if .kind == "List" then .items[] else . end) | map({(.metadata.name): .spec}) | add')
    live=$(kubectl -n "$ns" get networkpolicy -o json | jq -cS 'reduce .items[] as $p ({}; . + {($p.metadata.name): $p.spec})')
    if [ -n "$file" ] && [ "$file" = "$live" ]; then pass "the namespace has exactly the policies in 20-network-policies.yaml"; else fail "the namespace's network policies differ from 20-network-policies.yaml"; fi
fi

# --- What the server and the tunnel can reach.
results=$(kubectl -n "$ns" exec "$pod" -c server -- bash -c '
for t in 1.1.1.1:443 10.43.0.1:443; do timeout 6 bash -c "</dev/tcp/${t%:*}/${t#*:}" 2>/dev/null && echo "$t open" || echo "$t blocked"; done
tls() { timeout 20 openssl s_client -connect "${PORTAL_EGRESS_PROXY:?}" -servername $1 -verify_hostname $1 -verify_return_error </dev/null >/dev/null 2>&1 && echo "proxy:$1 open" || echo "proxy:$1 blocked"; }
for name in stellarsecurityportal.com api.kimi.com github.com; do tls $name; done' 2>&1)
got() { awk -v t="$1" '$1 == t {print $2}' <<<"$results"; }
for t in 1.1.1.1:443 10.43.0.1:443; do
    if [ "$(got $t)" = blocked ]; then pass "the server can't reach $t directly"; else fail "the server reaches $t directly ($(got $t))"; fi
done
for name in stellarsecurityportal.com api.kimi.com; do
    if [ "$(got proxy:$name)" = open ]; then pass "the server reaches $name through the egress proxy"; else fail "the server can't reach $name through the egress proxy"; fi
done
if [ "$(got proxy:github.com)" = blocked ]; then pass "the egress proxy refuses github.com"; else fail "the egress proxy lets the server reach github.com"; fi
results=$(kubectl -n "$ns" exec "$tunnel_pod" -c tunnel -- bash -c 'm=$(cat /etc/build-tunnel/key/host); for t in machine:22 machine:443 1.1.1.1:443 10.43.0.1:443; do h=${t%:*}; [ "$h" != machine ] || h=$m; timeout 6 bash -c "</dev/tcp/$h/${t#*:}" 2>/dev/null && echo "$t open" || echo "$t blocked"; done' 2>&1)
if [ "$(got machine:22)" = open ]; then pass "the tunnel's pod reaches the build machine's SSH"; else fail "the tunnel's pod can't reach the build machine's SSH"; fi
for t in machine:443 1.1.1.1:443 10.43.0.1:443; do
    if [ "$(got $t)" = blocked ]; then pass "the tunnel's pod can't reach $t"; else fail "the tunnel's pod reaches $t"; fi
done

# --- Jobs reach the build machine's gate through the tunnel, and only with the token.
tunnel=tcp://build-tunnel.$ns.svc.cluster.local:7443
report=$(mktemp)
if ! (cd "$repo" && python3 deploy/k8s/gate-job.py request Scout frontend/templates/scout-check/lib.rs) \
    | gate_relay "$pod" "$tunnel" | (cd "$repo" && python3 deploy/k8s/gate-job.py reply) > "$report"; then
    fail "Scout on the known-bad contract: no result through the tunnel"
elif sh "$repo/scripts/scout-check.sh" "$repo/frontend/templates/scout-check/expected.txt" "$report" >/dev/null; then
    pass "Scout through the tunnel reports the known findings on the known-bad contract"
else
    fail "Scout through the tunnel misses findings on the known-bad contract"
fi
rm -f -- "$report"
refusal=$( (cd "$repo" && python3 deploy/k8s/gate-job.py request Scout frontend/templates/scout-check/lib.rs) \
    | gate_relay "$pod" "$tunnel" no-token | (cd "$repo" && python3 deploy/k8s/gate-job.py reply) 2>&1)
case "$refusal" in
    *"didn't accept this server"*) pass "the build machine's gate refuses a request without its token" ;;
    *) fail "the build machine's gate doesn't refuse a request without its token" ;;
esac

# --- From a probe pod, through Traefik: the page, sign-in, and what needs sign-in.
node_address=$(kubectl -n kube-system get service traefik -o jsonpath='{.status.loadBalancer.ingress[0].ip}' 2>/dev/null)
[ -n "$node_address" ] || node_address=$(kubectl get nodes -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}')
probe=verify-probe-$RANDOM
script=$(cat <<SH
r="--resolve $host:443:$node_address --resolve $host:80:$node_address"
echo "control \$(curl -s -o /dev/null --max-time 8 -w '%{http_code}' https://1.1.1.1/)"
echo "page \$(curl -sk \$r --max-time 15 -o /dev/null -w '%{http_code}' $url/)"
echo "cert \$(curl -s \$r --max-time 15 -o /dev/null -w '%{http_code}' $url/)"
echo "csp \$(curl -skI \$r --max-time 15 $url/ | grep -ci "^content-security-policy: default-src 'self'; script-src 'self';")"
for p in / /signed-in.html /docs/; do echo "frame\$p \$(curl -skI \$r --max-time 15 $url\$p | tr -d '\r' | grep -ciE "^content-security-policy: .*; frame-ancestors https://stellarsecurityportal\.com https://www\.stellarsecurityportal\.com\$|^x-frame-options: SAMEORIGIN\$")"; done
echo "me \$(curl -sk \$r --max-time 15 $url/api/auth/me | tr -d ' ')"
echo "login \$(curl -sk \$r --max-time 15 -o /dev/null -w '%{redirect_url}' '$url/auth/login?with=google')"
for p in /compile /test /scout-audit; do echo "post\$p \$(curl -sk \$r --max-time 30 -o /dev/null -w '%{http_code}' -X POST $url\$p -H 'Content-Type: application/json' --data '{}')"; done
for p in /api/stats /admin/stats /admin/stats.csv; do echo "get\$p \$(curl -sk \$r --max-time 15 -o /dev/null -w '%{http_code}' $url\$p)"; done
echo "server8080 \$(curl -s --max-time 6 -o /dev/null -w '%{http_code}' http://soropg-direct:8080/)"
SH
)
server_ip=$(kubectl -n "$ns" get pod "$pod" -o jsonpath='{.status.podIP}')
script=${script//soropg-direct/$server_ip}
overrides=$(jq -cn --arg img "$curl_image" --arg s "$script" '{spec: {automountServiceAccountToken: false, containers: [{name: "p", image: $img, command: ["sh", "-c", $s], securityContext: {runAsNonRoot: true, runAsUser: 100, allowPrivilegeEscalation: false, capabilities: {drop: ["ALL"]}, seccompProfile: {type: "RuntimeDefault"}}}]}}')
kubectl -n "$ns" run "$probe" --image="$curl_image" --restart=Never --overrides="$overrides" >/dev/null
trap 'kubectl -n "$ns" delete pod "$probe" --wait=false >/dev/null 2>&1' EXIT
kubectl -n "$ns" wait --for=jsonpath='{.status.phase}'=Succeeded "pod/$probe" --timeout=180s >/dev/null || fail "the probe pod didn't finish"
results=$(kubectl -n "$ns" logs "$probe" 2>&1)
[ "$(got control)" = 301 ] || [ "$(got control)" = 200 ] || fail "the probe pod can't reach 1.1.1.1, so no blocked result above proves anything"
if [ "$(got page)" = 200 ]; then pass "$url serves the page through Traefik"; else fail "$url answered $(got page) through Traefik"; fi
if [ "$(got cert)" = 200 ]; then pass "$url has a valid certificate"; else note "$url has no valid certificate yet (it is issued once $host resolves to $node_address)"; fi
if [ "$(got csp)" = 1 ]; then pass "the page sends its Content-Security-Policy"; else fail "the page's Content-Security-Policy is missing"; fi
# The app, the page a sign-in window ends on, and the docs (a policy of their own).
for p in / /signed-in.html /docs/; do
    if [ "$(got "frame$p")" = 2 ]; then pass "only the portal's pages may show $p in a frame"; else fail "$p: frame-ancestors or X-Frame-Options is wrong ($(got "frame$p") of 2)"; fi
done
case "$(got me)" in *'"signedIn":false'*) pass "/api/auth/me answers signed out" ;; *) fail "/api/auth/me answered $(got me)" ;; esac
case "$(got login)" in
    https://stellarsecurityportal.com/api/v1/connect/authorize\?*redirect_uri=https%3A%2F%2F$host%2Fauth%2Fcallback*)
        pass "/auth/login leads to the portal, with the way back to $host" ;;
    *) fail "/auth/login doesn't lead to the portal with this IDE's callback" ;;
esac
for p in /compile /test /scout-audit; do
    if [ "$(got post$p)" = 401 ]; then pass "$p needs sign-in (401)"; else fail "$p answered $(got post$p) without sign-in"; fi
done
for p in /api/stats /admin/stats /admin/stats.csv; do
    case "$(got get$p)" in 401|404) pass "$p doesn't answer without sign-in or its token ($(got get$p))" ;; *) fail "$p answered $(got get$p)" ;; esac
done
case "$(got server8080)" in 000) pass "other pods can't reach the server's port" ;; *) fail "the probe pod reaches the server's port directly ($(got server8080))" ;; esac

if [ "$failed" -eq 0 ]; then echo "all checks passed"; else echo "some checks FAILED"; fi
exit "$failed"
