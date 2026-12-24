#!/usr/bin/env bash
# Applies the IDE's network policies and pods to the cluster it is meant for, after checking
# that 10-soropg.yaml is ready to deploy: every image pinned by a real digest, the gate and the
# loader on the same sandbox image (the image ID in images.sh), the registry volume named after
# it, a minimum server commit set in images.sh, and the egress proxy set up with our own
# addresses denied and its port for the server closed to containers. The namespace
# (00-namespace.yaml) is set up by hand.
#
# It only runs against an explicit kubeconfig (KUBECONFIG, one file, never one named for
# production) whose API server is the one named in DEPLOY_API_SERVER, and only into the
# stellar-ide namespace set up by 00-namespace.yaml. It always runs a server-side dry run
# first. Without --apply it stops there; with --apply it applies if the dry run passed.
#
#   KUBECONFIG=<dev kubeconfig> DEPLOY_API_SERVER=<its API server URL> deploy/k8s/apply.sh [--dry-run | --apply]
set -euo pipefail

# No argument or --dry-run: a dry run only. A real apply needs --apply, alone.
usage="usage: KUBECONFIG=... DEPLOY_API_SERVER=... deploy/k8s/apply.sh [--dry-run | --apply]"
mode=dry-run
case "$#:${1-}" in
    0: | 1:--dry-run) ;;
    1:--apply) mode=apply ;;
    *) echo "$usage" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
. "$here/images.sh"
. "$here/build-machine-address.sh"
ns=stellar-ide
manifest=$here/10-soropg.yaml
policies=$here/20-network-policies.yaml
bad=0
refuse() { echo "refused: $*" >&2; bad=1; }
stop() { echo "refused: $*" >&2; exit 1; }

# --- The manifest is ready to deploy.
images=$(awk '$1 == "image:" {print $2}' "$manifest")
for image in $images; do
    [[ "$image" =~ @sha256:[0-9a-f]{64}$ ]] || refuse "not pinned by a digest: $image"
done
# The sandbox image is named by its image ID (the loader loads it into dind).
sandboxes=$(awk '/name: SANDBOX_IMAGE$/ {getline; print $2}' "$manifest" | sort -u)
[ "$(printf '%s\n' "$sandboxes" | wc -l)" -eq 1 ] || refuse "the gate and the loader name different sandbox images"
[[ "$sandbox_config_id" =~ ^sha256:[0-9a-f]{64}$ ]] || refuse "sandbox_config_id in images.sh is not set"
[[ "$sandbox_digest" =~ ^sha256:[0-9a-f]{64}$ ]] || refuse "sandbox_digest in images.sh is not set"
[ "$sandboxes" = "$sandbox_config_id" ] || refuse "SANDBOX_IMAGE $sandboxes is not sandbox_config_id from images.sh"
volume=$(awk '/name: SANDBOX_REGISTRY_VOLUME$/ {getline; print $2}' "$manifest")
config=${sandbox_config_id#sha256:}
[ "$volume" = "soropg-registry-${config:0:12}" ] || refuse "SANDBOX_REGISTRY_VOLUME $volume doesn't match the sandbox image ID"
[[ "$min_server_commit" =~ ^[0-9a-f]{40}$ ]] || refuse "min_server_commit in images.sh is not set"
# Containers with network go through the egress proxy, and the proxy refuses our own public
# addresses (the ones the policies list).
[ -n "$(awk '/name: SANDBOX_EGRESS_PROXY$/ {getline; print $2}' "$manifest")" ] || refuse "SANDBOX_EGRESS_PROXY is not set"
# The gate and the pod's readiness check that the policy is in force (see 10-soropg.yaml).
check_targets=$(awk '/name: EGRESS_CHECK_BLOCKED$/ {getline; sub(/^ *value: */, ""); gsub(/"/, ""); print}' "$manifest")
[ -n "$(tr -d ' ,' <<<"$check_targets")" ] || refuse "EGRESS_CHECK_BLOCKED lists no target"
deny=$(awk '/name: EGRESS_DENY$/ {getline; print $2}' "$manifest")
for own in $(awk '$1 == "-" && $2 ~ /^[0-9.]+\/32$/ {print $2}' "$policies" | sort -u); do
    case ",$deny," in *",$own,"*) ;; *) refuse "EGRESS_DENY doesn't hold $own" ;; esac
done
# The hosts only the server needs are on the proxy's other port, 9443: the server uses that
# port, and dind keeps the containers off it.
[ -n "$(awk '/name: EGRESS_SERVER_ALLOW_HOSTS$/ {getline; print $2}' "$manifest")" ] || refuse "EGRESS_SERVER_ALLOW_HOSTS is not set"
for name in AI_EGRESS_PROXY PORTAL_EGRESS_PROXY; do
    [[ "$(awk '/name: '"$name"'$/ {getline; print $2}' "$manifest")" == *:9443 ]] || refuse "$name doesn't name the proxy's port 9443"
done
grep -qE '^[^#]*iptables -t mangle -I PREROUTING -p tcp --dport \$port -j DROP' "$manifest" && grep -qE '^ *for port in 9443 7443; do' "$manifest" \
    || refuse "dind's start script doesn't keep containers off the proxy's port 9443 and the tunnel's 7443"
others=$(awk '$1 == "namespace:" && $2 != "'"$ns"'" {print $2}' "$manifest" "$policies")
[ -z "$others" ] || refuse "the manifests name other namespaces: $others"
# A minimum MCP package version the pinned server can serve: the server doesn't start with one
# above its own package's version (src/mcp_package.rs), and with one replica that takes the
# whole IDE down. This includes going back to an older image while a minimum is set.
# The manifest is read as YAML (env-value.py), so quoting or inline forms can't hide the value.
min_mcp_status=0
min_mcp_err=$(mktemp)
min_mcp=$(python3 "$here/env-value.py" "$manifest" MCP_MIN_VERSION 2>"$min_mcp_err") || min_mcp_status=$?
min_mcp_error=$(cat "$min_mcp_err")
rm -f -- "$min_mcp_err"
if [ "$min_mcp_status" -eq 2 ] && ! grep -v '^[[:space:]]*#' "$manifest" | grep -q 'MCP_MIN_VERSION'; then
    : # no Python YAML reader here, and the manifest doesn't set it: nothing to check
elif [ "$min_mcp_status" -ne 0 ]; then
    refuse "can't read MCP_MIN_VERSION from $manifest: ${min_mcp_error:-env-value.py failed}"
elif [ -n "$min_mcp" ]; then
    servers=$(awk '$1 == "image:" && $2 ~ /\/soropg-server@/ {print $2}' "$manifest" | sort -u)
    if ! [[ "$min_mcp" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        refuse "MCP_MIN_VERSION $min_mcp isn't a version like 0.2.0"
    elif [ "$(printf '%s\n' "$servers" | grep -c .)" -ne 1 ]; then
        refuse "MCP_MIN_VERSION is set, but the manifest doesn't name exactly one server image"
    elif ! served=$("$here/image-mcp-version.sh" "$servers"); then
        refuse "MCP_MIN_VERSION is set, but the MCP package version of $servers can't be read"
    elif [ "$(printf '%s\n%s\n' "$min_mcp" "$served" | sort -V | tail -n 1)" != "$served" ]; then
        refuse "MCP_MIN_VERSION $min_mcp is above the MCP package in $servers ($served): the server wouldn't start"
    fi
fi
[ "$bad" -eq 0 ] || exit 1

# --- The target is the cluster it is meant for.
[ -n "${KUBECONFIG:-}" ] || stop "set KUBECONFIG to the kubeconfig of the cluster to deploy to (there is no default)"
case "$KUBECONFIG" in *";"*) stop "KUBECONFIG must name one file" ;; esac
[ -f "$KUBECONFIG" ] || stop "no kubeconfig at $KUBECONFIG"
case "$(basename "$KUBECONFIG")" in *prod*) stop "$KUBECONFIG is a production kubeconfig" ;; esac
[ -n "${DEPLOY_API_SERVER:-}" ] || stop "set DEPLOY_API_SERVER to the API server URL of the cluster to deploy to"
server=$(kubectl -n "$ns" config view --minify -o jsonpath='{.clusters[0].cluster.server}')
[ "$server" = "$DEPLOY_API_SERVER" ] || stop "KUBECONFIG points at $server, not $DEPLOY_API_SERVER"
kubectl -n "$ns" get namespace "$ns" -o name >/dev/null || stop "no namespace $ns on $server (apply 00-namespace.yaml first)"
kubectl -n "$ns" get resourcequota "$ns" -o name >/dev/null || stop "namespace $ns on $server has no quota from 00-namespace.yaml"
for secret in stellar-ide-build-tunnel stellar-ide-gate-token; do
    kubectl -n "$ns" get secret "$secret" -o name >/dev/null || stop "namespace $ns on $server has no Secret $secret (see ../build-machine/README.md)"
done
kubectl -n "$ns" get persistentvolumeclaim soropg-stats -o name >/dev/null || stop "namespace $ns on $server has no volume for the usage counts (apply 00-namespace.yaml again)"

# --- The policies with the build machine's address in them.
address=$(build_machine_address "$ns") || stop "the Secret stellar-ide-build-tunnel has no public IPv4 address as its host"
[ "$(grep -cF "cidr: $address_placeholder" "$policies")" -eq 1 ] || stop "$policies doesn't have the placeholder for the build machine's address exactly once"
extra=$(extra_denied_addresses "$ns") || stop "the Secret stellar-ide-extra-deny doesn't hold public IPv4 addresses only"
ready_policies=$(sed "s|cidr: $address_placeholder|cidr: $address/32|" "$policies" | with_extra_denied "$extra")
ready_manifest=$(with_extra_denied "$extra" < "$manifest")

# --- A server-side dry run first; apply only if it passes.
printf '%s\n---\n%s\n' "$ready_policies" "$ready_manifest" | kubectl -n "$ns" apply --dry-run=server -f - || stop "the server-side dry run failed; nothing applied"
if [ "$mode" != apply ]; then
    echo "dry run passed against $server; nothing applied"
    exit 0
fi
printf '%s\n---\n%s\n' "$ready_policies" "$ready_manifest" | kubectl -n "$ns" apply -f -
echo "applied to $server; now run deploy/k8s/verify.sh"
