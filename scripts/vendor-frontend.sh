#!/bin/sh
# Puts the third-party browser libraries the IDE uses into frontend/vendor/ (or the directory
# given), from the versions pinned in the lockfiles under frontend/vendor-src. The page loads
# them from its own origin, so it runs no code from a CDN (the Content-Security-Policy allows
# scripts from 'self' only, see src/csp.rs). The server image build runs this; for a local
# run of the server, run it once.
#
# Usage: scripts/vendor-frontend.sh [output directory]
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
src="$root/frontend/vendor-src"
out=${1:-"$root/frontend/vendor"}
licences="$src/licences"

# Exactly the locked versions, checked against the lockfile's integrity hashes; no install
# scripts run.
(cd "$src" && npm ci --no-audit --no-fund --ignore-scripts)

modules="$src/node_modules"
rm -rf "$out"
mkdir -p "$out/stellar-sdk" "$out/fflate" "$out/monaco-editor" "$out/fontawesome" "$out/wallet-kit"
cp "$modules/@stellar/stellar-sdk/dist/stellar-sdk.min.js" "$out/stellar-sdk/"
cp "$modules/fflate/umd/index.js" "$out/fflate/"
cp -R "$modules/monaco-editor/min/vs" "$out/monaco-editor/"
cp -R "$modules/@fortawesome/fontawesome-free/css" "$modules/@fortawesome/fontawesome-free/webfonts" "$out/fontawesome/"
# The licences and notices go with the code. A missing file fails the build: the server
# distributes these files, so their notices must ship with them.
cp "$modules/@stellar/stellar-sdk/LICENSE" "$out/stellar-sdk/"
node "$root/scripts/bundle-notices.cjs" "$modules/@stellar/stellar-sdk/dist/stellar-sdk.min.js.map" \
    "$modules" "$out/stellar-sdk/THIRD-PARTY-NOTICES.txt" "stellar-sdk.min.js (@stellar/stellar-sdk)" "$licences"
cp "$modules/fflate/LICENSE" "$out/fflate/"
cp "$modules/monaco-editor/LICENSE" "$modules/monaco-editor/ThirdPartyNotices.txt" "$out/monaco-editor/"
cp "$modules/@fortawesome/fontawesome-free/LICENSE.txt" "$out/fontawesome/"

# The Stellar Wallets Kit is built from source (frontend/vendor-src/wallet-kit: an entry file, a
# vite config and the lockfile). Its lockfile was made without npm's automatic peer
# dependencies, so it installs with --legacy-peer-deps; the build output is the same bundle,
# byte for byte, as the one the IDE served before it was built here.
kit="$src/wallet-kit"
(cd "$kit" && npm ci --no-audit --no-fund --ignore-scripts --legacy-peer-deps \
    && ./node_modules/.bin/vite build --outDir "$out/wallet-kit" --emptyOutDir)
node "$root/scripts/bundle-notices.cjs" "$out/wallet-kit/wallet-kit-bundle.umd.js.map" \
    "$kit/node_modules" "$out/wallet-kit/THIRD-PARTY-NOTICES.txt" "wallet-kit-bundle.umd.js (@creit-tech/stellar-wallets-kit)" "$licences"
rm "$out/wallet-kit/wallet-kit-bundle.umd.js.map"
# The bundle must be exactly the reviewed one: a change in what it contains shows up as a new
# hash in bundle.sha256, in a pull request.
(cd "$out/wallet-kit" && sha256sum -c "$kit/bundle.sha256")
cp "$kit/node_modules/@creit-tech/stellar-wallets-kit/LICENSE" "$out/wallet-kit/"
echo "vendored into $out"
