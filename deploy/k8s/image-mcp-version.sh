#!/usr/bin/env bash
# Prints the version of the MCP package inside a server image: the "version" in
# /app/frontend/mcp/current.json (scripts/pack-mcp.sh writes it, src/mcp_package.rs checks it).
# Reads the image straight from its public registry (ghcr.io), newest layer first, so only the
# few small layers on top are downloaded. Fails if the image has no MCP package.
#
#   deploy/k8s/image-mcp-version.sh ghcr.io/<owner>/<name>@sha256:<digest>
set -euo pipefail

image=${1:?usage: image-mcp-version.sh ghcr.io/<owner>/<name>@sha256:<digest>}
[[ "$image" =~ ^ghcr\.io/([a-z0-9._/-]+)@(sha256:[0-9a-f]{64})$ ]] || {
    echo "not a ghcr.io image pinned by digest: $image" >&2
    exit 2
}
repo=${BASH_REMATCH[1]}
digest=${BASH_REMATCH[2]}
registry=https://ghcr.io/v2/$repo

# jq prints CRLF line ends on Windows; values used in URLs must not keep the CR.
jqr() { jq -r "$@" | tr -d '\r'; }

token=$(curl -fsS --max-time 30 "https://ghcr.io/token?scope=repository:$repo:pull" | jqr .token)
get() { curl -fsSL --max-time 120 -H "Authorization: Bearer $token" "$@"; }

# The manifest for linux/amd64 (the image may be an index).
manifest=$(get -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' "$registry/manifests/$digest")
if [ "$(jqr '.manifests != null' <<<"$manifest")" = true ]; then
    platform=$(jqr '[.manifests[] | select(.platform.os == "linux" and .platform.architecture == "amd64")][0].digest' <<<"$manifest")
    manifest=$(get -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' "$registry/manifests/$platform")
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for layer in $(jqr '.layers | reverse | .[].digest' <<<"$manifest"); do
    get -o "$work/layer" "$registry/blobs/$layer"
    if tar -xzf "$work/layer" -C "$work" app/frontend/mcp/current.json 2>/dev/null; then
        version=$(jqr .version "$work/app/frontend/mcp/current.json")
        [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "current.json in $image has no valid version" >&2; exit 1; }
        echo "$version"
        exit 0
    fi
done
echo "$image has no MCP package (app/frontend/mcp/current.json)" >&2
exit 1
