# Hosting on Kubernetes

These files run the IDE in one namespace, `stellar-ide`, on a single-node k3s cluster behind
Traefik and cert-manager. The page is served at `stellar-ide.world-access.ru`.

| File | What it sets up |
|---|---|
| `00-namespace.yaml` | the namespace, its resource quota and container defaults |
| `10-soropg.yaml` | the IDE pod (dind and Docker API gate sidecars, image puller, server), its Service and Ingress |
| `20-network-policies.yaml` | who may reach the pod (Traefik only) and where it may connect (DNS, public HTTPS) |
| `verify.sh` | checks a running deployment |
| `load-check.sh` | checks from outside that client addresses can't be claimed and that real clients are told apart, and puts the node under load |

## Deploying

1. `kubectl apply -f deploy/k8s/00-namespace.yaml`
2. Create the registry pull secret by hand. It's never kept in these files. It must be a
   `kubernetes.io/dockerconfigjson` secret named `ghcr-pull`, holding a token with
   `read:packages` only. Only the `puller` init container mounts it, and kubelet uses it to
   pull the server image.
3. `10-soropg.yaml` pins the image digests the publish runs on main reported ("Published
   ghcr.io/...@sha256:..." in the run summary). To upgrade, replace both digests, and the
   first 12 characters of the sandbox digest in `SANDBOX_REGISTRY_VOLUME`, which names its
   registry cache volume.
4. `kubectl apply -f deploy/k8s/20-network-policies.yaml -f deploy/k8s/10-soropg.yaml`
5. `deploy/k8s/verify.sh`, then `deploy/k8s/load-check.sh client-address` from outside the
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
- **gate** (`soropg-docker-gate`, in the server image) is a second native sidecar. It's a
  Docker API proxy on a socket of its own, and the server's only way to reach Docker. It lets
  through only the calls the server makes:
  - creating a sandbox container exactly as the server does: the pinned image, the sandbox user
    and label, no capabilities, `no-new-privileges`, a read-only root, no host namespaces,
    devices, bind mounts or ports, only the registry volume, the job's own `/target` volume and
    tmpfs, and the job's limits;
  - attaching to, starting, waiting for and removing sandbox containers;
  - listing, inspecting the sandbox image, and pruning sandbox volumes.

  It refuses everything else. `scripts/gate-check.sh` holds the list of refused calls that CI
  sends through it, and the isolation tests run through it too.
- **puller** pulls the sandbox image by digest into dind, using the registry secret, then
  exits.
- **server** starts once the puller is done.
  - No credential and no Docker socket: it reaches Docker only through the gate, and runs as
    uid 10001 with a read-only root, no capabilities and the runtime's default seccomp
    profile.
  - Containers dind starts can't connect to the server's port inside the pod. A rule in dind's
    network namespace drops their traffic to 8080.
  - `TRUSTED_PROXIES` is the node's pod range, `10.42.0.0/24`, rather than Traefik's own
    address, which changes whenever Traefik restarts. The ingress policy lets only Traefik
    connect, so only Traefik's `X-Real-Ip` is believed.
  - The AI assistant is off: `OPENROUTER_API_KEY` isn't set, and won't be until sign-in is in
    place.
- The egress policy applies to the whole pod. That includes every container dind starts, since
  they leave through the pod's address. It allows DNS and HTTPS to public addresses, and nothing
  in private, cluster, node, link-local or loopback ranges, or our own public addresses. The
  home address in that list is the one the IDE's name points at. `verify.sh` checks that it
  still matches, so a change of home address shows up there.
