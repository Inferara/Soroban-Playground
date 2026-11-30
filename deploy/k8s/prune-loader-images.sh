#!/usr/bin/env bash
# Removes loader images the deployment no longer uses from the node's image store: every image
# of the sandbox repository except the loader digest 10-soropg.yaml pins. Kubelet's own image
# garbage collection only starts once the disk is 85% full, and each loader takes about 21 GB
# on the node (compressed and unpacked), so run this after an apply that changed the loader.
# It lists them by default; --prune removes them. It runs crictl on the node through a
# short-lived node debug pod in the stellar-ide namespace, which it deletes again.
#
#   KUBECONFIG=... deploy/k8s/prune-loader-images.sh [--prune]
set -euo pipefail
export MSYS_NO_PATHCONV=1

usage="usage: KUBECONFIG=... deploy/k8s/prune-loader-images.sh [--prune]"
mode=list
case "$#:${1-}" in
    0:) ;;
    1:--prune) mode=prune ;;
    *) echo "$usage" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
ns=stellar-ide
debug_image=docker:28-cli@sha256:625d9431a9f54c5a2bc90f24f0e1c3d55b1349fd857dd85035f98c2c9acbdd4d
[ -n "${KUBECONFIG:-}" ] || { echo "set KUBECONFIG to the cluster's kubeconfig" >&2; exit 2; }

keep=$(awk '/- name: loader$/ {found = 1} found && $1 == "image:" {print $2; exit}' "$here/10-soropg.yaml")
[[ "$keep" =~ ^[a-z0-9./-]+@sha256:[0-9a-f]{64}$ ]] || { echo "no pinned loader image in 10-soropg.yaml" >&2; exit 1; }
repo=${keep%@*}
nodes=$(kubectl get nodes -o jsonpath='{.items[*].metadata.name}')
[ "$(wc -w <<<"$nodes")" -eq 1 ] || { echo "expected one node, found: $nodes" >&2; exit 1; }

# Runs a shell command on the node (as root, in the host's filesystem) and prints its output.
on_node() {
    local out pod
    out=$(kubectl -n "$ns" debug "node/$nodes" --profile=sysadmin --image="$debug_image" -- chroot /host sh -c "$1" 2>&1)
    pod=$(grep -oE 'node-debugger-[a-z0-9-]+' <<<"$out" | head -n 1)
    [ -n "$pod" ] || { echo "no debug pod: $out" >&2; return 1; }
    kubectl -n "$ns" wait --for=jsonpath='{.status.phase}'=Succeeded "pod/$pod" --timeout=300s >/dev/null || true
    kubectl -n "$ns" logs "pod/$pod"
    kubectl -n "$ns" delete pod "$pod" --wait=false >/dev/null
}

images=$(on_node "k3s crictl images --digests -o json")
stale=$(jq -r --arg repo "$repo@" --arg keep "$keep" '
    .images[]
    | select(any(.repoDigests[]?; startswith($repo)) and (any(.repoDigests[]?; . == $keep) | not))
    | "\(.id) \((.size | tonumber) / 1e9 * 10 | floor / 10) GB \(.repoDigests | join(","))"' <<<"$images")
echo "keeping $keep"
if [ -z "$stale" ]; then
    echo "no other loader images on $nodes"
    exit 0
fi
echo "loader images no longer used:"
printf '  %s\n' "$stale"
if [ "$mode" = prune ]; then
    on_node "k3s crictl rmi $(awk '{print $1}' <<<"$stale" | tr '\n' ' ')"
else
    echo "(listed only; run with --prune to remove them)"
fi
