#!/usr/bin/env bash
# Applies the IDE's pods and network policies to the portal's cluster, after checking that
# 10-ide.yaml is ready: every image pinned by a digest and the same server image as
# ../k8s/10-soropg.yaml, nothing outside the stellar-ide namespace, only the kinds the IDE is made
# of and only its own host name, and the namespace, its quota
# and the Secrets already there (00-namespace.yaml and secrets.template.yaml, see README.md).
# It always runs a server-side dry run first; with --apply it then applies.
#
#   deploy/portal/apply.sh <kubeconfig> <its API server URL> [--dry-run | --apply]
set -euo pipefail

usage="usage: deploy/portal/apply.sh <kubeconfig> <API server URL> [--dry-run | --apply]"
[ "$#" -ge 2 ] && [ "$#" -le 3 ] || { echo "$usage" >&2; exit 2; }
kubeconfig=$1 api_server=$2 mode=dry-run
case "${3:-}" in "" | --dry-run) ;; --apply) mode=apply ;; *) echo "$usage" >&2; exit 2 ;; esac
[ -f "$kubeconfig" ] || { echo "no kubeconfig at $kubeconfig" >&2; exit 2; }
export KUBECONFIG=$kubeconfig

here=$(cd "$(dirname "$0")" && pwd)
. "$here/../k8s/build-machine-address.sh"
ns=stellar-ide
ide_host=ide.stellarsecurityportal.com
allowed_kinds="Deployment Service PersistentVolumeClaim Ingress ConfigMap NetworkPolicy"
manifest=$here/10-ide.yaml
policies=$here/20-network-policies.yaml
bad=0
refuse() { echo "refused: $*" >&2; bad=1; }
stop() { echo "refused: $*" >&2; exit 1; }

# --- The manifests are ready.
for image in $(awk '$1 == "image:" {print $2}' "$manifest"); do
    [[ "$image" =~ @sha256:[0-9a-f]{64}$ ]] || refuse "not pinned by a digest: $image"
done
dev_server=$(awk '$1 == "image:" && $2 ~ /\/soropg-server@/ {print $2}' "$here/../k8s/10-soropg.yaml" | sort -u)
here_server=$(awk '$1 == "image:" && $2 ~ /\/soropg-server@/ {print $2}' "$manifest" | sort -u)
[ "$(printf '%s\n' "$here_server" | grep -c .)" -eq 1 ] || refuse "10-ide.yaml names more than one server image"
[ "$here_server" = "$dev_server" ] || refuse "10-ide.yaml runs $here_server, ../k8s/10-soropg.yaml $dev_server"
others=$(awk '$1 == "namespace:" && $2 != "'"$ns"'" {print $2}' "$manifest" "$policies")
[ -z "$others" ] || refuse "the manifests name other namespaces: $others"
# Only the kinds the IDE is made of: the deploying account could make others in the namespace.
for kind in $(awk '/^kind:/ {print $2}' "$manifest" "$policies" | sort -u); do
    case " $allowed_kinds " in *" $kind "*) ;; *) refuse "the manifests have a $kind, which the IDE doesn't use" ;; esac
done
# Only the IDE's host name: the account's admin role could ask the cluster's certificate issuer
# for any name, and Traefik would route it here.
names=$(awk '
    /^[[:space:]]*(- )?host:/ { sub(/.*host:[[:space:]]*/, ""); print; next }
    /^[[:space:]]*(hosts|dnsNames):[[:space:]]*$/ { list = 1; indent = match($0, /[^ ]/); next }
    list && /^[[:space:]]*- / && match($0, /[^ ]/) >= indent { sub(/^[[:space:]]*- [[:space:]]*/, ""); print; next }
    { list = 0 }' "$manifest"; { grep -o 'Host(`[^`]*`)' "$manifest" || true; } | sed 's/^Host(`//; s/`)$//')
[ -n "$names" ] || refuse "10-ide.yaml names no host"
for name in $(printf '%s
' "$names" | tr -d '"'"'"'"' | sort -u); do
    [ "$name" = "$ide_host" ] || refuse "10-ide.yaml names the host $name, not $ide_host"
done
for name in AI_EGRESS_PROXY PORTAL_EGRESS_PROXY; do
    [[ "$(awk '/name: '"$name"'$/ {getline; print $2}' "$manifest")" == *:9443 ]] || refuse "$name doesn't name the proxy's port 9443"
done
[ "$bad" -eq 0 ] || exit 1

# --- The target is the cluster it is meant for, set up as README.md says.
server=$(kubectl config view --minify -o jsonpath='{.clusters[0].cluster.server}')
[ "$server" = "$api_server" ] || stop "$kubeconfig points at $server, not $api_server"
kubectl get namespace "$ns" -o name >/dev/null || stop "no namespace $ns on $server (apply 00-namespace.yaml first)"
kubectl -n "$ns" get resourcequota "$ns" -o name >/dev/null || stop "namespace $ns on $server has no quota from 00-namespace.yaml"
for secret in stellar-ide-build-tunnel stellar-ide-gate-token; do
    kubectl -n "$ns" get secret "$secret" -o name >/dev/null || stop "namespace $ns on $server has no Secret $secret (see README.md)"
done

# --- The policies with the build machine's address in them.
address=$(build_machine_address "$ns") || stop "the Secret stellar-ide-build-tunnel has no public IPv4 address as its host"
[ "$(grep -cF "cidr: $address_placeholder" "$policies")" -eq 1 ] || stop "$policies doesn't have the placeholder for the build machine's address exactly once"
extra=$(extra_denied_addresses "$ns") || stop "the Secret stellar-ide-extra-deny doesn't hold public IPv4 addresses only"
ready_policies=$(sed "s|cidr: $address_placeholder|cidr: $address/32|" "$policies" | with_extra_denied "$extra")
ready_manifest=$(with_extra_denied "$extra" < "$manifest")

# --- A server-side dry run first; apply only if it passes. Policies before pods, so no pod of
# ours ever runs without them.
printf '%s\n---\n%s\n' "$ready_policies" "$ready_manifest" | kubectl -n "$ns" apply --dry-run=server -f - || stop "the server-side dry run failed; nothing applied"
if [ "$mode" != apply ]; then
    echo "dry run passed against $server; nothing applied"
    exit 0
fi
printf '%s\n' "$ready_policies" | kubectl -n "$ns" apply -f -
printf '%s\n' "$ready_manifest" | kubectl -n "$ns" apply -f -
echo "applied to $server; now run deploy/portal/verify.sh $kubeconfig"
