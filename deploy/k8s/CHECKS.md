# Deployment checks

What `verify.sh` and `load-check.sh` reported on the deployed IDE. Re-run them after any change
to the manifests or the images, and replace the output below.

Last run on the dev cluster on 2026-11-30 (verify.sh) with main at 7f3d086 applied by
`apply.sh --apply`; the other sections are from earlier runs, as dated. Addresses on the node's LAN are left out below.

## Deployed images

- IDE server and Docker gate: `ghcr.io/inferara/soropg-server@sha256:acd1ee420bb9f0a97cdcbac284fc1813c031246ca389b7f32ac44c5a4d69df96`,
  built from 817feeba703a7f3e55f9c27dcb395a799776c16d.
- Egress proxy: the same server image, run with `--egress-proxy`.
- dind: `docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac`.
- Loader: `ghcr.io/inferara/soropg-sandbox@sha256:d6acb8359ae3beb6dcd72c18dde8d0fdb22c08039adb4bd4007f6997a49dc8e9`
  (5.2 GB, `load-sha-817feeb`).
- Sandbox image in dind: `sha256:033e94528be19085848ff7621674e22b8c6fda5b87bbcf613384b9f0c6d89d4d`, the config of
  `ghcr.io/inferara/soropg-sandbox@sha256:ec1e4059cd67dff55e637c066fc804c1df3fb9d849cd235630fd9525f4527d80`
  (Scout 0.3.17 with its dylint driver built in).

## verify.sh

```
pod soropg-7cf65c69cb-znmzx
egress proxy pod egress-proxy-5d555fbb-jxkzt
ok    pinned: docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac
ok    pinned: ghcr.io/inferara/soropg-server@sha256:acd1ee420bb9f0a97cdcbac284fc1813c031246ca389b7f32ac44c5a4d69df96
ok    pinned: ghcr.io/inferara/soropg-sandbox@sha256:d6acb8359ae3beb6dcd72c18dde8d0fdb22c08039adb4bd4007f6997a49dc8e9
ok    pinned: ghcr.io/inferara/soropg-server@sha256:acd1ee420bb9f0a97cdcbac284fc1813c031246ca389b7f32ac44c5a4d69df96
ok    pinned: ghcr.io/inferara/soropg-server@sha256:acd1ee420bb9f0a97cdcbac284fc1813c031246ca389b7f32ac44c5a4d69df96
ok    dind has the sandbox image sha256:033e94528be19085848ff7621674e22b8c6fda5b87bbcf613384b9f0c6d89d4d
ok    ghcr.io/inferara/soropg-sandbox@sha256:ec1e4059cd67dff55e637c066fc804c1df3fb9d849cd235630fd9525f4527d80 has config sha256:033e94528be19085848ff7621674e22b8c6fda5b87bbcf613384b9f0c6d89d4d
ok    server and gate run commit 817feeba703a7f3e55f9c27dcb395a799776c16d, on main and no older than 817feeba703a
ok    dind has no TCP listener
ok    user namespace remap: container root is host uid 165536
ok    the pod refers to no secret
ok    no docker config or credential path in the server container
ok    the server doesn't mount the Docker daemon's socket
ok    the server sends its sandbox work to the gate
ok    the server has no DOCKER_HOST
ok    the server container can't reach any Docker daemon
ok    other pods can't reach the server on 8080
ok    the server answers through Traefik
ok    sandbox containers can't reach the server's port
ok    the namespace has exactly the IDE's network policies
ok    egress-proxy-egress is as in 20-network-policies.yaml
ok    egress-proxy-ingress is as in 20-network-policies.yaml
ok    soropg-egress is as in 20-network-policies.yaml
ok    soropg-ingress is as in 20-network-policies.yaml
ok    soropg-egress allows exactly what it should
ok    egress-proxy-ingress allows exactly what it should
ok    egress-proxy-egress allows exactly what it should
ok    the gate's readiness probe checks the policy (blocked: 10.43.0.1:443 1.1.1.1:443)
ok    the gate's policy check passes now
ok    our public address 88.201.225.137 is in the egress proxy's EGRESS_DENY
ok    the egress proxy started with its 5 denied ranges
ok    the probe pod reaches a known-open target, so its controls count
ok    egress to 10.43.0.1:443 blocked (reachable without the policy)
ok    egress to <node LAN address>:443 blocked (reachable without the policy)
ok    egress to <node LAN address>:22 blocked (reachable without the policy)
ok    egress to <node LAN address>:6443 blocked (reachable without the policy)
ok    egress to <node LAN address>:10250 blocked (reachable without the policy)
ok    egress to <LAN router>:80 blocked (reachable without the policy)
ok    egress to <LAN router>:443 blocked (reachable without the policy)
ok    egress to 88.201.225.137:443 blocked (reachable without the policy)
ok    egress to 95.182.119.3:443 blocked (reachable without the policy)
ok    egress to 1.1.1.1:443 blocked (reachable without the policy)
ok    egress to 1.1.1.1:80 blocked (reachable without the policy)
ok    egress to 140.82.121.34:443 blocked (reachable without the policy)
ok    egress to index.crates.io:443 blocked (reachable without the policy)
ok    egress to soroban-testnet.stellar.org:443 blocked (reachable without the policy)
ok    other pods can't reach the egress proxy
ok    through the proxy: index.crates.io is reachable
ok    through the proxy: static.crates.io is reachable
ok    through the proxy: soroban-testnet.stellar.org is reachable
ok    through the proxy: mainnet.sorobanrpc.com is reachable
ok    through the proxy: github.com is refused
ok    through the proxy: example.com is refused
ok    through the proxy: index.crates.io.example.com is refused
ok    through the proxy: no-server-name is refused
ok    https://stellar-ide.world-access.ru serves the page with a valid certificate
ok    Scout reports unsafe-unwrap divide-before-multiply unprotected-update-current-contract-wasm on the known-bad contract
```

## load-check.sh client-address

One dropped connection at the first heartbeat in 5 runs, not reproduced; the home link was
congested at the time. Each of the other four runs:

```
ok    claimed addresses are ignored: the third build from this machine was refused
ok    another client (a pod, through Traefik) was accepted and built while this machine's job ran
ok    this machine's two accepted builds both finished
```

## Sustained load

On 2026-11-30, with `BUILD_MAX_RUNNING=3` for the test, three clients sent builds of the contract
template back to back for 25 minutes: 78 builds, all of them finished with their WASM. Each took
48-92 s (median 59 s, 90% within 67 s); the slowest were each client's first build. dind used at
most 1.9 CPU of its 3.7 limit, and the node's temperature stayed flat (40-41 °C).
`BUILD_MAX_RUNNING` is back at 2.

## The loader on the node

- Pull: for the 817feeb loader (2026-11-30), a short-lived pod with that image pulled it before
  the pin changed: 14m43s for 5.2 GB, so the IDE pod found it on the node. The earlier loader
  took kubelet 7m31s.
- Load: the loader init container (`docker load` and the image ID check) took 4m48s on an idle
  node, and 7m19s to 9m23s on a loaded one; for the 817feeb loader, about 7 minutes (the pod was
  Ready about 8 minutes after the apply).
- Disk: the node's filesystem went from 501.2 GiB used / 507.5 GiB free to 524.7 GiB used /
  484.0 GiB free (53%), so the new loader takes about 23.5 GiB (compressed and unpacked).
- A first pull of a new loader needs a stable DNS path on the node. A pull that fails part way
  drops what it downloaded, so every retry starts over at about 5 GB. On 2026-11-29 the
  node's lookups failed often enough that two hours of retries got nowhere, until its DNS was
  fixed.
- Kubelet's image garbage collection runs at its defaults on this node (start at 85% disk use,
  stop at 80%, no age limit), so a replaced loader would stay on disk.
  `prune-loader-images.sh` removes it. Its listing after this deploy:

  ```
  keeping ghcr.io/inferara/soropg-sandbox@sha256:d6acb8359ae3beb6dcd72c18dde8d0fdb22c08039adb4bd4007f6997a49dc8e9
  no other loader images on andreysrv1
  ```

## Network policies

- `egress-proxy-egress` allows the dev node's proxy on TCP 32768-60999, not on one port. That
  proxy listens on a port the node picks each time it starts, from the node's local port range;
  after a reboot it moved, and `verify.sh` found the allowed hosts unreachable through the
  egress proxy. The range is exactly where such a port lands, and it leaves out the node's fixed
  service ports (SSH, HTTPS, the API server, the kubelet) and the NodePort range.
- The range widens only the egress proxy's own egress, and the proxy's code refuses 10.0.0.0/8,
  so it never connects to the node itself.
- After a node restart, run `verify.sh`.

## Failing closed

The gate container's readiness probe checks that the egress policy is in force (README, "Failing
closed"), so a restart with the policies not enforced doesn't serve: the pod stays out of its
Service. Checked on 2026-11-30 in a scratch namespace with no network policies, using the gate
container from `10-soropg.yaml` and a copy of the egress proxy as its control. The pod stayed
NotReady:

```
Readiness probe failed: 10.43.0.1:443 connects
```

Each target on its own, and the probe with its control gone:

```
EGRESS_CHECK_BLOCKED=1.1.1.1:443                 1.1.1.1:443 connects
EGRESS_CHECK_BLOCKED=10.43.0.1:443               10.43.0.1:443 connects
EGRESS_CHECK_BLOCKED="10.43.0.1:443 1.1.1.1:443"  10.43.0.1:443 connects
no egress proxy                                  ... doesn't resolve / the egress proxy isn't reachable
```

With the policies enforced, the gate is ready (`verify.sh` above, "the gate's policy check
passes now").

The gate's own check (`src/egress_check.rs`), with the server image above. In the same scratch
setup, with no policies, it refuses jobs:

```
egress check on control=("egress-proxy.stellar-ide-failclosed.svc.cluster.local.", 443) blocked=[("10.43.0.1", 443), ("1.1.1.1", 443)]
egress check: no answer what=the egress proxy egress-proxy.stellar-ide-failclosed.svc.cluster.local.:443 isn't reachable
egress check: the network policy isn't in force; refusing jobs what=10.43.0.1:443 connects
```

On the IDE pod, with the policies enforced (the first check ran while the egress proxy itself
was restarting):

```
egress check on control=("egress-proxy.stellar-ide.svc.cluster.local.", 443) blocked=[("10.43.0.1", 443), ("1.1.1.1", 443)]
egress check: no answer what=the egress proxy egress-proxy.stellar-ide.svc.cluster.local.:443 isn't reachable
egress check: the network policy is in force
```
