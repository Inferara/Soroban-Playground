# Deployment checks

What `verify.sh` and `load-check.sh` reported on the deployed IDE. Re-run them after any change
to the manifests or the images, and replace the output below.

Last run on the dev cluster on 2026-12-09 (verify.sh and the last jobs) with main at cf43e48 applied by
`apply.sh --apply`; the other sections are from earlier runs, as dated. Addresses on the node's LAN are left out below.

## Deployed images

- IDE server and Docker gate: `ghcr.io/inferara/soropg-server@sha256:5411ddb0b30f73b2ca53bef390afa468b625e0d725e505df3ec2ea65fe8861ec`,
  built from fc6d3f4113ee714a4b1ff21f70508401394663a8.
- Egress proxy: the same server image, run with `--egress-proxy`.
- Build tunnel: the same server image, running `ssh`; its firewall runs in the dind image.
- On the build machine (arm64, `../build-machine/images.sh`): the gate and its egress proxy run
  `ghcr.io/inferara/soropg-server@sha256:db986a87f18c714fa0e398f184be31205b404715636539fe73c22cc5bef5870b`,
  and the jobs `ghcr.io/inferara/soropg-sandbox@sha256:3c165766e2fee782bdbef1e558aaf7477558c6094e8eb7c987102fbe0d31a7f8`
  (`sha-02841d5-arm64`). Its own `check.sh` passed all 45 checks on 2026-12-09.
- dind: `docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac`.
- Loader: `ghcr.io/inferara/soropg-sandbox@sha256:22f52315a43f646753d77d6a3f5579e3df0d249fac94ccff0a74977318f56fd8`
  (`load-sha-5d74d4a`).
- Sandbox image in dind (the pod's own gate, kept as the way back): `sha256:788e987787994d645bbacba3620a2c6644579adeb7dcd24c74e254393ab007f7`, the config of
  `ghcr.io/inferara/soropg-sandbox@sha256:92b0e4ad1e871f44148083e4bd489f361b4a7639b7cefad0c9f2ed2effced7d1`
  (its crates are the versions in `src/template.Cargo.lock`).

## verify.sh

```
pod soropg-54fdb64c56-wndgc
egress proxy pod egress-proxy-f5479f8d7-4l4mq
build tunnel pod build-tunnel-6495dc8958-8d269
ok    pinned: docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac
ok    pinned: ghcr.io/inferara/soropg-server@sha256:5411ddb0b30f73b2ca53bef390afa468b625e0d725e505df3ec2ea65fe8861ec
ok    pinned: ghcr.io/inferara/soropg-sandbox@sha256:22f52315a43f646753d77d6a3f5579e3df0d249fac94ccff0a74977318f56fd8
ok    pinned: ghcr.io/inferara/soropg-server@sha256:5411ddb0b30f73b2ca53bef390afa468b625e0d725e505df3ec2ea65fe8861ec
ok    pinned: ghcr.io/inferara/soropg-server@sha256:5411ddb0b30f73b2ca53bef390afa468b625e0d725e505df3ec2ea65fe8861ec
ok    pinned: docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac
ok    pinned: ghcr.io/inferara/soropg-server@sha256:5411ddb0b30f73b2ca53bef390afa468b625e0d725e505df3ec2ea65fe8861ec
ok    dind has the sandbox image sha256:788e987787994d645bbacba3620a2c6644579adeb7dcd24c74e254393ab007f7
ok    ghcr.io/inferara/soropg-sandbox@sha256:92b0e4ad1e871f44148083e4bd489f361b4a7639b7cefad0c9f2ed2effced7d1 has config sha256:788e987787994d645bbacba3620a2c6644579adeb7dcd24c74e254393ab007f7
ok    server and gate run commit fc6d3f4113ee714a4b1ff21f70508401394663a8, on main and no older than fc6d3f4113ee
ok    dind has no TCP listener
ok    user namespace remap: container root is host uid 165536
ok    sandbox containers are within dind's CPU and memory limits
ok    the pod refers to no secret but the server's AI provider keys, stats token and gate token (4)
ok    no docker config or credential path in the server container
ok    the server doesn't mount the Docker daemon's socket
ok    the server sends its sandbox work to the gate
ok    the server has no DOCKER_HOST
ok    the server container can't reach any Docker daemon
ok    other pods can't reach the server on 8080
ok    the server answers through Traefik
ok    sandbox containers can't reach the server's port
ok    build-tunnel-egress has the build machine's address, and only that one
ok    the namespace has exactly the IDE's network policies
ok    build-tunnel-egress is as in 20-network-policies.yaml
ok    build-tunnel-ingress is as in 20-network-policies.yaml
ok    egress-proxy-egress is as in 20-network-policies.yaml
ok    egress-proxy-ingress is as in 20-network-policies.yaml
ok    soropg-egress is as in 20-network-policies.yaml
ok    soropg-ingress is as in 20-network-policies.yaml
ok    soropg-egress allows exactly what it should
ok    egress-proxy-ingress allows exactly what it should
ok    egress-proxy-egress allows exactly what it should
ok    build-tunnel-ingress allows exactly what it should
ok    build-tunnel-egress allows exactly what it should
ok    the gate's readiness probe checks the policy (blocked: 10.43.0.1:443 1.1.1.1:443)
ok    the gate's policy check passes now
ok    our public address 88.201.225.137 is in the egress proxy's EGRESS_DENY
ok    the egress proxy's sandbox list started with its 5 denied ranges
ok    the egress proxy's server list started with its 5 denied ranges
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
ok    through the proxy: api.kimi.com is refused
ok    through the proxy: stellarsecurityportal.com is refused
ok    through the proxy: no-server-name is refused
ok    a sandbox container can't reach the egress proxy's port for the server at the Service's address
ok    a sandbox container can't reach the egress proxy's port for the server at the pod's address
ok    other pods can't reach the tunnel
ok    the server reaches the tunnel at 10.43.103.216, and a sandbox container can't
ok    the server reaches the tunnel at 10.42.0.247, and a sandbox container can't
ok    only build-tunnel has the Secret stellar-ide-build-tunnel
ok    only soropg has the Secret stellar-ide-gate-token
ok    the tunnel's pod reaches the build machine's SSH
ok    the tunnel's pod can't reach machine:443
ok    the tunnel's pod can't reach machine:7443
ok    the tunnel's pod can't reach 1.1.1.1:443
ok    the tunnel's pod can't reach 1.1.1.1:53
ok    the tunnel's pod can't reach 140.82.121.3:22
ok    the tunnel's pod can't reach 140.82.121.3:443
ok    the tunnel's container runs without root or any capability
ok    the build machine's gate refuses a request without its token
ok    the tunnel's pod has no other secret
ok    the server's AI_EGRESS_PROXY is the egress proxy's port for the server
ok    the server's PORTAL_EGRESS_PROXY is the egress proxy's port for the server
ok    from the server: api.kimi.com is reachable
ok    from the server: stellarsecurityportal.com is reachable
ok    from the server's port: index.crates.io is refused
ok    from the server's port: static.crates.io is refused
ok    from the server's port: soroban-testnet.stellar.org is refused
ok    from the server's port: mainnet.sorobanrpc.com is refused
ok    from the server's port: github.com is refused
ok    https://stellar-ide.world-access.ru serves the page with a valid certificate
ok    the page sends its Content-Security-Policy and loads no third-party scripts
ok    /api/stats doesn't answer without its token (401)
ok    only the server mounts the usage counts
ok    the server can keep the usage counts in its STATS_FILE
ok    the server reports no trouble with its STATS_FILE
ok    /admin/stats doesn't answer without sign-in (401)
ok    /admin/stats.csv doesn't answer without sign-in (401)
ok    /compile needs sign-in (401)
ok    /test needs sign-in (401)
ok    /scout-audit needs sign-in (401)
ok    /auth/login leads to the portal, with the way back to this IDE
--    the server's jobs go to tcp://build-tunnel.stellar-ide.svc.cluster.local:7443
ok    Scout at /var/run/gate/gate.sock reports unsafe-unwrap divide-before-multiply unprotected-update-current-contract-wasm on the known-bad contract
ok    Scout at tcp://build-tunnel.stellar-ide.svc.cluster.local:7443 reports unsafe-unwrap divide-before-multiply unprotected-update-current-contract-wasm on the known-bad contract
```

## Jobs

On 2026-12-07, the contract template sent to the gate, before and after the deploy of 9444266. The
times include the `kubectl exec` that sends the job.

| Job | Before (server from 23188d8) | After |
|---|---|---|
| Test | stopped at the 180 s limit | passes in 39.5 s, then 36.5 s |
| Build | 174 s | 50 s, then 35 s and 18 s |

A test that keeps allocating memory was stopped after 32 s, with "The job ran out of memory (a job
may use 3 GB)" at the end of its output. dind kept running, and the next build passed.

After the deploy of f8c263d the same day, the build took 19.2 s and the test 14.2 s.

After the deploy of 8715666 on 2026-12-08, the increment contract from soroban-examples took 25 s to
build and 23 s to test, and Scout took 25 s on the template.

After the deploy of 1281e22 the same day, signed in on the page, Scout took 16 s on the template. Two
builds of the template, sent at once over MCP: the first ran for 15 s, and the second waited 14 s in the
queue and ran for 14 s.

Before and after the deploy of 591d454 on 2026-12-09, the template sent to the gate:

| Job | Before | After |
|---|---|---|
| Build | 32 s, 29 s | 17 s for the first one, then 4 s and 4 s |
| Scout | 35 s, 22 s | 8 s, 8 s and 8 s |

A deploy signs everyone out, and no one had signed in again yet, so the jobs weren't run from the page
after this one.

After the deploy of cf43e48 the same day, the jobs go to the build machine, through the tunnel. The
template sent to the server's gate (the `kubectl exec` adds about 0.3 s):

| Job | Times |
|---|---|
| Build | 2.5 s, 2.6 s, 2.3 s |
| Test | 4.7 s, 5.3 s, 4.8 s |
| Scout | 5.3 s, 5.3 s, 5.1 s |

A test, a Scout run and a build sent at once took 5.6 s, 6.1 s and 7.3 s: the build waited for one of
the other two (`BUILD_MAX_RUNNING` is 2).

## load-check.sh client-address

Last run before the public routes needed sign-in. One dropped connection at the first heartbeat in 5 runs, not reproduced; the home link was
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
  On 2026-12-07 the b83cd26 loader took 9m35s to pull and 4m41s to load, and the pod was Ready
  16 minutes after the apply. The next deploy that day kept the loader, and the pod was Ready in
  under 6 minutes.
  On 2026-12-09 the 5d74d4a loader took 20m19s to pull before the deploy, and the pod was Ready 5
  minutes after the apply.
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
  `prune-loader-images.sh` removes it. Its listing after the 2026-12-07 deploy, with the previous
  loader kept for a rollback and to be pruned later:

  ```
  keeping ghcr.io/inferara/soropg-sandbox@sha256:23b9c075c7908c73226ae03c9a74e71b701c45a7c679ed81a4c02c0791b325ed
  loader images no longer used:
    sha256:b8fe816e3c60782e1e174ce46cf221260e44a10fb1678ab3824b07619354bae2 5.2 GB ghcr.io/inferara/soropg-sandbox@sha256:d6acb8359ae3beb6dcd72c18dde8d0fdb22c08039adb4bd4007f6997a49dc8e9
  (listed only; run with --prune to remove them)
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
