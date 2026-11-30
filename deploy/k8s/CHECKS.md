# Deployment checks

What `verify.sh` and `load-check.sh` reported on the deployed IDE. Re-run them after any change
to the manifests or the images, and replace the output below.

Last run on the dev cluster on 2026-11-30, with this branch's manifests applied by
`apply.sh --apply`. Addresses on the node's LAN are left out below.

## Deployed images

- IDE server and Docker gate: `ghcr.io/inferara/soropg-server@sha256:62cf8763c1a7cc89d7f1091af1228020e6a3ca0e64e65bac20e6045f13682d31`,
  built from b71c8ac706e3409b58bf63895efc8e1466f9a0fc.
- Egress proxy: the same server image, run with `--egress-proxy`.
- dind: `docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac`.
- Loader: `ghcr.io/inferara/soropg-sandbox@sha256:3191f90a0ea5d1625148a9b6d48de2ebd59c144c781d452f2cf2820b4b591497`
  (5.07 GB, 37 layers).
- Sandbox image in dind: `sha256:e8ee3acdf45e8c3c391204e359e915123e76bcb411d3d3d4af0cc87cca996531`, the config of
  `ghcr.io/inferara/soropg-sandbox@sha256:e3cbc12559361d31f51f833f3a73ff57b17b70d7ab550c430fbf326aa47b1cdb`.

## verify.sh

```
pod soropg-866874b8df-r7tk8
egress proxy pod egress-proxy-5b67b8fc97-jqxst
ok    pinned: docker:28-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac
ok    pinned: ghcr.io/inferara/soropg-server@sha256:62cf8763c1a7cc89d7f1091af1228020e6a3ca0e64e65bac20e6045f13682d31
ok    pinned: ghcr.io/inferara/soropg-sandbox@sha256:3191f90a0ea5d1625148a9b6d48de2ebd59c144c781d452f2cf2820b4b591497
ok    pinned: ghcr.io/inferara/soropg-server@sha256:62cf8763c1a7cc89d7f1091af1228020e6a3ca0e64e65bac20e6045f13682d31
ok    pinned: ghcr.io/inferara/soropg-server@sha256:62cf8763c1a7cc89d7f1091af1228020e6a3ca0e64e65bac20e6045f13682d31
ok    dind has the sandbox image sha256:e8ee3acdf45e8c3c391204e359e915123e76bcb411d3d3d4af0cc87cca996531
ok    ghcr.io/inferara/soropg-sandbox@sha256:e3cbc12559361d31f51f833f3a73ff57b17b70d7ab550c430fbf326aa47b1cdb has config sha256:e8ee3acdf45e8c3c391204e359e915123e76bcb411d3d3d4af0cc87cca996531
ok    server and gate run commit b71c8ac706e3409b58bf63895efc8e1466f9a0fc, on main and no older than b71c8ac706e3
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

```
ok    claimed addresses are ignored: the third build from this machine was refused
ok    another client (a pod, through Traefik) was accepted and built while this machine's job ran
ok    this machine's two accepted builds both finished
```

## The loader on the node

- Pull: kubelet pulled the loader in 7m31s.
- Load: the loader init container (`docker load` and the image ID check) took 4m48s on an idle
  node and 9m23s on a loaded one.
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
- After a node restart, run `verify.sh` before the IDE takes traffic again. Once the policies
  were in place but not enforced, and only its reachability probes (the "blocked" lines, each
  against a control) showed it. The exact policy checks passed.
