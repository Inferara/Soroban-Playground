#!/usr/bin/env bash
# Sets up the machine that runs the IDE's jobs, or updates it. Run it there as root, from this
# folder, with the tunnel's public key; it can be run again at any time:
#
#   sudo ./setup.sh <file with the tunnel's public key> [<file with the gate's token>]
#
# The token is needed the first time, or to change it.
#
# It needs Ubuntu 24.04 with docker.io, nftables, xfsprogs and sshd, and 80 GB of free disk. README.md says what the machine does.
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "run it as root" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
. "$here/images.sh"
key=$(grep -E '^ssh-ed25519 [A-Za-z0-9+/=]+' "${1:?the tunnel public key file}" | cut -d' ' -f1,2)
[ "$(printf '%s\n' "$key" | wc -l)" = 1 ] && [ -n "$key" ] || { echo "$1 must hold one ssh-ed25519 public key" >&2; exit 1; }
for image in "$server_image" "$sandbox_image"; do
    [[ "$image" =~ ^ghcr\.io/inferara/soropg-(server|sandbox)@sha256:[0-9a-f]{64}$ ]] || { echo "images.sh: $image isn't pinned by a digest" >&2; exit 1; }
done

# The gate's token (see README.md). Only root can read it here.
if [ -n "${2:-}" ]; then
    token=$(tr -d '[:space:]' < "$2")
    [[ "$token" =~ ^[A-Za-z0-9+/=_-]{32,256}$ ]] || { echo "$2 doesn't hold a token of 32 to 256 letters and digits" >&2; exit 1; }
    (umask 077; printf 'SANDBOX_GATE_TOKEN=%s\n' "$token" > /etc/ide-gate-token.env)
fi
[ -s /etc/ide-gate-token.env ] || { echo "the gate has no token yet: give its file as well" >&2; exit 1; }

# More addresses the egress proxy must refuse, if /etc/ide-extra-deny holds any, separated by commas,
# spaces or line breaks (see ../k8s/README.md).
extra=
if [ -s /etc/ide-extra-deny ]; then
    read -r -a addresses <<<"$(tr -s ', \t\r\n' ' ' < /etc/ide-extra-deny)"
    [ "${#addresses[@]}" -gt 0 ] || { echo "/etc/ide-extra-deny holds no address" >&2; exit 1; }
    for address in "${addresses[@]}"; do
        [[ "$address" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || { echo "/etc/ide-extra-deny must hold IPv4 addresses only" >&2; exit 1; }
        extra+=",$address/32"
    done
fi

# The gate's user, and the tunnel's. Neither can log in or use Docker.
getent passwd ide-gate >/dev/null || useradd --system --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin ide-gate
getent passwd ide-tunnel >/dev/null || useradd --system --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin ide-tunnel
for user in ide-gate ide-tunnel; do
    ! id -nG "$user" | grep -qwE 'docker|sudo|adm' || { echo "$user is in a group it mustn't be in" >&2; exit 1; }
done

install -d -m 0755 /etc/nftables.d
changed_docker=false
cmp -s "$here/root/etc/docker/daemon.json" /etc/docker/daemon.json || changed_docker=true
(cd "$here/root" && find . -type f -print0) | while IFS= read -r -d '' file; do
    install -D -m 0644 -o root -g root "$here/root/$file" "/$file"
done
# No shell, no files, no other port (see also sshd_config.d/ide-tunnel.conf).
(umask 022; printf 'restrict,port-forwarding,permitopen="127.0.0.1:7443" %s ide-tunnel\n' "$key" > /etc/ssh/ide-tunnel.keys)
sshd -t
sysctl -q --load /etc/sysctl.d/60-ide.conf
systemctl daemon-reload
# Docker's storage (see var-lib-docker.mount). What Docker had before is kept beside it.
if ! mountpoint -q /var/lib/docker; then
    systemctl stop docker.socket docker.service
    if [ ! -e /var/lib/docker.xfs ]; then
        fallocate -l 80G /var/lib/docker.xfs.new
        mkfs.xfs -q -f /var/lib/docker.xfs.new
        mv /var/lib/docker.xfs.new /var/lib/docker.xfs
    fi
    [ -z "$(ls -A /var/lib/docker)" ] || mv /var/lib/docker "/var/lib/docker.before-$(date -u +%Y%m%d%H%M%S)"
    changed_docker=true
fi
systemctl enable -q --now var-lib-docker.mount
systemctl reload ssh
systemctl disable -q --now rpcbind.socket rpcbind.service 2>/dev/null || true
systemctl enable -q ide-firewall.service
systemctl restart ide-firewall.service
if $changed_docker; then systemctl restart docker.socket docker.service; fi

docker pull --quiet "$server_image"
docker pull --quiet "$sandbox_image"
# One registry cache per sandbox image, so a new image starts from its own crates.
digest=${sandbox_image##*:}
cat > /etc/ide-images.env <<EOF
IDE_SERVER_IMAGE=$server_image
IDE_SANDBOX_IMAGE=$sandbox_image
IDE_REGISTRY_VOLUME=soropg-registry-${digest:0:12}
IDE_GATE_USER=$(id -u ide-gate):$(id -g ide-gate)
IDE_DOCKER_GROUP=$(getent group docker | cut -d: -f3)
IDE_EGRESS_DENY=88.201.225.137/32,95.182.119.3/32$extra
EOF
systemctl enable -q ide-egress-proxy.service ide-gate.service ide-gate-port.socket
systemctl restart ide-egress-proxy.service ide-gate.service ide-gate-port.socket
echo "set up; now run check.sh"
