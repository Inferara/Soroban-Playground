#!/usr/bin/env bash
# Checks a running deployment from deploy/k8s against what it is meant to be. Read-only
# except for the short-lived probe containers it starts inside the pod's dind.
#
#   KUBECONFIG=... deploy/k8s/verify.sh [https://stellar-ide.world-access.ru]
set -uo pipefail

ns=stellar-ide
url=${1:-https://stellar-ide.world-access.ru}
failed=0
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; failed=1; }

pod=$(kubectl -n "$ns" get pod -l app=soropg -o jsonpath='{.items[0].metadata.name}')
[ -n "$pod" ] || { echo "no soropg pod"; exit 1; }
echo "pod $pod"
in_dind() { kubectl -n "$ns" exec "$pod" -c dind -- "$@"; }
in_server() { kubectl -n "$ns" exec "$pod" -c server -- "$@"; }
sandbox=$(kubectl -n "$ns" get pod "$pod" -o jsonpath='{.spec.containers[?(@.name=="server")].env[?(@.name=="SANDBOX_IMAGE")].value}')

# Images are pinned by digest.
for image in $(kubectl -n "$ns" get pod "$pod" -o jsonpath='{.spec.initContainers[*].image} {.spec.containers[*].image}'); do
    case "$image" in *@sha256:*) pass "pinned: $image" ;; *) fail "not pinned by digest: $image" ;; esac
done

# The Docker daemon listens on its unix socket only.
listeners=$(in_dind netstat -ltn 2>/dev/null | awk 'NR>2 {print $4}')
if [ -z "$listeners" ]; then pass "dind has no TCP listener"; else fail "dind listens on: $listeners"; fi

# Sandbox containers run in a user namespace: root inside is an unprivileged user outside.
map=$(in_dind docker run --rm --network none --entrypoint cat "$sandbox" /proc/self/uid_map 2>&1 | awk '{print $1, $2}')
if [ "$map" != "0 0" ] && [ -n "$map" ] && [ "${map#0 }" -ge 100000 ] 2>/dev/null; then
    pass "user namespace remap: container root is host uid ${map#0 }"
else
    fail "no user namespace remap (uid_map: $map)"
fi

# Egress from a container with network (like the fetch step): public HTTPS only.
probe() { in_dind docker run --rm --network bridge --entrypoint bash "$sandbox" -c "timeout 6 bash -c '</dev/tcp/$1/$2'" >/dev/null 2>&1; }
for target in 10.43.0.1:443 10.43.0.10:53 192.168.0.55:443 192.168.0.55:10250 192.168.0.1:80 88.201.225.137:443 95.182.119.3:443 1.1.1.1:80; do
    if probe "${target%:*}" "${target#*:}"; then fail "egress to $target is open"; else pass "egress to $target blocked"; fi
done
for target in index.crates.io:443 static.crates.io:443 ghcr.io:443 soroban-testnet.stellar.org:443 friendbot.stellar.org:443; do
    if probe "${target%:*}" "${target#*:}"; then pass "egress to $target open"; else fail "egress to $target blocked"; fi
done

# The server container holds no registry credential.
creds=$(in_server sh -c 'env | grep -c "^DOCKER_CONFIG=" ; ls -a /etc/docker-auth /tmp/.docker 2>/dev/null | grep -c config.json; grep -rls --exclude-dir=proc --exclude-dir=sys --exclude-dir=dev "\"auths\"" / 2>/dev/null | wc -l' | tr '\n' ' ')
if [ "$creds" = "0 0 0 " ]; then pass "no docker config or token file in the server container"; else fail "credential traces in the server container: $creds"; fi

# The page is served over TLS with a valid certificate.
if curl -fsS -o /dev/null "$url/"; then pass "$url serves the page with a valid certificate"; else fail "$url is not reachable with a valid certificate"; fi

exit $failed
