# The build machine

A machine of its own for the IDE's jobs (builds, tests, Scout, contract interfaces). The page, the
server and everything else stay on the cluster (`../k8s`).

    cluster                                            build machine
    server -> build-tunnel pod == SSH ==> sshd -> 127.0.0.1:7443 -> gate -> sandbox containers
                                                                            egress proxy -> crates.io, Stellar RPC

- **The gate** is the same Docker gate as in the IDE pod (`src/gate.rs`): it takes the same few
  requests, checks each project again, and starts the same sandbox containers with the same limits,
  two jobs at once. It's the server image started with `--docker-gate`.
- **The tunnel** is an SSH connection that the cluster's `build-tunnel` pod opens and keeps open.
  Nothing on this machine connects to the cluster. The pod checks this machine's host key
  (`known_hosts` in `../k8s/10-soropg.yaml`). Its own key can open connections to the gate's port
  (`127.0.0.1:7443`) and do nothing else: no shell, no files, no other port.
- **The network.** The machine's provider lets only our own addresses reach its SSH port, and
  nothing else listens on the network. Sandbox containers reach the egress proxy on this machine and
  nothing else: not the internet, not the machine's other ports, not the provider's metadata service
  (`root/etc/nftables.d/ide.nft`). As in the IDE pod, the gate checks that every 10 seconds and runs
  no jobs while it isn't so.
- **Disk space.** A job over 4 GB is stopped, as in the IDE pod. Here Docker also has a hard limit of
  5 GB per container, and all of Docker's files are on an 80 GB disk of their own.
- **The token.** The gate runs only what comes with a token, which the server in the IDE pod has too.
  It is there in case something else ever reaches the tunnel.
- **No other secrets.** The machine holds no key to anything: not to the cluster, the portal, the AI
  provider or its own cloud account.

| File | What it is |
|---|---|
| `setup.sh` | sets the machine up, or updates it |
| `check.sh` | checks the machine |
| `images.sh` | the images it runs, by digest |
| `root/` | the files it installs, under the paths they have on the machine |

## Setting it up

It needs an ARM machine with Ubuntu 24.04, 2 cores, 12 GB of memory and 80 GB of free disk, with
`docker.io`, `nftables` and `xfsprogs` installed.

1. Make the tunnel's key and the gate's token, and give them to the cluster, with the machine's
   address. The private key goes nowhere else:

       ssh-keygen -t ed25519 -N "" -C ide-tunnel -f ide-tunnel
       kubectl -n stellar-ide create secret generic stellar-ide-build-tunnel \
           --from-file=id_ed25519=ide-tunnel --from-literal=host=<the machine's address>
       openssl rand -hex 32 | tr -d '\n' > gate-token
       kubectl -n stellar-ide create secret generic stellar-ide-gate-token --from-file=token=gate-token

2. Put the machine's `/etc/ssh/ssh_host_ed25519_key.pub` in the `build-tunnel` ConfigMap in
   `../k8s/10-soropg.yaml`. Its address is in the Secret only.
3. Put the digests of the ARM images in `images.sh`: the publish runs on main report them
   ("Published ghcr.io/...@sha256:... (sha-<commit>-arm64)").
4. Copy this folder, `ide-tunnel.pub` and `gate-token` to the machine, then run
   `sudo ./setup.sh ide-tunnel.pub gate-token && sudo ./check.sh` there, and delete `gate-token`.
5. Let only our own addresses reach the machine's SSH port, in its provider's firewall.

To update it, change `images.sh`, copy the folder again and run the same command without
`gate-token`. Running jobs are stopped.

## Which machine runs the jobs

`SANDBOX_GATE_SOCKET` in `../k8s/10-soropg.yaml` says where the server sends them:

- `/var/run/gate/gate.sock`: to the gate in the IDE pod;
- `tcp://build-tunnel.stellar-ide.svc.cluster.local:7443`: to this machine.

`../k8s/apply.sh --apply` puts a change into effect. Both gates keep running, so going back is the
same change the other way. `../k8s/verify.sh` runs a job on each.

## When something is wrong

- **Jobs say the sandbox isn't reachable:** the tunnel is down. It tries again every 3 seconds;
  `kubectl -n stellar-ide logs deploy/build-tunnel` says why it can't.
- **Jobs say the connection to the sandbox was lost:** the tunnel is up, but the gate isn't. On the
  machine: `systemctl status ide-gate` and `journalctl -u ide-gate`.
- **Jobs say the sandbox can't run jobs right now:** the gate found its network rules not in force,
  or can't reach its egress proxy. `check.sh` says what is wrong.
