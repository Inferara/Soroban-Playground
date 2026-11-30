#!/bin/sh
# Builds the dylint driver for one toolchain into <drivers dir>/<toolchain>-<host>/dylint-driver,
# the way dylint itself does on first use (dylint/src/driver_builder.rs), for the dylint version
# in the given Cargo.lock (the one scout-driver is built from). Used by Dockerfile.sandbox: at run
# time jobs have no network, and dylint would need it to build the driver.
#
# Usage: build-dylint-driver.sh <toolchain, e.g. nightly-2025-08-07> <Cargo.lock> <drivers dir>
set -eux

channel=$1
lock=$2
drivers=$3

host=$(rustc +"$channel" -vV | sed -n 's/^host: //p')
toolchain="$channel-$host"
dylint_version=$(awk '$0 == "name = \"dylint\"" { getline; gsub(/[^0-9.]/, ""); print; exit }' "$lock")
test -n "$dylint_version"

pkg=$(mktemp -d)
mkdir -p "$pkg/src"
cat > "$pkg/Cargo.toml" <<EOF
[package]
name = "dylint_driver-$toolchain"
version = "0.1.0"
edition = "2018"

[dependencies]
anyhow = "1.0"
env_logger = "0.11"
dylint_driver = { version = "=$dylint_version" }
EOF
cat > "$pkg/rust-toolchain" <<EOF
[toolchain]
channel = "$channel"
components = ["llvm-tools-preview", "rustc-dev"]
EOF
cat > "$pkg/src/main.rs" <<'EOF'
#![feature(rustc_private)]

use anyhow::Result;
use std::env;
use std::ffi::OsString;

pub fn main() -> Result<()> {
    env_logger::init();

    let args: Vec<_> = env::args().map(OsString::from).collect();

    dylint_driver::dylint_driver(&args)
}
EOF

# dylint_driver's build script clones rust-clippy and looks up its `master` branch, which
# rust-clippy no longer has (its default branch is `main`), so the build fails. It clones with
# the git CLI, so a local mirror whose HEAD is a `master` branch (pointing where `main` does) is
# put in its place through url.insteadOf, in a git config used for this build only.
mirror="$pkg/rust-clippy.git"
git clone --quiet --bare https://github.com/rust-lang/rust-clippy "$mirror"
git -C "$mirror" branch master main
git -C "$mirror" symbolic-ref HEAD refs/heads/master
git_config="$pkg/gitconfig"
git config --file "$git_config" "url.$mirror.insteadOf" https://github.com/rust-lang/rust-clippy

sysroot=$(rustc +"$channel" --print sysroot)
(
    cd "$pkg"
    GIT_CONFIG_GLOBAL="$git_config" RUSTUP_TOOLCHAIN="$channel" CARGO_TARGET_DIR="$pkg/target" \
        CARGO_BUILD_JOBS=2 RUSTFLAGS="-C link-args=-Wl,-rpath,$sysroot/lib" cargo build
)

mkdir -p "$drivers/$toolchain"
cp "$pkg/target/debug/dylint_driver-$toolchain" "$drivers/$toolchain/dylint-driver"
version=$("$drivers/$toolchain/dylint-driver" -V)
echo "$version"
case "$version" in
    *" $dylint_version") ;;
    *) echo "the dylint driver reports \"$version\", not $dylint_version" >&2; exit 1 ;;
esac
rm -rf "$pkg"
