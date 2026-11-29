# Hosting on Kubernetes

These files run the IDE in one namespace, `stellar-ide`, on a single-node k3s cluster behind
Traefik and cert-manager. The page is served at `stellar-ide.world-access.ru`.

| File | What it sets up |
|---|---|
| `00-namespace.yaml` | the namespace, its resource quota and container defaults |
| `10-soropg.yaml` | the IDE pod (dind and Docker gate sidecars, image puller, server), its Service and Ingress |
| `20-network-policies.yaml` | who may reach the pod (Traefik only) and where it may connect (DNS, public HTTPS) |
| `images.sh` | where images come from, and the oldest server commit that may be deployed |
| `apply.sh` | checks that `10-soropg.yaml` is ready to deploy and runs a server-side dry run; with `--apply`, then applies it and the network policies |
| `verify.sh` | checks a running deployment |
| `load-check.sh` | checks from outside that client addresses can't be claimed and that real clients are told apart, and puts the node under load |
| `CHECKS.md` | what `verify.sh` and `load-check.sh` reported on the deployed IDE |

## Deploying

1. `kubectl apply -f deploy/k8s/00-namespace.yaml`
2. Create the registry pull secret by hand. It's never kept in these files. It must be a
   `kubernetes.io/dockerconfigjson` secret named `ghcr-pull`, holding a token with
   `read:packages` only. Only the `puller` init container mounts it, and kubelet uses it to
   pull the server image.
3. `10-soropg.yaml` pins the image digests the publish runs on main reported ("Published
   ghcr.io/...@sha256:..." in the run summary). To upgrade, replace both digests, and the
   first 12 characters of the sandbox digest in `SANDBOX_REGISTRY_VOLUME`, which names its
   registry cache volume. When the gate's limits change, also raise `min_server_commit` in
   `images.sh` to the commit that changed them.
4. `KUBECONFIG=<the cluster's kubeconfig> DEPLOY_API_SERVER=<its API server URL> deploy/k8s/apply.sh`
   runs a server-side dry run; add `--apply` (as the only argument) to apply. Both variables
   are required; there are no defaults.
   `kubectl config view --minify -o jsonpath='{.clusters[0].cluster.server}'` prints the URL.
   It refuses:
   - a manifest with a placeholder or unpinned image, mismatched sandbox settings, no
     `min_server_commit`, or a namespace other than `stellar-ide`;
   - a kubeconfig named for production, or one whose API server isn't `DEPLOY_API_SERVER`;
   - a cluster without the `stellar-ide` namespace and quota.

   With `--apply` it still runs the dry run first, and applies only if that passes.
5. `deploy/k8s/verify.sh` (it also checks that the server image was built from a commit on main
   no older than `min_server_commit`; the image records its commit), then `deploy/k8s/load-check.sh client-address` from outside the
   cluster.

## How the pod is put together

- **dind** is a native sidecar: an init container with `restartPolicy: Always`. Kubernetes
  starts it first and waits until `docker info` answers.
  - It is privileged, as dind has to be. With `--userns-remap=default`, a sandbox container's
    users are unprivileged users on the node.
  - It listens only on a unix socket in an emptyDir shared with the other two containers.
  - `/var/lib/docker` is an emptyDir limited to 40 Gi. If it grows past that, kubelet evicts
    the pod rather than letting it fill the node. The sandbox image is then pulled again when
    the pod restarts.
- **gate** is the server binary started with `--docker-gate`, as a second native sidecar. It is
  the only part that talks to Docker. It takes typed requests on a socket of its own, and has
  nothing else to accept:
  - build, test or run Scout on this project;
  - look up this contract's interface on this network.

  The gate checks the project again (paths, toolchain files, file contents, size,
  crates.io-only dependencies, the contract name). It builds every docker command itself, from
  fixed templates and its own configuration: the image, the registry volume and the cache cap.
  Whatever the server's queue does, it runs at most `GATE_MAX_JOBS` requests at once (at most 3)
  and keeps at most `GATE_MAX_CONNECTIONS` open (at most 12), so it stays within its memory.
  Closing a connection, not reading the output for 30 seconds, or not taking all of it by the
  request's deadline (the longest its job can run, plus a minute) stops that job's container.
  The job's slot stays taken until its containers are removed.
- **puller** pulls the sandbox image by digest into dind, using the registry secret, then
  exits.
- **server** starts once the puller is done.
  - No credential and no Docker socket: it sends its sandbox work to the gate
    (`SANDBOX_GATE_SOCKET`) and never talks to Docker. It runs as uid 10001 with a read-only
    root, no capabilities and the runtime's default seccomp profile.
  - Containers dind starts can't connect to the server's port inside the pod. A rule in dind's
    network namespace drops their traffic to 8080.
  - `TRUSTED_PROXIES` is the node's pod range, `10.42.0.0/24`, rather than Traefik's own
    address, which changes whenever Traefik restarts. The ingress policy lets only Traefik
    connect, so only Traefik's `X-Real-Ip` is believed. The range also holds the node's own
    address. That's accepted as a low risk, since only processes on the node could use it.
  - The AI assistant is off: `OPENROUTER_API_KEY` isn't set, and won't be until sign-in is in
    place.
- The egress policy applies to the whole pod. That includes every container dind starts, since
  they leave through the pod's address. It allows DNS and HTTPS to public addresses, and nothing
  in private, cluster, node, link-local or loopback ranges, or our own public addresses. The
  home address in that list is the one the IDE's name points at. `verify.sh` checks that it
  still matches, so a change of home address shows up there.
