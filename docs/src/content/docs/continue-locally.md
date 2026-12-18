---
title: Continue Locally
description: Take a project from the IDE to your own machine or to GitHub, and keep building, testing and auditing it there.
---

The IDE is a quick place to start. When a contract grows, you'll want it in your own editor,
under version control, with your own CI. This page shows how to get it out and keep working.

## Get the project out

You have two ways, both in the **Files** panel of a workspace:

- **Download ZIP** (the archive icon). The ZIP holds every file of the workspace. It also has a
  `.gitignore` for build output, unless the project has its own, and `CONTINUE-LOCALLY.md`,
  a short version of this page.
- **Publish to GitHub** (the branch icon, where this IDE has it switched on). It puts the
  workspace into a GitHub repository as one commit, either in a new repository or on top of an
  existing one. Before anything is sent, it lists the files and where they go, and you confirm.
  Files the workspace doesn't have stay as they are in an existing repository, and nothing is
  force-pushed. A new repository also gets a `.gitignore` for build output; an existing
  repository keeps its own, unless your workspace has one you wrote or changed. Files under
  `.github/` (such as GitHub Actions workflows) are left out unless you tick them separately.

### The GitHub token

Publishing needs a GitHub token with these permissions:

- read and write access to the repository's contents;
- for a new repository, permission to create repositories. A fine-grained token with
  *Administration: write* on your account works; so does a classic token with the `repo` scope.

Create a fine-grained token at GitHub → Settings → Developer settings → Fine-grained tokens. Give
it a short expiry and only the repositories it needs.

Your browser sends the token straight to `api.github.com` and nowhere else. It never goes to the
IDE's server, it isn't stored in the browser, and the field is cleared when you publish or close
the form. You can revoke the token on GitHub when you're done.

## Set up your machine

1. Install Rust with [rustup](https://rustup.rs), then the WebAssembly target that Soroban
   contracts build for:

   ```bash
   rustup target add wasm32v1-none
   ```

2. Install the Stellar CLI:

   ```bash
   cargo install --locked stellar-cli
   ```

   The IDE uses Stellar CLI 30.0.1. Any recent version builds the same contracts.

## Build and test

In the project folder:

```bash
cargo test                # the unit tests in src/test.rs
stellar contract build    # the contract, as target/wasm32v1-none/release/<name>.wasm
```

The IDE's default template uses `soroban-sdk` 28 with the OpenZeppelin Stellar crates; the plain
template uses `soroban-sdk` 30. Both build with a current stable Rust.

## Audit with Scout

The IDE runs [Scout](https://github.com/CoinFabrik/scout-audit) 0.3.17. To run it locally:

```bash
cargo install --locked cargo-scout-audit --version 0.3.17
cargo scout-audit
```

Scout needs the nightly toolchain its detectors are built for, `nightly-2025-09-18`, with the
`rustc-dev` and `llvm-tools-preview` components.

On its first run, Scout builds a "dylint driver" for that toolchain. With Scout 0.3.17 that build
currently fails, because it looks for a `master` branch that the rust-clippy repository no
longer has. The IDE's sandbox image works around it with
[`scripts/build-dylint-driver.sh`](https://github.com/Inferara/Soroban-Playground/blob/main/scripts/build-dylint-driver.sh)
(next to it, `dylint-driver.Cargo.lock`): it builds the driver against a local copy of
rust-clippy whose `master` is the commit Scout's toolchain expects. `Dockerfile.sandbox` shows
how the image calls it; on your machine the driver goes to `~/.dylint_drivers`.

Without a working driver, Scout can print a clean-looking summary that analysed nothing. Check its
summary table: a crate listed as "Compilation errors" wasn't analysed either.

## Deploy to testnet

```bash
stellar keys generate alice --network testnet --fund
stellar contract deploy \
  --wasm target/wasm32v1-none/release/<name>.wasm \
  --source alice \
  --network testnet
```

The last command prints the contract's address. You can load that address in the IDE's
**Explore** panel, or open it in the Stellar Security Portal's decompiler.

## Bring it back

To work on the project in the IDE again, use **Upload ZIP** in the Files panel, or import it from
GitHub with the GitHub button next to it.
