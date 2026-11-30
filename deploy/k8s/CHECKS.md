# Deployment checks

What `verify.sh` and `load-check.sh` reported on the deployed IDE. Re-run them after any change
to the manifests or the images, and replace the output below.

Last run on the dev cluster on 2026-11-30, with this branch's manifests applied by
`apply.sh --apply`. Addresses on the node's LAN are left out below.

## Deployed images

- IDE server and Docker gate: `ghcr.io/inferara/soropg-server@sha256:4db38804471cbb68a712d670fdcaabbff4d7cdfc593bc0aa69141b4fcac4aee0`,
  built from 97d8e1d53ee0478517400a2b3b88aa284c88d331.
- Egress proxy: the same server image, run with `--egress-proxy`.
- dind: `docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac`.
- Loader: `ghcr.io/inferara/soropg-sandbox@sha256:3191f90a0ea5d1625148a9b6d48de2ebd59c144c781d452f2cf2820b4b591497`
  (5.07 GB, 37 layers). Later loader builds of the same sandbox image load the same config, so
  the pin stays and the node needs no new 5 GB pull.
- Sandbox image in dind: `sha256:e8ee3acdf45e8c3c391204e359e915123e76bcb411d3d3d4af0cc87cca996531`, the config of
  `ghcr.io/inferara/soropg-sandbox@sha256:e3cbc12559361d31f51f833f3a73ff57b17b70d7ab550c430fbf326aa47b1cdb`.

## verify.sh

```
pod soropg-78cff966b6-mvpv7
egress proxy pod egress-proxy-7688765fc6-v54q9
ok    pinned: docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac
ok    pinned: ghcr.io/inferara/soropg-server@sha256:4db38804471cbb68a712d670fdcaabbff4d7cdfc593bc0aa69141b4fcac4aee0
ok    pinned: ghcr.io/inferara/soropg-sandbox@sha256:3191f90a0ea5d1625148a9b6d48de2ebd59c144c781d452f2cf2820b4b591497
ok    pinned: ghcr.io/inferara/soropg-server@sha256:4db38804471cbb68a712d670fdcaabbff4d7cdfc593bc0aa69141b4fcac4aee0
ok    pinned: ghcr.io/inferara/soropg-server@sha256:4db38804471cbb68a712d670fdcaabbff4d7cdfc593bc0aa69141b4fcac4aee0
ok    dind has the sandbox image sha256:e8ee3acdf45e8c3c391204e359e915123e76bcb411d3d3d4af0cc87cca996531
ok    ghcr.io/inferara/soropg-sandbox@sha256:e3cbc12559361d31f51f833f3a73ff57b17b70d7ab550c430fbf326aa47b1cdb has config sha256:e8ee3acdf45e8c3c391204e359e915123e76bcb411d3d3d4af0cc87cca996531
ok    server and gate run commit 97d8e1d53ee0478517400a2b3b88aa284c88d331, on main and no older than 97d8e1d53ee0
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

- Pull: kubelet pulled the loader in 7m31s.
- Load: the loader init container (`docker load` and the image ID check) took 4m48s on an idle
  node, and 7m19s to 9m23s on a loaded one.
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
  keeping ghcr.io/inferara/soropg-sandbox@sha256:3191f90a0ea5d1625148a9b6d48de2ebd59c144c781d452f2cf2820b4b591497
  no other loader images on the node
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
