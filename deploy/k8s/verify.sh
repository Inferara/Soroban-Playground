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
. "$(dirname "$0")/images.sh"

# --- Images are pinned by digest.
proxy_pod=$(kubectl -n "$ns" get pod -l app=egress-proxy -o jsonpath='{.items[0].metadata.name}')
[ -n "$proxy_pod" ] || { echo "no egress-proxy pod"; exit 1; }
echo "egress proxy pod $proxy_pod"
proxy_images=$(kubectl -n "$ns" get pod "$proxy_pod" -o jsonpath='{.spec.containers[*].image}' 2>/dev/null)
tunnel_pod=$(kubectl -n "$ns" get pod -l app=build-tunnel -o jsonpath='{.items[0].metadata.name}')
[ -n "$tunnel_pod" ] || { echo "no build-tunnel pod"; exit 1; }
echo "build tunnel pod $tunnel_pod"
in_tunnel() { kubectl -n "$ns" get pod "$tunnel_pod" -o jsonpath="$1"; }
for image in $(spec '{.spec.initContainers[*].image} {.spec.containers[*].image}') $proxy_images $(in_tunnel '{.spec.initContainers[*].image} {.spec.containers[*].image}'); do
    case "$image" in *@sha256:*) pass "pinned: $image" ;; *) fail "not pinned by digest: $image" ;; esac
done

# --- The sandbox image dind runs is the pinned build: dind has it under the image ID in
# images.sh, and that ID is the config digest of the pinned image on ghcr.io (asked without
# credentials).
if [ "$sandbox" != "$sandbox_config_id" ]; then
    fail "the gate's SANDBOX_IMAGE $sandbox is not sandbox_config_id $sandbox_config_id from images.sh"
elif [ "$(in_dind docker image inspect --format '{{.Id}}' "$sandbox" 2>/dev/null)" != "$sandbox" ]; then
    fail "dind has no image $sandbox"
else
    pass "dind has the sandbox image $sandbox"
fi
registry_token=$(curl -fsS --max-time 15 "https://ghcr.io/token?scope=repository:${sandbox_repo#ghcr.io/}:pull" | jq -r .token)
pinned_config=$(curl -fsS --max-time 15 -H "Authorization: Bearer $registry_token" \
    -H "Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json" \
    "https://ghcr.io/v2/${sandbox_repo#ghcr.io/}/manifests/$sandbox_digest" | jq -r .config.digest)
if [ "$pinned_config" = "$sandbox_config_id" ]; then
    pass "$sandbox_repo@$sandbox_digest has config $sandbox_config_id"
else
    fail "$sandbox_repo@$sandbox_digest has config ${pinned_config:-unknown}, not $sandbox_config_id"
fi

# --- The server and the gate run an image built from a commit on main, no older than
# min_server_commit (images.sh). The image records its commit when it is built.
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

# --- Sandbox containers are below dind's own cgroup, so its CPU and memory limits hold for them.
# dockerd's own processes are in <dind's cgroup>/init.
dind_cgroup=$(in_dind sed -n 's/^0:://p' /proc/1/cgroup 2>/dev/null)
job_cgroup=$(in_dind sh -c '
    id=$(docker run -d --rm --network none --memory 64m --entrypoint sleep "$1" 30) || exit 1
    sed -n "s/^0:://p" "/proc/$(docker inspect -f "{{.State.Pid}}" "$id")/cgroup"
    docker rm -f "$id" >/dev/null' sh "$sandbox" 2>/dev/null)
case "$dind_cgroup" in
    /*/init)
        case "$job_cgroup" in
            "${dind_cgroup%/init}"/jobs/*) pass "sandbox containers are within dind's CPU and memory limits" ;;
            *) fail "a sandbox container's cgroup is ${job_cgroup:-unknown}, not below dind's" ;;
        esac ;;
    *) fail "dind's cgroup is ${dind_cgroup:-unknown}" ;;
esac

# --- The server container holds no registry credential: the pod refers to no secret (pull
# secrets, also ones its ServiceAccount adds; volumes; env) except the server's own AI provider
# keys, and there is no docker config in the server's environment or the usual places.
server_mounts=$(spec '{.spec.containers[?(@.name=="server")].volumeMounts[*].name}')
secret_refs='{.spec.imagePullSecrets[*].name} {.spec.volumes[?(@.secret)].name}'
secret_refs+=' {.spec.volumes[*].projected.sources[*].secret.name} {.spec.volumes[*].csi.nodePublishSecretRef.name}'
secret_refs+=' {.spec.initContainers[*].env[*].valueFrom.secretKeyRef.name} {.spec.containers[*].env[*].valueFrom.secretKeyRef.name}'
secret_refs+=' {.spec.initContainers[*].envFrom[*].secretRef.name} {.spec.containers[*].envFrom[*].secretRef.name}'
# The allowed references: the server container's KIMI_API_KEY, OPENROUTER_API_KEY and
# STATS_TOKEN, each from stellar-ide-secrets under its own name, and its SANDBOX_GATE_TOKEN from
# stellar-ide-gate-token. Anything else, or those Secrets anywhere else (another container, a volume,
# another variable), fails.
ai_key_refs='{range .spec.containers[?(@.name=="server")].env[?(@.valueFrom.secretKeyRef)]}{.name}={.valueFrom.secretKeyRef.name}/{.valueFrom.secretKeyRef.key} {end}'
if ! refs=$(spec "$secret_refs") || ! ai_refs=$(spec "$ai_key_refs"); then
    fail "couldn't read the pod's secret references"
else
    allowed=0
    unexpected=
    for ref in $ai_refs; do
        case "$ref" in
            KIMI_API_KEY=stellar-ide-secrets/KIMI_API_KEY|OPENROUTER_API_KEY=stellar-ide-secrets/OPENROUTER_API_KEY|STATS_TOKEN=stellar-ide-secrets/STATS_TOKEN|SANDBOX_GATE_TOKEN=stellar-ide-gate-token/token)
                allowed=$((allowed + 1)) ;;
            *) unexpected="$unexpected $ref" ;;
        esac
    done
    # Every secret name the pod refers to must be one of the allowed references.
    # shellcheck disable=SC2086 # one name per line
    others=$(printf '%s\n' $refs | grep -vxE 'stellar-ide-(secrets|gate-token)' || true)
    # shellcheck disable=SC2086
    count=$(printf '%s\n' $refs | grep -cxE 'stellar-ide-(secrets|gate-token)' || true)
    if [ -n "$unexpected" ] || [ -n "${others//[[:space:]]/}" ] || [ "$count" -ne "$allowed" ]; then
        fail "the pod refers to secrets other than the server's AI provider keys, stats token and gate token: $refs$unexpected"
    else
        pass "the pod refers to no secret but the server's AI provider keys, stats token and gate token ($allowed)"
    fi
fi
found=$(in_server sh -c 'env | grep -E "^DOCKER_(CONFIG|AUTH)" ; for d in /etc/docker-auth /tmp/.docker /root/.docker /home/*/.docker; do [ -e "$d" ] && echo "$d"; done; true' 2>&1)
if [ -z "$found" ]; then pass "no docker config or credential path in the server container"; else fail "credential traces in the server container: $found"; fi

# --- The server never talks to Docker: it has no socket to the daemon and sends its work to
# the gate. The gate is the only container besides the loader that mounts dind's socket.
case " $server_mounts " in
    *" docker-socket "*) fail "the server mounts the Docker daemon's socket" ;;
    *) pass "the server doesn't mount the Docker daemon's socket" ;;
esac
for c in $(spec '{.spec.initContainers[*].name}'); do
    mounts=$(spec "{.spec.initContainers[?(@.name==\"$c\")].volumeMounts[*].name}")
    case " $mounts " in
        *" docker-socket "*) case "$c" in dind|gate|loader) ;; *) fail "$c mounts the Docker daemon's socket" ;; esac ;;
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

# --- Egress. The namespace holds exactly the IDE's network policies, each as in
# 20-network-policies.yaml: the IDE pod may reach DNS and the egress proxy, nothing else, and
# only the IDE pod may connect to the proxy (see policy-check.sh).
. "$(dirname "$0")/policy-check.sh"
check_live_policies "$ns"

# --- The pod fails closed: the gate's readiness probe checks that the policy is in force, and
# the gate is ready (so it is, right now).
gate_probe=$(spec '{.spec.initContainers[?(@.name=="gate")].readinessProbe.exec.command}')
gate_targets=$(spec '{.spec.initContainers[?(@.name=="gate")].env[?(@.name=="EGRESS_CHECK_BLOCKED")].value}')
if [[ "$gate_probe" == *EGRESS_CHECK_BLOCKED* && "$gate_probe" == *SANDBOX_EGRESS_PROXY* && -n "${gate_targets//[ ,]/}" ]]; then
    pass "the gate's readiness probe checks the policy (blocked: $gate_targets)"
else
    fail "the gate has no readiness probe that checks the policy"
fi
if [ "$(spec '{.status.initContainerStatuses[?(@.name=="gate")].ready}')" = true ]; then
    pass "the gate's policy check passes now"
else
    fail "the gate isn't ready: its policy check doesn't pass"
fi

# The proxy's own settings: its deny list holds our public addresses (the one the IDE's name
# points at among them), and it started with that list and the expected names.
proxy_env() { kubectl -n "$ns" get pod "$proxy_pod" -o jsonpath="{.spec.containers[0].env[?(@.name==\"$1\")].value}"; }
proxy_deny=$(proxy_env EGRESS_DENY)
proxy_hosts=$(proxy_env EGRESS_ALLOW_HOSTS)
server_hosts=$(proxy_env EGRESS_SERVER_ALLOW_HOSTS | tr ',' ' ')
[ -n "${server_hosts// }" ] || fail "the egress proxy has no EGRESS_SERVER_ALLOW_HOSTS"
addresses=$(kubectl -n "$ns" exec "$probe_pod" -- nslookup stellar-ide.world-access.ru 2>/dev/null | awk '/^Address/ && $NF !~ /#/ {print $NF}' | grep -E '^[0-9.]+$')
[ -n "$addresses" ] || fail "stellar-ide.world-access.ru resolved to no address, so the deny list can't be checked"
for address in $addresses; do
    case ",$proxy_deny," in
        *",$address/32,"*) pass "our public address $address is in the egress proxy's EGRESS_DENY" ;;
        *) fail "our public address $address is NOT in the egress proxy's EGRESS_DENY; update 10-soropg.yaml" ;;
    esac
done
proxy_log=$(kubectl -n "$ns" logs "$proxy_pod" 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | grep 'egress proxy listening')
expected_ranges=$(printf '%s\n' "$proxy_deny" | tr ',' '\n' | grep -c .)
for list in sandbox server; do
    started=$(printf '%s\n' "$proxy_log" | grep "list=\"$list\"" | tail -n 1)
    denied_ranges=$(printf '%s\n' "$started" | grep -oE 'denied_ranges=[0-9]+' | cut -d= -f2)
    if [ -z "$started" ]; then
        fail "the egress proxy's log has no start line for the $list list"
    elif [ "${denied_ranges:-0}" -lt 1 ] || [ "$denied_ranges" != "$expected_ranges" ]; then
        fail "the egress proxy's $list list started with ${denied_ranges:-no} denied ranges, not the $expected_ranges in EGRESS_DENY"
    else
        pass "the egress proxy's $list list started with its $denied_ranges denied ranges"
    fi
done

# The controls only mean something if the probe pod itself has network.
if from_probe index.crates.io 443; then
    pass "the probe pod reaches a known-open target, so its controls count"
else
    fail "the probe pod can't reach index.crates.io:443, so no blocked result below proves anything"
fi

# Direct egress from a container with network (like the fetch step), without the proxy: the
# cluster, the node, the router, our own addresses, any public address, GitHub and even the
# allowed hosts are all blocked. (The node's other ports are checked by the policy above, not
# dialled.)
from_sandbox() { in_dind docker run --rm --network bridge --entrypoint bash "$sandbox" -c "timeout 6 bash -c '</dev/tcp/$1/$2'" >/dev/null 2>&1; }
proxy_ip=$(kubectl -n "$ns" get pod "$proxy_pod" -o jsonpath='{.status.podIP}')
for target in 10.43.0.1:443 192.168.0.55:443 192.168.0.55:22 192.168.0.55:6443 192.168.0.55:10250 \
    192.168.0.1:80 192.168.0.1:443 88.201.225.137:443 95.182.119.3:443 1.1.1.1:443 1.1.1.1:80 \
    140.82.121.34:443 index.crates.io:443 soroban-testnet.stellar.org:443; do
    host=${target%:*} port=${target#*:}
    if ! from_probe "$host" "$port"; then
        note "egress to $target: not reachable even without the policy, so it proves nothing"
    elif from_sandbox "$host" "$port"; then
        fail "egress to $target is open"
    else
        pass "egress to $target blocked (reachable without the policy)"
    fi
done
if from_probe "$proxy_ip" 8443 || from_probe "$proxy_ip" 9443; then
    fail "a pod other than the IDE reaches the egress proxy"
else
    pass "other pods can't reach the egress proxy"
fi

# Through the proxy, as the gate sets it up (--add-host to the proxy's Service): a TLS
# handshake with each allowed host succeeds (with the real certificate), and with anything
# else it fails, the hosts only the server may reach among them. That a listed name resolving
# to a refused address is refused is covered by the proxy's unit tests.
proxy_service=$(kubectl -n "$ns" get service egress-proxy -o jsonpath='{.spec.clusterIP}')
allowed=$(printf '%s\n' "$proxy_hosts" | tr ',' ' ')
refused="github.com example.com index.crates.io.example.com $server_hosts"
add_hosts=$(for name in $allowed $refused; do printf -- '--add-host %s:%s ' "$name" "$proxy_service"; done)
handshake='
import socket, ssl, sys
proxy = sys.argv[1]
def tls(name):
    ctx = ssl.create_default_context()
    if name is None:
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
    try:
        with socket.create_connection((name or proxy, 443), timeout=10) as raw:
            with ctx.wrap_socket(raw, server_hostname=name):
                return "open"
    except Exception:
        return "refused"
for name in sys.argv[2:]:
    print(name, tls(name))
print("no-server-name", tls(None))
'
# shellcheck disable=SC2086
results=$(in_dind docker run --rm --network bridge $add_hosts --entrypoint python3 "$sandbox" \
    -c "$handshake" "$proxy_service" $allowed $refused 2>&1)
for name in $allowed; do
    case "$(printf '%s\n' "$results" | awk -v n="$name" '$1 == n {print $2}')" in
        open) pass "through the proxy: $name is reachable" ;;
        *) fail "through the proxy: $name is not reachable" ;;
    esac
done
for name in $refused no-server-name; do
    case "$(printf '%s\n' "$results" | awk -v n="$name" '$1 == n {print $2}')" in
        refused) pass "through the proxy: $name is refused" ;;
        *) fail "through the proxy: $name is not refused ($(printf '%s\n' "$results" | grep "^$name " || echo no answer))" ;;
    esac
done

# The proxy's other port, 9443, is the server's. A sandbox container that connects straight to
# it, by the Service's address (the one --add-host gives it) or the pod's, gets nowhere. Two
# controls: the same container connects to the proxy's port for containers at both addresses,
# and the server connects to 9443 at both.
raw='
import socket, sys
for target in sys.argv[1:]:
    host, port = target.rsplit(":", 1)
    try:
        socket.create_connection((host, int(port)), timeout=6).close()
        print(target, "open")
    except OSError:
        print(target, "blocked")
'
results=$(in_dind docker run --rm --network bridge --entrypoint python3 "$sandbox" -c "$raw" \
    "$proxy_service:443" "$proxy_ip:8443" "$proxy_service:9443" "$proxy_ip:9443" 2>&1)
raw_result() { printf '%s\n' "$results" | awk -v t="$1" '$1 == t {print $2}'; }
from_server() { in_server timeout 6 bash -c "</dev/tcp/$1/$2" >/dev/null 2>&1; }
for pair in "$proxy_service 443 the Service's address" "$proxy_ip 8443 the pod's address"; do
    read -r address control where <<<"$pair"
    if [ "$(raw_result "$address:$control")" != open ]; then
        fail "a sandbox container can't reach the egress proxy on $control, so a blocked 9443 at $where proves nothing"
    elif ! from_server "$address" 9443; then
        fail "the server can't reach the egress proxy on 9443 at $where"
    elif [ "$(raw_result "$address:9443")" = blocked ]; then
        pass "a sandbox container can't reach the egress proxy's port for the server at $where"
    else
        fail "a sandbox container reaches the egress proxy's port for the server at $where"
    fi
done

# --- The tunnel to the build machine: only the IDE's server reaches it (not the sandbox containers,
# nor another pod), it has its own key and no other secret, and no one else has that key.
tunnel=tcp://build-tunnel.$ns.svc.cluster.local:7443
# Native programs (python3 on Windows) get no path conversion here (MSYS_NO_PATHCONV), so they
# only see relative paths, and the shell opens every other file for them.
repo=$(cd "$(dirname "$0")/../.." && pwd)
. "$repo/deploy/k8s/gate-relay.sh"
tunnel_ip=$(in_tunnel '{.status.podIP}')
tunnel_service=$(kubectl -n "$ns" get service build-tunnel -o jsonpath='{.spec.clusterIP}')
if from_probe "$tunnel_ip" 7443; then fail "a pod other than the IDE reaches the tunnel"; else pass "other pods can't reach the tunnel"; fi
results=$(in_dind docker run --rm --network bridge --entrypoint python3 "$sandbox" -c "$raw" "$tunnel_service:7443" "$tunnel_ip:7443" 2>&1)
for address in "$tunnel_service" "$tunnel_ip"; do
    if ! from_server "$address" 7443; then
        fail "the server can't reach the tunnel at $address"
    elif [ "$(raw_result "$address:7443")" = blocked ]; then
        pass "the server reaches the tunnel at $address, and a sandbox container can't"
    else
        fail "a sandbox container reaches the tunnel at $address"
    fi
done
# Who uses a Secret, however: a volume (projected ones too), a variable, or a pull secret.
users_of() {
    kubectl -n "$ns" get pods -o json | jq -r --arg name "$1" '.items[] | select([.spec | .. | objects | .secretName?, (.secretKeyRef?, .secretRef?, .secret? | objects | .name)] + [.spec.imagePullSecrets[]?.name] | index($name)) | .metadata.labels.app // .metadata.name' | tr -d '\r' | sort -u | tr '\n' ' '
}
for use in "stellar-ide-build-tunnel build-tunnel" "stellar-ide-gate-token soropg"; do
    users=$(users_of "${use% *}")
    if [ "$users" = "${use#* } " ]; then pass "only ${use#* } has the Secret ${use% *}"; else fail "the Secret ${use% *} is used by: ${users:-no pod}"; fi
done
# The tunnel's pod reaches SSH on the build machine and nothing else (its own firewall, then the
# policy). A target counts as blocked only if the pod itself says so, and another pod reaches it. The
# machine's address isn't printed: "machine" stands for it.
address=$(build_machine_address "$ns") || fail "couldn't read the build machine's address from its Secret"
results=$(kubectl -n "$ns" exec -i "$tunnel_pod" -c tunnel -- bash -s <<'SH' 2>&1
machine=$(cat /etc/build-tunnel/key/host)
for target in machine:22 machine:443 machine:7443 1.1.1.1:443 1.1.1.1:53 140.82.121.3:22 140.82.121.3:443; do
    host=${target%:*}
    [ "$host" != machine ] || host=$machine
    if timeout 6 bash -c "</dev/tcp/$host/${target#*:}" 2>/dev/null; then echo "$target open"; else echo "$target blocked"; fi
done
SH
)
if [ "$(raw_result machine:22)" = open ]; then pass "the tunnel's pod reaches the build machine's SSH"; else fail "the tunnel's pod can't reach the build machine's SSH"; fi
for target in machine:443 machine:7443 1.1.1.1:443 1.1.1.1:53 140.82.121.3:22 140.82.121.3:443; do
    host=${target%:*}
    [ "$host" != machine ] || host=$address
    if [ "$(raw_result "$target")" != blocked ]; then
        fail "the tunnel's pod reaches $target, or couldn't be asked ($(raw_result "$target"))"
    elif ! from_probe "$host" "${target#*:}"; then
        # The machine lets no one else in, so nothing else can be said of it.
        case "$target" in
            machine:*) note "the tunnel's pod can't reach $target, and no other pod can either" ;;
            *) fail "the probe pod can't reach $target, so a blocked result proves nothing" ;;
        esac
    else
        pass "the tunnel's pod can't reach $target"
    fi
done
# The firewall is the init container's: the tunnel's container can't change it.
rights=$(in_tunnel '{range .spec.containers[*]}{.name}={.securityContext.runAsNonRoot}/{.securityContext.allowPrivilegeEscalation}/{.securityContext.privileged}/{.securityContext.capabilities.drop}/{.securityContext.capabilities.add} {end}{.spec.hostNetwork}')
if [ "$rights" = 'tunnel=true/false//["ALL"]/ ' ]; then
    pass "the tunnel's container runs without root or any capability"
else
    fail "the tunnel's container has other rights than it should: $rights"
fi
# The build machine's gate runs nothing without the token. (gate-job.py fails on a refusal, so
# its output is read whole rather than through a pipe that pipefail would judge by it.)
refusal=$( (cd "$repo" && python3 deploy/k8s/gate-job.py request Scout frontend/templates/scout-check/lib.rs) \
    | gate_relay "$pod" "$tunnel" no-token | (cd "$repo" && python3 deploy/k8s/gate-job.py reply) 2>&1)
case "$refusal" in
    *"didn't accept this server"*) pass "the build machine's gate refuses a request without its token" ;;
    *) fail "the build machine's gate doesn't refuse a request without its token: $(tail -n 1 <<<"$refusal")" ;;
esac
tunnel_secrets=$(in_tunnel '{.spec.volumes[*].secret.secretName} {.spec.containers[*].env[*].valueFrom.secretKeyRef.name} {.spec.containers[*].envFrom[*].secretRef.name}')
if [ "${tunnel_secrets// /}" = stellar-ide-build-tunnel ]; then pass "the tunnel's pod has no other secret"; else fail "the tunnel's pod refers to: $tunnel_secrets"; fi

# --- The server goes through the egress proxy's port for it: both of its settings name it, each of its hosts answers
# there with its real certificate, and the containers' hosts don't.
for name in AI_EGRESS_PROXY PORTAL_EGRESS_PROXY; do
    value=$(spec "{.spec.containers[?(@.name==\"server\")].env[?(@.name==\"$name\")].value}")
    case "$value" in
        *:9443) pass "the server's $name is the egress proxy's port for the server" ;;
        *) fail "the server's $name is \"$value\", not the egress proxy's port 9443" ;;
    esac
done
server_tls() {
    in_server timeout 20 bash -c \
        "openssl s_client -connect $proxy_service:9443 -servername $1 -verify_hostname $1 -verify_return_error </dev/null" >/dev/null 2>&1
}
for name in $server_hosts; do
    if server_tls "$name"; then pass "from the server: $name is reachable"; else fail "from the server: $name is not reachable"; fi
done
for name in $allowed github.com; do
    if server_tls "$name"; then fail "from the server's port: $name is not refused"; else pass "from the server's port: $name is refused"; fi
done

# --- The page is served with a valid certificate.
if curl -fsS --max-time 15 "$url/" >/dev/null; then pass "$url serves the page with a valid certificate"; else fail "$url is not reachable with a valid certificate"; fi

# --- The page runs only its own scripts (src/csp.rs), and loads no third-party code.
# (A HEAD request: on Windows, curl can't write to /dev/null under MSYS_NO_PATHCONV.)
page_headers=$(curl -fsSI --max-time 15 "$url/" | tr -d '\r' || true)
page_body=$(curl -fsS --max-time 15 "$url/" || true)
if printf '%s\n' "$page_headers" | grep -qi "^content-security-policy: default-src 'self'; script-src 'self';" \
    && ! printf '%s' "$page_body" | grep -qE 'cdn\.jsdelivr|cdnjs|unpkg'; then
    pass "the page sends its Content-Security-Policy and loads no third-party scripts"
else
    fail "the page's Content-Security-Policy is missing or it loads third-party scripts"
fi

# --- Only the portal's pages may show the IDE in a frame (src/csp.rs FRAME_ANCESTORS): the app,
# the page a sign-in window ends on, and the docs, which have a policy of their own.
frame_ancestors='frame-ancestors https://stellarsecurityportal\.com https://www\.stellarsecurityportal\.com$'
for path in / /signed-in.html /docs/; do
    headers=$(curl -fsSI --max-time 15 "$url$path" | tr -d '\r' || true)
    if printf '%s\n' "$headers" | grep -qiE "^content-security-policy: .*; $frame_ancestors" \
        && printf '%s\n' "$headers" | grep -qi '^x-frame-options: SAMEORIGIN$'; then
        pass "$path may be shown in a frame only by the portal"
    else
        fail "$path: frame-ancestors or X-Frame-Options is wrong"
    fi
done

# --- The usage counts (src/stats.rs) only open to the token: without one, 404 (not set up)
# or 401 (set up), never the counts.
stats_status=$(curl -s -o /dev/null -w '%{http_code}' --max-time 15 "$url/api/stats" || true)
case "$stats_status" in
    401|404) pass "/api/stats doesn't answer without its token ($stats_status)" ;;
    *) fail "/api/stats answered $stats_status without a token" ;;
esac
# They are kept on a volume only the server mounts, and the server can read and write there.
stats_mounts=
for kind in initContainers containers; do
    for c in $(spec "{.spec.$kind[*].name}"); do
        mounts=$(spec "{.spec.$kind[?(@.name==\"$c\")].volumeMounts[*].name}")
        case " $mounts " in *" stats "*) stats_mounts="$stats_mounts $c" ;; esac
    done
done
if [ "$stats_mounts" = " server" ]; then pass "only the server mounts the usage counts"; else fail "the usage counts are mounted by:${stats_mounts:- nothing}"; fi
if in_server bash -c 'f=$STATS_FILE; [ -n "$f" ] && { [ ! -e "$f" ] || [ -r "$f" ]; } && [ -w "$(dirname "$f")" ]'; then
    pass "the server can keep the usage counts in its STATS_FILE"
else
    fail "the server can't keep the usage counts in its STATS_FILE"
fi
if ! server_log=$(kubectl -n "$ns" logs "$pod" -c server); then
    fail "can't read the server's log"
elif grep -qE "usage counts: .*(memory only|putting it aside|can't write)" <<<"$server_log"; then
    fail "the server had trouble with its STATS_FILE (see \"usage counts\" in its log)"
else
    pass "the server reports no trouble with its STATS_FILE"
fi
# The usage page is for signed-in portal admins: 401 without sign-in (404 with sign-in off, or
# in an image without the page).
for path in /admin/stats /admin/stats.csv; do
    status=$(curl -s -o /dev/null -w '%{http_code}' --max-time 15 "$url$path" || true)
    case "$status" in
        401|404) pass "$path doesn't answer without sign-in ($status)" ;;
        *) fail "$path answered $status without sign-in" ;;
    esac
done

# --- Sign-in: jobs, the AI assistant and the MCP bridge need it, and /auth/login leads to the
# portal, with the way back to this IDE.
json_status() { curl -s -o /dev/null -w '%{http_code}' --max-time 30 -X POST "$url$1" -H 'Content-Type: application/json' --data "$2" || true; }
for route in /compile /test /scout-audit; do
    status=$(json_status "$route" '{"code":"x","files":{"Cargo.toml":"x","src/lib.rs":"x"}}')
    if [ "$status" = 401 ]; then pass "$route needs sign-in (401)"; else fail "$route answered $status without sign-in, not 401"; fi
done
login_to=$(curl -s -o /dev/null -w '%{redirect_url}' --max-time 15 "$url/auth/login?with=google" || true)
case "$login_to" in
    https://stellarsecurityportal.com/*redirect_uri=https%3A%2F%2Fstellar-ide.world-access.ru%2Fauth%2Fcallback*)
        pass "/auth/login leads to the portal, with the way back to this IDE" ;;
    *) fail "/auth/login doesn't lead to the portal with this IDE's callback" ;;
esac

# --- Scout really analyses contracts: the live sandbox's Scout, run on the known-bad contract
# (frontend/templates/scout-check), reports every finding in its expected.txt. A Scout that
# can't analyse prints "0 findings" or an error instead. Takes a minute or two. The public route
# needs a signed-in user, so the job goes straight to the gate, from the server container.
# Both gates, the pod's own and the build machine's; the server uses one of them.
note "the server's jobs go to $(spec '{.spec.containers[?(@.name=="server")].env[?(@.name=="SANDBOX_GATE_SOCKET")].value}')"
scout_report=$(mktemp)
for gate in /var/run/gate/gate.sock "$tunnel"; do
    if ! (cd "$repo" && python3 deploy/k8s/gate-job.py request Scout frontend/templates/scout-check/lib.rs) \
        | gate_relay "$pod" "$gate" | (cd "$repo" && python3 deploy/k8s/gate-job.py reply) > "$scout_report"; then
        fail "Scout on the known-bad contract: no result from the gate at $gate"
    elif sh "$repo/scripts/scout-check.sh" "$repo/frontend/templates/scout-check/expected.txt" "$scout_report" >/dev/null; then
        pass "Scout at $gate reports $(tr -d '\r' < "$repo/frontend/templates/scout-check/expected.txt" | tr '\n' ' ')on the known-bad contract"
    else
        fail "Scout at $gate misses findings on the known-bad contract: $(tail -n 5 "$scout_report" | tr '\n' ' ')"
    fi
done
rm -f "$scout_report"

exit $failed
