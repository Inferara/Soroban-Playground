#!/bin/sh
# Puts the third-party browser libraries the IDE uses into frontend/vendor/ (or the directory
# given), from the versions pinned in frontend/vendor-src/package-lock.json. The page loads them
# from its own origin, so it runs no code from a CDN (the Content-Security-Policy allows scripts
# from 'self' only, see src/csp.rs). The server image build runs this; for a local
# run of the server, run it once.
#
# Usage: scripts/vendor-frontend.sh [output directory]
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
src="$root/frontend/vendor-src"
out=${1:-"$root/frontend/vendor"}

# Exactly the locked versions, checked against the lockfile's integrity hashes; no install
# scripts run.
(cd "$src" && npm ci --no-audit --no-fund --ignore-scripts)

modules="$src/node_modules"
rm -rf "$out"
mkdir -p "$out/stellar-sdk" "$out/fflate" "$out/monaco-editor" "$out/fontawesome"
cp "$modules/@stellar/stellar-sdk/dist/stellar-sdk.min.js" "$out/stellar-sdk/"
cp "$modules/fflate/umd/index.js" "$out/fflate/"
cp -R "$modules/monaco-editor/min/vs" "$out/monaco-editor/"
cp -R "$modules/@fortawesome/fontawesome-free/css" "$modules/@fortawesome/fontawesome-free/webfonts" "$out/fontawesome/"
# The licences and notices go with the code. A missing file fails the build: the server
# distributes these files, so their notices must ship with them.
cp "$modules/@stellar/stellar-sdk/LICENSE" "$out/stellar-sdk/"
node "$root/scripts/stellar-sdk-notices.cjs" "$modules" "$out/stellar-sdk/THIRD-PARTY-NOTICES.txt"
cp "$modules/fflate/LICENSE" "$out/fflate/"
cp "$modules/monaco-editor/LICENSE" "$modules/monaco-editor/ThirdPartyNotices.txt" "$out/monaco-editor/"
cp "$modules/@fortawesome/fontawesome-free/LICENSE.txt" "$out/fontawesome/"
echo "vendored into $out"
