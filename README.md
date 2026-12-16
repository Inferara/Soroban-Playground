# Soroban Playground

![Github](https://img.shields.io/badge/Github-Open%20Source-green?logo=github) ![Stellar](https://img.shields.io/badge/Stellar-Network-blue) ![Rust](https://img.shields.io/badge/Rust-Soroban-orange) ![GitHub License](https://img.shields.io/github/license/jamesbachini/Soroban-Playground)

An online IDE for Stellar smart contract developers

> **About this fork.** Soroban Playground (SoroPG) was created by [James Bachini](https://github.com/jamesbachini) and is released under the MIT license (see [LICENSE](LICENSE)). This fork is maintained by [Inferara](https://github.com/Inferara) as part of the [Stellar Security Portal](https://stellarsecurityportal.com/) dev tools, funded through the Stellar Community Fund public goods program. Issues and pull requests are welcome here.

The original SoroPG was hosted at https://soropg.com.

It's simple but capable with the ability to create stellar smart contracts, all the openzeppelin stuff works (can copy and paste from the contract wizard), can use it to run unit tests, deploy contracts to testnet/mainnet and there's an integration section for invoking contract functions with the js-stellar-sdk. All point and click functionality to make it as easy as possible.

## Architecture

- Building and testing contracts takes place in a sandboxed docker container.
- API and frontend are delivered via a Rust app
- Frontend uses Stellar SDK and Freighter API currently

## Crates Available

New workspaces start from one of two templates (pick one next to the "New Workspace" button):

- **soroban-sdk 28 + OpenZeppelin** (default): soroban-sdk 28 with the OpenZeppelin Stellar crates 0.8, the newest soroban-sdk those crates support.
- **soroban-sdk 30 (plain)**: the latest soroban-sdk with no extra crates.

You can modify the Cargo.toml file directly in the workspace and import whatever you need with specific versions. The default template comes with:

- soroban-sdk
- sep-41-token
- soroban-fixed-point-math
- blend-contract-sdk
- stellar-tokens
- stellar-access
- stellar-contract-utils
- stellar-macros
- stellar-accounts
- stellar-fee-abstraction
- stellar-governance

Full version info: [frontend/templates/Cargo.toml](frontend/templates/Cargo.toml) (default) and [frontend/templates/sdk30/Cargo.toml](frontend/templates/sdk30/Cargo.toml) (plain). The sandbox image pins stellar-cli 30.0.1 and Scout 0.3.17.

If you want something else submit a pull request (preferably with a link to a 3rd party audit).


## Requirements

Docker, Rust, Node.js/npm for the Starlight docs build, and ideally some variation of linux, tested on Ubuntu 25.04 via gcloud instance and WSL on windows.

- https://www.docker.com/
- https://www.rust-lang.org/
- https://nodejs.org/


## Local Testing
Follow these commands to install locally. If on windows I'd recommend using windows subsystem for linux, for mac the commands might need changing for apt/systemctl etc.

```bash
# Install rust, docker & build tools
sudo curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
sudo curl --proto '=https' --tlsv1.2 -sSf https://get.docker.com | sh
sudo apt update
sudo apt install -y build-essential pkg-config libssl-dev libdbus-1-dev libudev-dev

# Clone the repo
git clone https://github.com/Inferara/Soroban-Playground.git
cd Soroban-Playground

# Add permissions and start docker, change $USER to whoever is running it
# Log out and log back in before running docker build
sudo usermod -aG docker $USER
sudo systemctl start docker
exit
docker build --pull --no-cache -f Dockerfile.sandbox -t wasm_sandbox .

# Fetch the browser libraries the page serves itself (into frontend/vendor), build the docs
# and app, then run the binary
scripts/vendor-frontend.sh
npm --prefix docs run build
cargo build --release
./target/release/Soroban-Playground --port 3003
# Open up a browser on http://127.0.0.1:3003
# Docs are served from http://127.0.0.1:3003/docs/

# Rebuild and restart oneliner:
npm --prefix docs run build; cargo build --release; ./target/release/Soroban-Playground --port 3003
```

The hosted IDE sends a Content-Security-Policy (`src/csp.rs`): it runs only its own scripts and connects only to GitHub, the Stellar endpoints listed in `frontend/js/allowed-hosts.js` and servers on the user's computer, plus the portal's decompiler and nothing else on the portal (`DECOMPILER_API`). Page views are counted without an analytics script in the IDE: full screen, it loads one small page of the portal in a hidden frame (`VIEW_COUNTER`), which can't read the IDE's page and is told nothing about it. Only the portal's own pages may show it in a frame (`frame-ancestors`, and `X-Frame-Options: SAMEORIGIN` for older browsers). frame-ancestors takes no path, so that is any page on the portal's two origins, not only its Dev Tools page. A custom network in Settings may use one of those or `localhost`; to use another RPC host, run the IDE locally and add it to both lists (a test keeps them equal).

## Production

The hosted IDE runs on Kubernetes from the published images; [deploy/k8s/README.md](deploy/k8s/README.md) says how to deploy it, how it is isolated, and how to update the SDK, the CLI and Scout.

Sandboxed jobs (compile, test, Scout, contract interface) go through a build queue: up to `BUILD_MAX_RUNNING` run at once (default 2), each limited to 2 CPUs, 3 GB of memory and 4 GB of disk space, and up to `BUILD_MAX_WAITING` wait (default 20). Size `BUILD_MAX_RUNNING` to the CPUs you want the sandboxes to use. Jobs are stopped after `BUILD_TIMEOUT_SECS` (default 300) or `SCOUT_TIMEOUT_SECS` (default 300).

Both images are published to ghcr.io from main only, tagged with the commit: `ghcr.io/inferara/soropg-server:sha-<commit>` (`Dockerfile.server`: the server, the page, the docs and the docker CLI) and `ghcr.io/inferara/soropg-sandbox:sha-<commit>` (`Dockerfile.sandbox`, published after its isolation tests pass). Each is scanned for secrets before it is pushed. Deploy them by digest. The server image waits for the Docker daemon at `DOCKER_HOST`, pulls `SANDBOX_IMAGE` if it isn't there yet, and listens on `PORT` (default 8080) as uid 10001.

The sandboxes share one Docker volume, `soropg-registry` (the crate cache), created on first use and filled from the image. When it has grown past `SANDBOX_REGISTRY_MAX_MB` (default 5120), the oldest crates the image did not come with are removed, at a moment when no job is running (checked at most every `SANDBOX_REGISTRY_PRUNE_SECS`, default 600). Once it is past 150% of the cap, new jobs wait until the running ones finish and the cache is pruned. A job starts from the pre-built output in the image, and what it writes is removed with its container. `SANDBOX_IMAGE` and `SANDBOX_REGISTRY_VOLUME` override the image and volume names.

Projects may only use crates.io dependencies (no `git`, `path` or other registries, no `[patch]` or `[replace]`), and may have at most 100 files and 2 MB in total.

The steps below run it on a single server instead of Kubernetes, without the isolation between the app and the Docker daemon and with sign-in off unless you set it up. Don't open such a server to the public.

```bash
# Enable docker after reset
sudo systemctl enable docker

# Fetch the browser libraries, build the docs and release binary
scripts/vendor-frontend.sh
npm --prefix docs run build
cargo build --release

#  Enable that binary to bind to port 80
sudo setcap 'cap_net_bind_service=+ep' target/release/Soroban-Playground

# Add crontab line, change $USERNAME to your home directory
crontab -e

@reboot cd /home/$USERNAME/Soroban-Playground; /home/$USERNAME/Soroban-Playground/target/release/Soroban-Playground --port 80
0 1 * * * docker volume ls -q --filter name=soropg-target- | xargs -r docker volume rm
```

Replace $USERNAME in the crontab with the user account that has access

Then turn it off then on again and keep everything crossed 🤞


## Updating

Update the cloned github repo to the latest version by pulling in any changes.

```bash
# Move into the directory
cd ~/Soroban-Playground/

# Pull latest from remote
git pull origin main

# Optional reset any local changes
git fetch origin
git reset --hard origin/main

# Rebuild the sandbox image, then remove the sandbox volumes so they are filled again from
# the new image (Docker only fills a volume from the image when the volume is new).
docker system prune -a
docker build --pull --no-cache -f Dockerfile.sandbox -t wasm_sandbox .
docker volume ls -q --filter name=soropg- | xargs -r docker volume rm

# Fetch the browser libraries, build the docs and release binary
scripts/vendor-frontend.sh
npm --prefix docs run build
cargo build --release

#  Enable that binary to bind to port 80
sudo setcap 'cap_net_bind_service=+ep' target/release/Soroban-Playground

# Restart server
sudo reboot
```

## The soropg-mcp package

The IDE serves its own build of the MCP server at `/mcp/soropg-mcp-<hash>.tgz`, named after
the package's own content, and the AI page's setup command names it (from `mcpPackage` in
`/api/features`). Earlier package addresses keep answering, with the current package, so no
deploy stops a configured client (`npx` keeps running what it installed first). To make users
move to a newer MCP server, set `MCP_MIN_VERSION` on the server: the MCP API then refuses older
packages with a message that contains the command to use (`src/mcp_package.rs`). It can't be
higher than the version the server serves (`version` in `mcp/package.json`, bumped with the
change that needs it): the server doesn't start then, since it would refuse every client.
`scripts/pack-mcp.sh` bundles `mcp/` (installed from its lockfile) into one file with its
notices and packs it, next to a `current.json` with its sha256 and version, which the server
checks before it starts; the server image runs it. Nothing is published to the npm
registry: the `soropg-mcp` package there is upstream's. To change the server, edit `mcp/` and
run `npm test` there.

## Common Errors

"cannot execute binary file: Exec format error"

```bash
cargo clean
cargo build --release
sudo setcap 'cap_net_bind_service=+ep' target/release/Soroban-Playground
```

## Pruning Docker

After messing with different docker builds it can use a lot of HD

```bash
docker system prune -a
docker volume ls -q --filter name=soropg- | xargs -r docker volume rm
docker build --pull --no-cache -f Dockerfile.sandbox -t wasm_sandbox .
```
## Crontab -e

```bash
@reboot cd ~/Soroban-Playground; ~/Soroban-Playground/target/release/Soroban-Playground --port 80
0 1 * * * docker volume ls -q --filter name=soropg-target- | xargs -r docker volume rm
```

## Updating the browser libraries
The page's third-party libraries are pinned in lockfiles and built into the server image by `scripts/vendor-frontend.sh`:

- the Stellar SDK, Monaco, fflate and Font Awesome: `frontend/vendor-src/package.json` and its `package-lock.json` (change the version, then `npm install --ignore-scripts` there);
- the Stellar Wallets Kit: `frontend/vendor-src/wallet-kit` (its `package-lock.json` was made with `--legacy-peer-deps`). The build checks the result against `bundle.sha256`, so a new kit version also means a new hash there, reviewed with the change.

Run `scripts/vendor-frontend.sh` afterwards. It fails if a bundled package has no licence text, and it writes the `THIRD-PARTY-NOTICES.txt` files served next to the libraries.

## Running a local dev environment with stellar/quickstart
```bash
sudo dockerd
docker run -i -p 8000:8000 stellar/quickstart --local --limits unlimited --enable core,rpc,lab,horizon,friendbot
```

## 2 do
✅ Multifile support (tabs along top of editor) - done v0.5.1
✅ Research safe way to edit cargo.toml - done v0.5.1
✅ Split contracts and tests - done v0.5.1
✅ Improve contract explorer - done v0.7.1
✅ More wallets supported - done v0.6.1
✅ Workspaces for file directories & multiple projects - done v0.7.7
✅ AI Integration
✅ Examples & Lessons
- Export bindings
- Rust linter
- History and undo system in localStorage

## License

MIT


## Contributing

Yes please 💗♥️❤️
