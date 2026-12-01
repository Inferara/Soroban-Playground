#!/bin/sh
# Packs this repository's MCP server (mcp/) as the tarball the IDE serves, so users run our
# build with `npx -y --package=<IDE>/mcp/soropg-mcp-<hash>.tgz soropg-mcp` rather than the
# soropg-mcp package on npm, which is upstream's. The file is named after its own content (the
# first 12 hex characters of its sha256): the same mcp/ gives the same bytes and so the same
# name, and src/mcp_package.rs says why that matters.
#
# The server and its dependencies (installed from mcp/package-lock.json, no install scripts)
# are bundled into one file, so the package has nothing to install and starts quickly. Its
# notices list every bundled package (scripts/bundle-notices.cjs).
#
# Usage: scripts/pack-mcp.sh <output directory>
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: pack-mcp.sh <output directory>}
mcp="$root/mcp"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

(cd "$mcp" && npm ci --no-audit --no-fund --ignore-scripts)

pkg="$work/package"
mkdir -p "$pkg" "$out"
# ESM bundle for Node 20+; createRequire lets bundled CommonJS code load Node's built-ins.
"$mcp/node_modules/.bin/esbuild" "$mcp/src/index.ts" --bundle --platform=node --target=node20 \
    --format=esm --sourcemap --log-level=warning --outfile="$pkg/soropg-mcp.mjs" \
    --banner:js="import { createRequire } from 'node:module'; const require = createRequire(import.meta.url);"
node "$root/scripts/bundle-notices.cjs" "$pkg/soropg-mcp.mjs.map" "$mcp/node_modules" \
    "$pkg/THIRD-PARTY-NOTICES.txt" "soropg-mcp.mjs" "$root/frontend/vendor-src/licences"
rm "$pkg/soropg-mcp.mjs.map"
cp "$mcp/LICENSE" "$pkg/"

# A package.json with no dependencies: everything is in the bundle.
node -e '
const src = require(process.argv[1]);
const pkg = {
  name: src.name,
  version: src.version,
  description: src.description,
  license: src.license,
  type: "module",
  bin: { "soropg-mcp": "soropg-mcp.mjs" },
  files: ["soropg-mcp.mjs", "LICENSE", "THIRD-PARTY-NOTICES.txt"],
  engines: src.engines,
};
require("fs").writeFileSync(process.argv[2], JSON.stringify(pkg, null, 2) + "\n");
' "$mcp/package.json" "$pkg/package.json"

(cd "$pkg" && npm pack --ignore-scripts --silent --pack-destination "$work" >/dev/null)
hash=$(sha256sum "$work"/soropg-mcp-*.tgz | cut -c1-12)
mv "$work"/soropg-mcp-*.tgz "$out/soropg-mcp-$hash.tgz"
echo "packed $(tar -tzf "$out/soropg-mcp-$hash.tgz" | tr '\n' ' ')into $out/soropg-mcp-$hash.tgz"
