#!/usr/bin/env bash
# Checks the build machine against what it is meant to be. Run it there, as root, after setup.sh:
#
#   sudo ./check.sh
#
# It changes nothing; it starts a few short-lived containers.
set -uo pipefail
[ "$(id -u)" = 0 ] || { echo "run it as root" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
. "$here/images.sh"
failed=0
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; failed=1; }
expect() { if [ "$1" = "$2" ]; then pass "$3"; else fail "$3 ($1, not $2)"; fi; }

# --- The files are the ones in this folder, and everything runs.
while IFS= read -r file; do
    cmp -s "$here/root/$file" "/$file" && pass "/$file is as in this folder" || fail "/$file differs from this folder"
done < <(cd "$here/root" && find . -type f | sed 's|^\./||' | sort)
for unit in docker var-lib-docker.mount ide-firewall ide-egress-proxy ide-gate ide-gate-port.socket; do
    expect "$(systemctl is-active "$unit")" active "$unit is running"
    expect "$(systemctl is-enabled "$unit" 2>/dev/null)" enabled "$unit starts with the machine"
done

# --- The images are the pinned ones.
expect "$(docker inspect --format '{{.Config.Image}}' ide-gate)" "$server_image" "the gate runs the pinned server image"
expect "$(docker inspect --format '{{.Config.Image}}' ide-egress-proxy)" "$server_image" "the egress proxy runs the pinned server image"
expect "$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' ide-gate | sed -n 's/^SANDBOX_IMAGE=//p')" "$sandbox_image" "the gate uses the pinned sandbox image"
docker image inspect "$sandbox_image" >/dev/null 2>&1 && pass "the sandbox image is here" || fail "the sandbox image isn't here"

# --- Nothing listens to the network but SSH (and the machine's own DHCP and DNS clients).
public=$(ss -Hltn | awk '{print $4}' | grep -vE '^(127\.|\[::1\]|172\.17\.0\.1:443$)' | grep -vE '^(0\.0\.0\.0|\[::\]|\*):22$' | sort -u | tr '\n' ' ')
expect "${public:-none}" none "nothing but SSH listens on the network"
expect "$(sshd -T 2>/dev/null | awk '$1 == "passwordauthentication" {print $2}')" no "SSH takes no passwords"

# --- The tunnel's key opens the gate's port, and nothing else.
settings=$(sshd -T -C user=ide-tunnel,host=x,addr=127.0.0.1 2>/dev/null)
for want in "allowtcpforwarding local" "permitopen 127.0.0.1:7443" "permitlisten none" "allowstreamlocalforwarding no" \
    "permittunnel no" "permittty no" "maxsessions 0" "forcecommand /usr/sbin/nologin" "authenticationmethods publickey"; do
    grep -qxF "$want" <<<"$settings" && pass "the tunnel: $want" || fail "the tunnel: not \"$want\""
done
expect "$(grep -c . /etc/ssh/ide-tunnel.keys)" 1 "the tunnel has one key"
for user in ide-tunnel ide-gate; do
    expect "$(id -nG "$user")" "$user" "$user is in no other group"
done

# --- The gate runs nothing without its token.
expect "$(stat -c '%a %U' /etc/ide-gate-token.env)" "600 root" "only root can read the gate's token"
expect "$(python3 -c '
import socket, struct
body = b"{}"
with socket.create_connection(("127.0.0.1", 7443), timeout=10) as gate:
    gate.sendall(b"Q" + struct.pack(">I", len(body)) + body)
    reply = b""
    while chunk := gate.recv(4096):
        reply += chunk
print("refused" if b"accept this server" in reply else reply)' 2>&1)" refused "the gate refuses a request without its token"

# --- Sandbox containers: root inside is nobody outside, and they can't reach one another.
expect "$(docker run --rm --network none --entrypoint cat "$server_image" /proc/self/uid_map | awk '{print ($1 == 0 && $2 >= 100000) ? "yes" : "no"}')" yes "containers run in a user namespace"
expect "$(docker network inspect bridge --format '{{index .Options "com.docker.network.bridge.enable_icc"}}')" false "containers can't reach one another"

# --- A job can't use more disk than its share, not even in a file it has deleted and holds open, and
# Docker can't use more than its own disk.
expect "$(findmnt -n -o FSTYPE /var/lib/docker)" xfs "Docker's storage is a disk of its own"
expect "$(docker run --rm --network none --user 10001:10001 --entrypoint python3 "$sandbox_image" -c '
import os, tempfile
written, chunk = 0, b"7" * (64 << 20)
with tempfile.TemporaryFile(dir="/target") as file:
    try:
        while written < 8 << 30:
            written += file.write(chunk)
        print("written", written)
    except OSError as error:
        print("stopped" if 4 << 30 < written < 6 << 30 else written, error.strerror)' 2>&1)" "stopped No space left on device" "a container can't use more than 5 GB of disk"

# --- A container with network reaches the egress proxy and nothing else. This machine itself
# reaches the same targets, so a blocked one means something.
own=$(ip -4 -o addr show scope global | awk '$2 != "docker0" {sub("/.*", "", $4); print $4; exit}')
tcp() { timeout 5 bash -c "</dev/tcp/$1/$2" 2>/dev/null && echo open || echo blocked; }
from_container() { docker run --rm --network bridge --entrypoint bash "$server_image" -c "timeout 5 bash -c '</dev/tcp/$1/$2'" >/dev/null 2>&1 && echo open || echo blocked; }
expect "$(from_container 172.17.0.1 443)" open "a container reaches the egress proxy"
for target in 1.1.1.1:443 "$own:22" 172.17.0.1:22 169.254.169.254:80; do
    host=${target%:*} port=${target#*:}
    if [ "$(tcp "$host" "$port")" != open ]; then
        fail "this machine can't reach $target, so a blocked result proves nothing"
    else
        expect "$(from_container "$host" "$port")" blocked "a container can't reach $target"
    fi
done
# Through the proxy: the allowed hosts answer with their own certificates, others don't.
through_proxy() {
    docker run --rm --network bridge --add-host "$1:172.17.0.1" --entrypoint python3 "$sandbox_image" -c '
import socket, ssl, sys
name = sys.argv[1]
try:
    with socket.create_connection((name, 443), timeout=10) as raw, ssl.create_default_context().wrap_socket(raw, server_hostname=name):
        print("open")
except Exception:
    print("refused")' "$1"
}
for name in index.crates.io static.crates.io soroban-testnet.stellar.org mainnet.sorobanrpc.com; do
    expect "$(through_proxy "$name")" open "through the proxy: $name"
done
for name in github.com example.com; do
    expect "$(through_proxy "$name")" refused "through the proxy: $name is refused"
done
docker logs ide-gate 2>&1 | grep 'egress check: ' | tail -n 1 | grep -q 'the network policy is in force' && pass "the gate sees the network rules in force" || fail "the gate says the network rules aren't in force"

# --- Security updates install themselves.
expect "$(apt-config dump APT::Periodic::Unattended-Upgrade | grep -oE '"[0-9]+"')" '"1"' "security updates install themselves"
exit $failed
