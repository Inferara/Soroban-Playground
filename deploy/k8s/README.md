# Hosting on Kubernetes

These files run the IDE in one namespace, `stellar-ide`, on a single-node k3s cluster behind
Traefik and cert-manager. The page is served at `stellar-ide.world-access.ru`.

| File | What it sets up |
|---|---|
| `00-namespace.yaml` | the namespace, its resource quota and container defaults, and the volume for the usage counts |
| `10-soropg.yaml` | the IDE pod (dind and Docker gate sidecars, image loader, server), its Service and Ingress, the egress proxy, and the tunnel to the build machine |
| `20-network-policies.yaml` | who may reach the IDE pod (Traefik only), the egress proxy and the tunnel (the IDE pod only), and where each may connect |
| `images.sh` | where images come from, the oldest server commit that may be deployed, and the pinned sandbox image |
| `apply.sh` | checks that `10-soropg.yaml` is ready to deploy and runs a server-side dry run; with `--apply`, then applies it and the network policies |
| `verify.sh` | checks a running deployment |
| `policy-check.sh` | the exact network policies `verify.sh` requires; `--self-test` checks that check offline |
| `egress-port-test.sh` | checks, with Docker, that dind's start script keeps containers off the egress proxy's port for the server |
| `job-cgroup-test.sh` | checks, with Docker, that dind's start script keeps the containers within dind's CPU and memory limits |
| `prune-loader-images.sh` | lists (or, with `--prune`, removes) loader images on the node that the deployment no longer uses |
| `env-value.py` | reads an environment variable's value from a manifest as YAML (`apply.sh` uses it for `MCP_MIN_VERSION`); `env-value-test.sh` checks it |
| `image-mcp-version.sh` | prints the MCP package version inside a server image, read from the registry (`apply.sh` uses it) |
| `gate-job.py`, `gate-relay.sh` | send a job straight to the gate, for the two check scripts: the public routes need a signed-in user |
| `load-check.sh` | checks from outside that client addresses can't be claimed and that real clients are told apart, and puts the node under load |
| `CHECKS.md` | what `verify.sh` and `load-check.sh` reported on the deployed IDE |

## Deploying

1. `kubectl apply -f deploy/k8s/00-namespace.yaml`, the first time and when that file changes
   (`apply.sh` doesn't apply it). If it says "exceeded quota", run it again: the cluster takes a
   moment to see a new quota.
2. The images on ghcr.io are public, so there is no pull secret to create.
3. `10-soropg.yaml` pins the image digests the publish runs on main reported ("Published
   ghcr.io/...@sha256:..." in the run summaries):
   - the server image, for the server, the gate and the egress proxy;
   - the sandbox's loader image (`load-sha-<commit>`) for the loader.

   The sandbox run also reports the image config it loads ("The loader loads image config
   sha256:..."). That is `SANDBOX_IMAGE`, and `sandbox_config_id` in `images.sh`, next to the
   sandbox image's own digest (`sandbox_digest`). Its first 12 hex characters name the registry
   cache volume (`SANDBOX_REGISTRY_VOLUME`). When the gate's limits or the egress proxy change,
   also raise `min_server_commit` in `images.sh` to the commit that changed them.
4. `KUBECONFIG=<the cluster's kubeconfig> DEPLOY_API_SERVER=<its API server URL> deploy/k8s/apply.sh`
   runs a server-side dry run; add `--apply` (as the only argument) to apply. Both variables
   are required; there are no defaults.
   `kubectl config view --minify -o jsonpath='{.clusters[0].cluster.server}'` prints the URL.
   It refuses:
   - a manifest with a placeholder or unpinned image, mismatched sandbox settings, no
     `min_server_commit`, no egress proxy for the gate, an egress proxy that doesn't deny our
     own public addresses, a server that doesn't use the proxy's port for it or containers that
     aren't kept off that port, or a namespace other than `stellar-ide`;
   - a kubeconfig named for production, or one whose API server isn't `DEPLOY_API_SERVER`;
   - a cluster without the `stellar-ide` namespace, its quota and the volume for the usage counts;
   - an `MCP_MIN_VERSION` above the MCP package version in the pinned server image (see "The
     MCP package" below).

   With `--apply` it still runs the dry run first, and applies only if that passes.
5. `deploy/k8s/verify.sh`, then `deploy/k8s/load-check.sh client-address` from outside the
   cluster. `verify.sh` sends its Scout job to the gate, so also sign in on the page and run Scout
   there once, to see the public route stream its report, and note it in CHECKS.md. Besides the pod itself, `verify.sh` checks:
   - that the server image was built from a commit on main no older than
     `min_server_commit` (the image records its commit);
   - that dind's sandbox image is the pinned build;
   - what a sandbox container can reach, directly and through the egress proxy.
   The new pod is ready about 10 minutes after the apply (the loader puts the sandbox image into
   dind first); `kubectl -n stellar-ide wait --for=condition=Ready pod -l app=soropg
   --timeout=20m` waits for it. The deployment's progress deadline is 25 minutes, so `kubectl
   rollout status` doesn't call that a failure.
6. After an apply that changed the loader image, `deploy/k8s/prune-loader-images.sh` lists the
   node's older loader images, and `--prune` removes them. Each one takes about 21 GB on the
   node, and kubelet's own image garbage collection only starts when the disk is 85% full.

## How the pod is put together

- **dind** is a native sidecar: an init container with `restartPolicy: Always`. Kubernetes
  starts it first and waits until `docker info` answers.
  - It is privileged, as dind has to be. With `--userns-remap=default`, a sandbox container's
    users are unprivileged users on the node.
  - It listens only on a unix socket in an emptyDir shared with the other two containers.
  - `/var/lib/docker` is an emptyDir limited to 40 Gi. If it grows past that, kubelet evicts
    the pod rather than letting it fill the node. The sandbox image is then loaded again when
    the pod restarts.
- **gate** is the server binary started with `--docker-gate`, as a second native sidecar. It is
  the only part that talks to Docker. It takes typed requests on a socket of its own, and has
  nothing else to accept:
  - build, test or run Scout on this project;
  - look up this contract's interface on this network.

  The gate checks the project again (paths, toolchain files, file contents, size,
  crates.io-only dependencies, the contract name). It builds every docker command itself, from
  fixed templates and its own configuration: the image, the registry volume and the cache cap.
  Whatever the server's queue does, it runs at most `GATE_MAX_JOBS` requests at once (at most 2)
  and keeps at most `GATE_MAX_CONNECTIONS` open (at most 12), so it stays within its memory.
  Closing a connection, not reading the output for 30 seconds, or not taking all of it by the
  request's deadline (the longest its job can run, plus a minute) stops that job's container.
  The job's slot stays taken until its containers are removed.
- **loader** runs the loader image: the sandbox image saved as files, which kubelet pulls like
  any other image. It loads them into dind (`docker load`), checks that the image ID is
  `SANDBOX_IMAGE`, and exits. The pod never pulls an image itself.
- **server** starts once the loader is done.
  - No credential and no Docker socket: it sends its sandbox work to the gate
    (`SANDBOX_GATE_SOCKET`) and never talks to Docker. It runs as uid 10001 with a read-only
    root, no capabilities and the runtime's default seccomp profile.
  - Containers dind starts can't connect to the server's port inside the pod. A rule in dind's
    network namespace drops their traffic to 8080.
  - `TRUSTED_PROXIES` is the node's pod range, `10.42.0.0/24`, rather than Traefik's own
    address, which changes whenever Traefik restarts. The ingress policy lets only Traefik
    connect, so only Traefik's `X-Real-Ip` is believed. The range also holds the node's own
    address. That's accepted as a low risk, since only processes on the node could use it.
  - The AI assistant runs on Kimi's coding API (`AI_PROVIDER=kimi`), capped at 1000 requests a
    month for the server and 50 a day per client (see "AI assistant limits" below). Its key,
    `KIMI_API_KEY`, comes from the Secret `stellar-ide-secrets`, which whoever holds the key
    creates; `OPENROUTER_API_KEY` is referenced there too, so the provider can be switched
    back. Both references are optional: without the key the assistant says it isn't set up.
    With `STATS_TOKEN` (see "Usage counts" below), these are the only secrets the pod refers
    to, and verify.sh fails on any other. The server reaches api.kimi.com through the egress
    proxy's port for the server (`AI_EGRESS_PROXY`), which has that host, and only that
    provider's host, on its list.
- The IDE pod's egress policy applies to the whole pod. That includes every container dind
  starts, since they leave through the pod's address. It allows DNS, the egress proxy and the tunnel
  to the build machine, and nothing else. dind's start script keeps the containers off the tunnel.

## The build machine

Jobs can also run on a machine of their own (`../build-machine`). A separate pod, `build-tunnel`,
keeps an SSH connection to it open, and the server reaches that machine's gate through the pod's port
7443. `SANDBOX_GATE_SOCKET` says which gate the server uses; `../build-machine/README.md` has the rest.

The tunnel has a pod of its own so that the IDE pod, with the sandbox containers in it, doesn't get the
network access that the tunnel needs, or its key.

## The egress proxy

A separate pod (`egress-proxy`), running the server binary with `--egress-proxy`, is the only way
out for the two kinds of sandbox container that have network: the dependency fetch and the
interface lookup. The gate starts each of them with `--add-host` entries that point the hosts
its job needs at the proxy's Service:
- the fetch: `index.crates.io` and `static.crates.io`;
- the interface lookup: the network's RPC host. Testnet and mainnet are on the allow-list;
  Futurenet isn't, so the gate refuses Futurenet lookups ("Futurenet isn't available on this
  server").

The proxy reads the TLS server name and forwards the connection only to a name on
`EGRESS_ALLOW_HOSTS`. It resolves the name itself, refuses it if any of its addresses is private
or special or is in `EGRESS_DENY`, and connects to the address it checked. It never reads the
traffic, so TLS runs end to end. `EGRESS_DENY` holds our own public addresses and the node, pod
and service ranges. The home address in it is the one the IDE's name points at. `verify.sh`
checks that it still matches, so a change of home address shows up there.

More addresses to refuse can be set without putting them in this repository, one or several with
commas between them:

    kubectl -n stellar-ide create secret generic stellar-ide-extra-deny --from-literal=address=<IPv4 address>,<IPv4 address>

`apply.sh` puts them in the proxy's `EGRESS_DENY` and in its network policy. The build machine reads the
same from the file `/etc/ide-extra-deny` when `setup.sh` runs.

Only the IDE pod may connect to the proxy. The proxy's own egress policy allows DNS and HTTPS to
public addresses (not ours), plus the dev node's proxy on the node's local port range.

The hosts only the server needs (sign-in, the AI provider) have a list of their own, so sandbox
containers can't reach them:
- `EGRESS_SERVER_ALLOW_HOSTS` is that list. The proxy forwards its names on a second port
  (`EGRESS_SERVER_LISTEN`, default `0.0.0.0:9443`), and only there. A name on both lists stops
  the proxy. Each list has its own `EGRESS_MAX_CONNECTIONS`.
- `AI_EGRESS_PROXY` and `PORTAL_EGRESS_PROXY` name that port too (`name:9443`).
- The server and the containers leave from the pod's one address, so neither the proxy nor a
  network policy can tell them apart. dind's start script in `10-soropg.yaml` does: it drops
  everything containers send to port 9443, and if it can't, dind doesn't start. The Service must
  therefore use 9443 as well. `egress-port-test.sh` checks the script (CI runs it), and
  `verify.sh` the running pod.
- The rule is for IPv4, the only protocol the cluster's pods and dind's containers use here. On
  a cluster with IPv6 pod addresses, or with IPv6 switched on in dind, the same rule is needed
  with `ip6tables`.

## Failing closed

All of this holds only while the cluster enforces the IDE pod's egress policy, so the pod checks
that it does. From the pod's network it connects to the egress proxy, which must work, and to
the targets in `EGRESS_CHECK_BLOCKED` (the cluster's API Service and a public address), which
the policy must block. Only a working proxy and every target refused or timed out counts as
enforced. A target that connects, a name that doesn't resolve, or any other error counts as not
enforced, and so does an `EGRESS_CHECK_BLOCKED` with no target. Two things act on it, every 10
seconds:
- the gate container's readiness probe: after three failed checks in a row (about 30 s) the pod
  leaves its Service and the site serves nothing;
- the gate itself (`src/egress_check.rs`): it runs no jobs until its first check passes. A
  target that connects, or three checks in a row without an answer, make it refuse new requests
  and those waiting for a slot, and stop running jobs.

## AI assistant limits

The assistant (`src/routes/ai.rs`, limits in `src/ai_limits.rs`) uses one model service, chosen
by `AI_PROVIDER`:
- `openrouter` (the default): the OpenAI-style API at openrouter.ai, key `OPENROUTER_API_KEY`,
  priced per call, so it keeps to a monthly spend budget (below).
- `kimi`: Kimi's coding API (`KIMI_API_BASE`, default `https://api.kimi.com/coding`), which speaks
  the Anthropic Messages API (`src/routes/ai_anthropic.rs` converts), key `KIMI_API_KEY`, model
  `KIMI_MODEL` (default `k3.1-pro`). It is a flat fee and reports no cost per call, so
  `AI_MONTHLY_REQUESTS` caps the requests per UTC month in place of the spend budget. Without
  it the assistant isn't set up; with `openrouter` it is a startup error. Kimi's own limit
  (HTTP 429) shows as "The AI assistant is busy right now. Try again in 5 minutes."

Until the provider's key is set, the assistant answers "The AI assistant isn't set up on this
server." Keys come only from a Kubernetes Secret, never from the manifests or the image, and
never appear in logs or answers. The limits, all from the environment (a value that doesn't
parse stops the server):

| Variable | Default | What |
|----------|---------|------|
| `AI_USER_DAILY_REQUESTS` | 50 | requests per client per UTC day |
| `AI_MONTHLY_BUDGET_USD` | 50 | model spend per UTC month, for the whole server |
| `AI_GLOBAL_HOURLY_REQUESTS` | 300 | requests per rolling hour, for the whole server |
| `AI_MAX_RUNNING` | 4 | requests running at once (one per client) |
| `AI_UNPRICED_CALL_USD` | 0.05 | what a model call counts as when OpenRouter's answer has no cost |
| `AI_MONTHLY_REQUESTS` | none | `kimi` only: requests per UTC month, for the whole server. A request admitted under it may finish; it counts in memory, so a pod restart starts the month over |

The spend items below are OpenRouter's; the daily allowance, the hourly and running caps and
everything from "A request stops when the page…" on hold for both.

- The spend is the sum of OpenRouter's `usage.cost` over every model call. The server also reads
  the key's `usage_monthly` from `GET /api/v1/key` before a request, at most every 5 minutes,
  and keeps the larger figure, so a restart doesn't start the month over. Until that read has
  worked once, it takes no AI requests ("can't check its monthly budget"). The key's figure
  counts everything spent with that key, so give the IDE a key of its own. A new key starts
  at 0, so rotating the key (and restarting the pod to pick it up) starts the month's count
  over: the OpenRouter key limit below is what still holds then. In the first 15 minutes of a
  month the reported figure isn't believed, in case it is still last month's; a pod that
  starts then takes no AI requests until they're over.
- A model call that was sent but whose outcome isn't known (a timeout, an answer that can't be
  read) counts as `AI_UNPRICED_CALL_USD`. A request stops when the page that asked for it goes
  away. A tool result goes into the next model call only up to 32 KB, and 128 KB for all of a
  request's tool results; the model is told what was cut.
- The budget is checked before every model call, so a request stops as soon as the budget is
  reached. Calls already running still finish, so the month can go over by at most
  `AI_MAX_RUNNING` calls (each is capped at 8192 output tokens). An OpenRouter key limit set to
  the same amount is a second stop on OpenRouter's side; its 402 answer gives the same message.
- A client is the signed-in user (see "Sign-in" below), or, with sign-in off, its connection
  address, so people behind one address share one allowance. The per-client counts live in
  memory and start over when the pod restarts.
- What the user sees: "You've used today's 50 AI requests. They reset at 00:00 UTC." and "The
  AI assistant is paused for this month (budget reached). Building and testing still work."
- With `AI_EGRESS_PROXY` set to the egress proxy's Service (`name` or `name:port`, port 443
  without one), the server reaches the provider's host (openrouter.ai, or api.kimi.com) through
  that proxy, so that host must be on the list behind that port (see "The egress proxy" above),
  and only the one in use. `OPENROUTER_API_BASE` and `KIMI_API_BASE` replace the providers' API
  addresses (for stand-ins in tests); one with a port in it can't go through the proxy.

## Sign-in

With `PORTAL_URL` set, people sign in through the Stellar Security Portal (with Google or
Discord), and builds, tests, Scout, the AI assistant and the MCP bridge need it. The editor, the
examples, exporting and the contract explorer work without it. Without `PORTAL_URL` there is no
sign-in and nothing needs it: to switch sign-in off, take `PORTAL_URL` out of `10-soropg.yaml`
and apply (`verify.sh` then fails its sign-in checks). `src/auth.rs` describes how it works:
- The server is an OpenID Connect client of the portal (authorization code with PKCE). The
  portal's tokens stay in the server's memory; the browser holds a random session id in an
  `HttpOnly; Secure; SameSite=Lax` cookie, and JavaScript never sees it.
- Every 15 minutes of use the server asks the portal again. A login the portal disabled, or one
  whose refresh it refuses, is signed out. If the portal doesn't answer, sessions go on for at
  most an hour after its last answer.
- The portal refuses a refresh after an hour, so an hour without use ends a session. A page
  that's open and visible asks every 5 minutes, which counts as use.
- Sessions live in memory, so a pod restart signs everyone out. They end after 30 days in any
  case.
- Only the login id and the display name are kept, not the email address.

| Variable | Default | What |
|----------|---------|------|
| `PORTAL_URL` | none | the portal's address (`https://...`, nothing after the host); unset = sign-in off |
| `IDE_PUBLIC_URL` | none | this IDE's own address, for the way back from the portal; required with `PORTAL_URL` |
| `PORTAL_AUTO_SIGN_IN` | `off` | `on` signs in whoever is signed in to the portal, without a click; needs an IDE on the portal's own domain (see `../portal/README.md`) |
| `PORTAL_CLIENT_ID` | `SorobanSecurityPortal` | the client id the portal expects |
| `PORTAL_EGRESS_PROXY` | none | the egress proxy's Service (`name` or `name:port`, port 443 without one); the portal's host must then be on the list behind that port |
| `BUILD_USER_HOURLY` | 30 | builds, tests and Scout runs a signed-in user may start in any hour |
| `BUILD_USER_DAILY` | 300 | the same in any 24 hours |

An address that doesn't fit stops the server; a job limit that doesn't fit falls back to its
default. The job limits hold for signed-in users only, not for connection addresses, which many
people can share, so with sign-in off there is no such limit. The jobs the AI assistant and MCP
clients start count against the same numbers as the user's own. One address (for
IPv6, one /48 network) may have 15 sign-ins under way, and each must be finished within 5 minutes. The MCP bridge's jobs count against the user signed in on the page that shares the
project; when that page signs out, its projects leave the bridge.

## The MCP package

The server image carries the IDE's own MCP server package (`scripts/pack-mcp.sh`, served as
`/mcp/soropg-mcp-<hash>.tgz`, named after its content, with a `current.json` naming it, its
sha256 and its version). The server checks it before it starts (`src/mcp_package.rs`), and
`/api/features` gives its address (`mcpPackage`) and the full setup command
(`mcpSetupCommand`, with the server's address as the request reached it).

- Earlier package addresses keep answering, with the current package, so a deploy never stops a
  configured MCP client: `npx` keeps running the build it installed first.
- To make clients move to a newer package (a fix in the MCP server), bump `version` in
  `mcp/package.json` with that change, deploy it, and then set `MCP_MIN_VERSION` on the server
  container to that version. Older packages then get, on every tool call, a message with the
  command to paste instead.
- `MCP_MIN_VERSION` can't be higher than the version the pinned image serves: the server
  wouldn't start (and with one replica, the IDE would be down). `apply.sh` reads the minimum as
  YAML (`env-value.py`, any quoting or inline form; a value taken from a Secret or set
  differently in two containers is refused) and refuses such a manifest before applying, reading the version from the pinned image in the registry
  (`image-mcp-version.sh`), so going back to an older image while a minimum is set is refused
  too.

## Usage counts

The server counts, per UTC day, the builds, tests, Scout runs, contract interface reads, AI
requests, MCP clients' commands (`mcp_command`), the AI assistant's own builds and tests
(`ai_command`) and sign-ins (`sign_in`), and how each ended: `ok`, `failed`, `refused` (a limit, a full queue, a feature
not set up), `invalid` (a request that couldn't run as sent) or `abandoned` (the user left first).
`signed_in_users` is how many different users were signed in each day. Numbers only: no
addresses, keys or user ids (`src/stats.rs`; to count different users it keeps salted hashes of
today's login ids in memory, which it never shows).

An admin of the Stellar Security Portal who is signed in on the IDE sees the counts, by month and
by day, at `/admin/stats`, with a CSV download. The portal decides who is an admin, and the
server asks it again every 15 minutes. With sign-in off the page isn't there. Scripts read the
same counts with a token:

```bash
curl -H "Authorization: Bearer $STATS_TOKEN" https://stellar-ide.world-access.ru/api/stats
```

The counts are in memory and start from zero when the server restarts, unless `STATS_FILE` names
a file on a volume that outlives the pod. The server reads that file at start, writes it every
minute when something changed, and once more when it stops. It holds what `/api/stats` answers,
so a saved answer can be put there to go on from. Someone who was already counted as signed in
that day counts again after a restart. A file it can't make sense of is put aside as
`<file>.damaged-<time>`, and counting starts over. A save isn't forced all the way to the disk's
folder listing, so a crash of the machine itself can bring back the file from the save before.

Here the file is on a 1 GiB volume (the claim `soropg-stats` in `00-namespace.yaml`), which only
the server mounts. The volume is on the node's disk with no copy elsewhere, and deleting the claim
or the namespace deletes it, so save `/api/stats` now and then. To start from a saved answer, put it
on the volume as `stats.json` while the server isn't running (it would write over it).

`STATS_TOKEN` (32 characters or more) comes from `stellar-ide-secrets`, like the AI keys.
Without it the endpoint answers 404; with a wrong token, 401. `verify.sh` checks that it never
answers without the token.

## Updating the SDK, the CLI or Scout

A new `soroban-sdk`, OpenZeppelin release, `stellar-cli` or Scout goes through the sandbox image,
which builds every template once so jobs start from a warm cache:

1. Change the versions in `frontend/templates/Cargo.toml` (the default template: the newest SDK
   the OpenZeppelin Stellar crates support) or `frontend/templates/sdk30/Cargo.toml` (the plain
   template on the latest SDK), and `STELLAR_CLI_VERSION` / `SCOUT_VERSION` / `SCOUT_NIGHTLY` /
   `SCOUT_COMMIT` / `CLIPPY_COMMIT` in `Dockerfile.sandbox` (see the comments there; a new Scout
   nightly needs its matching clippy commit for the dylint driver). Check OpenZeppelin's
   required `soroban-sdk` range first: the default template can only move when they do.

   Then run `scripts/template-lock.sh upgrade`. `src/template.Cargo.lock` holds the version of
   every crate the templates use. The sandbox image is built with it and each job gets it as its
   `Cargo.lock`, so that jobs find their dependencies built in the image. (A project can still
   add crates or ask for other versions.) When it changes, deploy the new sandbox image together
   with the server: in between, every job compiles the crates that differ, which is slow.

   The versions are also written in these places, which no check compares:
   - `STELLAR_CLI_VERSION` and the CLI's sha256 in `.github/workflows/ci.yml`;
   - the template names users see, in `frontend/js/workspaces.js` and `frontend/pages/create.html`;
   - `README.md` ("Crates Available") and `docs/src/content/docs/continue-locally.md`.
2. CI checks the change before merge: each template builds to WASM and passes its test with the
   pinned `stellar-cli` (the "Contract template" jobs, which also pin the CLI's sha256), the
   Academy lessons still show their flaw and can be solved ("Academy security lessons"), and the
   sandbox image job builds the image and runs Scout on the known-bad contract
   (`frontend/templates/scout-check`), which must report every finding in its `expected.txt`.
3. After merge, the sandbox and loader images are published from main. Pin the sandbox digest,
   its image ID (`sandbox_config_id` in `images.sh`, `SANDBOX_IMAGE`), the registry volume name
   (`soropg-registry-<first 12 hex of the image ID>`) and the loader image in `10-soropg.yaml`
   in one pull request, as in "Deploying" above.
4. Before applying, pull the new loader image onto the node with a throwaway pod (it is about
   5 GB), so the IDE isn't down while it downloads. After applying, the new pod takes about 10
   minutes to be ready while the loader puts the sandbox image into dind; then run `verify.sh`
   (it runs Scout on the known-bad contract against the live IDE) and
   `prune-loader-images.sh --prune`.
