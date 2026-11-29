#!/usr/bin/env bash
# Applies the IDE's network policies and pod, after checking that 10-soropg.yaml is ready to
# deploy: every image pinned by a real digest, the gate and the puller on the same sandbox
# image, the registry volume named after it, and a minimum server commit set in images.sh.
# The namespace (00-namespace.yaml) and the pull secret are set up once, by hand.
#
#   KUBECONFIG=... deploy/k8s/apply.sh [--dry-run]
set -euo pipefail

case "${1:-}" in
    "" | --dry-run) ;;
    *) echo "usage: deploy/k8s/apply.sh [--dry-run]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
. "$here/images.sh"
manifest=$here/10-soropg.yaml
bad=0
refuse() { echo "refused: $*" >&2; bad=1; }

images=$(awk '$1 == "image:" {print $2}' "$manifest")
sandboxes=$(awk '/name: SANDBOX_IMAGE$/ {getline; print $2}' "$manifest" | sort -u)
for image in $images $sandboxes; do
    [[ "$image" =~ @sha256:[0-9a-f]{64}$ ]] || refuse "not pinned by a digest: $image"
done
[ "$(printf '%s\n' "$sandboxes" | wc -l)" -eq 1 ] || refuse "the gate and the puller name different sandbox images"
volume=$(awk '/name: SANDBOX_REGISTRY_VOLUME$/ {getline; print $2}' "$manifest")
digest=${sandboxes##*@sha256:}
[ "$volume" = "soropg-registry-${digest:0:12}" ] || refuse "SANDBOX_REGISTRY_VOLUME $volume doesn't match the sandbox digest"
[[ "$min_server_commit" =~ ^[0-9a-f]{40}$ ]] || refuse "min_server_commit in images.sh is not set"
[ "$bad" -eq 0 ] || exit 1

if [ "${1:-}" = "--dry-run" ]; then
    kubectl apply --dry-run=server -f "$here/20-network-policies.yaml" -f "$manifest"
else
    kubectl apply -f "$here/20-network-policies.yaml" -f "$manifest"
    echo "applied; now run deploy/k8s/verify.sh"
fi
