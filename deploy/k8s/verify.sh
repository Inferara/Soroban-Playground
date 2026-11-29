#!/usr/bin/env bash
# Checks a running deployment from deploy/k8s against what it is meant to be. Read-only except
# for short-lived probe containers: some inside the pod's dind, and one probe pod in the
# namespace (not selected by the IDE's network policies) used for the ingress check and as a
# control for every "blocked" result.
#
#   KUBECONFIG=... deploy/k8s/verify.sh [https://stellar-ide.world-access.ru]
set -uo pipefail
# Git Bash on Windows would otherwise turn the container paths below into Windows paths.
export MSYS_NO_PATHCONV=1

ns=stellar-ide
url=${1:-https://stellar-ide.world-access.ru}
curl_image=curlimages/curl@sha256:935d9100e9ba842cdb060de42472c7ca90cfe9a7c96e4dacb55e79e560b3ff40
failed=0
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; failed=1; }
note() { echo "--    $*"; }

pod=$(kubectl -n "$ns" get pod -l app=soropg -o jsonpath='{.items[0].metadata.name}')
[ -n "$pod" ] || { echo "no soropg pod"; exit 1; }
echo "pod $pod"
spec() { kubectl -n "$ns" get pod "$pod" -o jsonpath="$1"; }
in_dind() { kubectl -n "$ns" exec "$pod" -c dind -- "$@"; }
in_server() { kubectl -n "$ns" exec "$pod" -c server -- "$@"; }
sandbox=$(spec '{.spec.initContainers[?(@.name=="gate")].env[?(@.name=="SANDBOX_IMAGE")].value}')
pod_ip=$(spec '{.status.podIP}')

# --- Images are pinned by digest, including the sandbox image the server starts.
for image in $(spec '{.spec.initContainers[*].image} {.spec.containers[*].image}') "$sandbox"; do
    case "$image" in *@sha256:*) pass "pinned: $image" ;; *) fail "not pinned by digest: $image" ;; esac
done

# --- The server and the gate run an image built from a commit on main, no older than
# min_server_commit (images.sh). The image records its commit when it is built.
. "$(dirname "$0")/images.sh"
server_commit=$(in_server cat /usr/local/share/soropg-source-commit 2>/dev/null)
gate_commit=$(kubectl -n "$ns" exec "$pod" -c gate -- cat /usr/local/share/soropg-source-commit 2>/dev/null)
if ! [[ "$min_server_commit" =~ ^[0-9a-f]{40}$ ]]; then
    fail "min_server_commit in images.sh is not set"
elif ! [[ "$server_commit" =~ ^[0-9a-f]{40}$ ]]; then
    fail "the server image doesn't say which commit it was built from (${server_commit:-nothing})"
elif [ "$gate_commit" != "$server_commit" ]; then
    fail "the gate runs commit ${gate_commit:-unknown}, the server $server_commit"
elif ! git -C "$(dirname "$0")" fetch -q "$source_repo" "$source_branch" 2>/dev/null; then
    fail "could not fetch $source_branch from $source_repo to check the server commit"
elif ! git -C "$(dirname "$0")" merge-base --is-ancestor "$server_commit" FETCH_HEAD 2>/dev/null; then
    fail "server commit $server_commit is not on $source_branch"
elif ! git -C "$(dirname "$0")" merge-base --is-ancestor "$min_server_commit" "$server_commit"; then
    fail "server commit $server_commit is older than $min_server_commit"
else
    pass "server and gate run commit $server_commit, on $source_branch and no older than ${min_server_commit:0:12}"
fi

# --- The Docker daemon listens on its unix socket only. The pod's containers share one network
# namespace, so the server's own port 8080 shows up here too and is left out.
if listening=$(in_dind netstat -ltn 2>&1); then
    tcp=$(printf '%s\n' "$listening" | awk '$1 ~ /^tcp/ && $4 !~ /:8080$/ {print $4}')
    if [ -z "$tcp" ]; then pass "dind has no TCP listener"; else fail "dind listens on: $tcp"; fi
else
    fail "could not list dind's listeners: $listening"
fi

# --- Sandbox containers run in a user namespace: root inside is an unprivileged user outside.
map=$(in_dind docker run --rm --network none --entrypoint cat "$sandbox" /proc/self/uid_map 2>&1 | awk 'NR==1 {print $1, $2}')
host_uid=${map#0 }
if [ "${map%% *}" = "0" ] && [ "$host_uid" -ge 100000 ] 2>/dev/null; then
    pass "user namespace remap: container root is host uid $host_uid"
else
    fail "no user namespace remap (uid_map: $map)"
fi

# --- The server container holds no registry credential: the pod refers to no secret (pull
# secrets, also ones its ServiceAccount adds; volumes; env), and there is no docker config in
# the server's environment or the usual places.
server_mounts=$(spec '{.spec.containers[?(@.name=="server")].volumeMounts[*].name}')
secret_refs='{.spec.imagePullSecrets[*].name} {.spec.volumes[?(@.secret)].name}'
secret_refs+=' {.spec.volumes[*].projected.sources[*].secret.name} {.spec.volumes[*].csi.nodePublishSecretRef.name}'
secret_refs+=' {.spec.initContainers[*].env[*].valueFrom.secretKeyRef.name} {.spec.containers[*].env[*].valueFrom.secretKeyRef.name}'
secret_refs+=' {.spec.initContainers[*].envFrom[*].secretRef.name} {.spec.containers[*].envFrom[*].secretRef.name}'
if ! refs=$(spec "$secret_refs"); then
    fail "couldn't read the pod's secret references"
elif [ -z "${refs// /}" ]; then
    pass "the pod refers to no secret"
else
    fail "the pod refers to secrets: $refs"
fi
found=$(in_server sh -c 'env | grep -E "^DOCKER_(CONFIG|AUTH)" ; for d in /etc/docker-auth /tmp/.docker /root/.docker /home/*/.docker; do [ -e "$d" ] && echo "$d"; done; true' 2>&1)
if [ -z "$found" ]; then pass "no docker config or credential path in the server container"; else fail "credential traces in the server container: $found"; fi

# --- The server never talks to Docker: it has no socket to the daemon and sends its work to
# the gate. The gate is the only container besides the puller that mounts dind's socket.
case " $server_mounts " in
    *" docker-socket "*) fail "the server mounts the Docker daemon's socket" ;;
    *) pass "the server doesn't mount the Docker daemon's socket" ;;
esac
for c in $(spec '{.spec.initContainers[*].name}'); do
    mounts=$(spec "{.spec.initContainers[?(@.name==\"$c\")].volumeMounts[*].name}")
    case " $mounts " in
        *" docker-socket "*) case "$c" in dind|gate|puller) ;; *) fail "$c mounts the Docker daemon's socket" ;; esac ;;
    esac
done
server_env=$(spec '{.spec.containers[?(@.name=="server")].env[*].name}')
case " $server_env " in
    *" SANDBOX_GATE_SOCKET "*) pass "the server sends its sandbox work to the gate" ;;
    *) fail "the server has no SANDBOX_GATE_SOCKET" ;;
esac
case " $server_env " in
    *" DOCKER_HOST "*) fail "the server has a DOCKER_HOST" ;;
    *) pass "the server has no DOCKER_HOST" ;;
esac
if in_server docker info >/dev/null 2>&1; then fail "the server container can reach a Docker daemon"; else pass "the server container can't reach any Docker daemon"; fi

# --- A probe pod outside the IDE's network policies: the ingress check, and the control for
# every egress probe (a target counts as blocked only if this pod can reach it).
probe_pod=verify-probe-$RANDOM
kubectl -n "$ns" run "$probe_pod" --image="$curl_image" --restart=Never --command -- sleep 600 >/dev/null
trap 'kubectl -n "$ns" delete pod "$probe_pod" --wait=false >/dev/null 2>&1' EXIT
kubectl -n "$ns" wait --for=condition=Ready "pod/$probe_pod" --timeout=120s >/dev/null || fail "probe pod did not start"
from_probe() { kubectl -n "$ns" exec "$probe_pod" -- nc -z -w 5 "$1" "$2" >/dev/null 2>&1; }

# Ingress: only Traefik may connect to the server.
if from_probe "$pod_ip" 8080; then fail "a pod other than Traefik reaches the server on 8080"; else pass "other pods can't reach the server on 8080"; fi
if kubectl -n "$ns" exec "$probe_pod" -- curl -fsS -o /dev/null --max-time 10 "$url/"; then
    pass "the server answers through Traefik"
else
    fail "the server doesn't answer through Traefik"
fi

# Containers dind starts can't reach the server's port inside the pod (the server itself is
# up: dind reaches it on loopback).
if in_dind wget -q -O /dev/null http://127.0.0.1:8080/ 2>/dev/null; then
    if in_dind docker run --rm --network bridge --entrypoint bash "$sandbox" -c "timeout 6 bash -c '</dev/tcp/$pod_ip/8080'" >/dev/null 2>&1; then
        fail "a sandbox container reaches the server on $pod_ip:8080"
    else
        pass "sandbox containers can't reach the server's port"
    fi
else
    fail "the server doesn't answer on 127.0.0.1:8080 inside the pod"
fi

# The egress deny list holds our own public address: the one the IDE's name points at.
denied=$(kubectl -n "$ns" get networkpolicy soropg-egress -o jsonpath='{.spec.egress[*].to[*].ipBlock.except}')
addresses=$(kubectl -n "$ns" exec "$probe_pod" -- nslookup stellar-ide.world-access.ru 2>/dev/null | awk '/^Address/ && $NF !~ /#/ {print $NF}' | grep -E '^[0-9.]+$')
[ -n "$addresses" ] || fail "stellar-ide.world-access.ru resolved to no address, so the deny list can't be checked"
for address in $addresses; do
    case "$denied" in
        *"$address/32"*) pass "our public address $address is in the egress deny list" ;;
        *) fail "our public address $address is NOT in the egress deny list; update 20-network-policies.yaml" ;;
    esac
done

# The controls only mean something if the probe pod itself has network.
if from_probe index.crates.io 443; then
    pass "the probe pod reaches a known-open target, so its controls count"
else
    fail "the probe pod can't reach index.crates.io:443, so no blocked result below proves anything"
fi

# Egress from a container with network (like the fetch step): cluster, node, router and VPN-exit
# addresses are blocked.
node_gateway=10.42.0.1
from_sandbox() { in_dind docker run --rm --network bridge --entrypoint bash "$sandbox" -c "timeout 6 bash -c '</dev/tcp/$1/$2'" >/dev/null 2>&1; }
for target in 10.43.0.1:443 192.168.0.55:443 192.168.0.55:22 192.168.0.55:6443 192.168.0.55:10250 \
    $node_gateway:22 $node_gateway:443 $node_gateway:6443 $node_gateway:10250 \
    192.168.0.1:80 192.168.0.1:443 95.182.119.3:443; do
    host=${target%:*} port=${target#*:}
    if ! from_probe "$host" "$port"; then
        note "egress to $target: not reachable even without the policy, so it proves nothing"
    elif from_sandbox "$host" "$port"; then
        fail "egress to $target is open"
    else
        pass "egress to $target blocked (reachable without the policy)"
    fi
done
for target in index.crates.io:443 static.crates.io:443 ghcr.io:443 soroban-testnet.stellar.org:443 friendbot.stellar.org:443; do
    if from_sandbox "${target%:*}" "${target#*:}"; then pass "egress to $target open"; else fail "egress to $target blocked"; fi
done

# --- The page is served with a valid certificate.
if curl -fsS --max-time 15 "$url/" >/dev/null; then pass "$url serves the page with a valid certificate"; else fail "$url is not reachable with a valid certificate"; fi

exit $failed
