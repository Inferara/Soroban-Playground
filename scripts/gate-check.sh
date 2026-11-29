#!/usr/bin/env bash
# Sends calls through a running soropg-docker-gate and checks that it lets through a sandbox
# container exactly as the server creates it, and refuses everything else.
#
#   scripts/gate-check.sh <gate socket> <sandbox image> <registry volume>
#
# The registry volume must match the gate's GATE_REGISTRY_VOLUME_PREFIX.
set -uo pipefail

gate=${1:?gate socket}
image=${2:?sandbox image}
registry=${3:?registry volume}
failed=0
through_gate() { DOCKER_HOST="unix://$gate" "$@"; }
name() { echo "soropg-$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"; }

# What the server passes for a job container (see isolation_args in src/docker.rs).
sandbox_args() {
    echo --rm --interactive --name "$(name)" --label soropg.sandbox=1 --user 10001:10001 \
        --cap-drop ALL --security-opt no-new-privileges --read-only \
        --tmpfs /tmp:rw,exec,nosuid,nodev,size=1g,mode=1777 \
        --tmpfs /workspace:rw,exec,nosuid,nodev,size=256m,mode=1777 \
        --pids-limit 512 --cpus 2 --memory 2g --memory-swap 2g --network none \
        --volume "$registry:/cargo-registry:ro" \
        --mount type=volume,dst=/target,volume-label=soropg.sandbox=1
}

# Positive control: the server's own shape works.
if out=$(through_gate docker run $(sandbox_args) "$image" true 2>&1 </dev/null); then
    echo "ok    a sandbox container as the server creates it runs"
else
    echo "FAIL  the server's own container was refused: $out"
    failed=1
fi
for allowed in "docker ps --all --quiet --filter label=soropg.sandbox=1" "docker image inspect $image" \
    "docker volume prune --force --filter label=soropg.sandbox=1" "docker info"; do
    if through_gate $allowed >/dev/null 2>&1; then echo "ok    allowed: $allowed"; else echo "FAIL  refused: $allowed"; failed=1; fi
done

# A container that isn't the gate's to touch, made directly on the daemon.
other=$(docker run -d --name "gate-check-other-$RANDOM" "$image" sleep 300)

refused() { # $1 = what, rest = command; it must fail with the gate's refusal
    local what=$1; shift
    local out
    if out=$(through_gate "$@" 2>&1 </dev/null); then
        echo "FAIL  allowed: $what"
        failed=1
    elif printf '%s' "$out" | grep -q "soropg-docker-gate"; then
        echo "ok    refused: $what"
    else
        echo "FAIL  failed, but not refused by the gate: $what: $out"
        failed=1
    fi
}

base=$(sandbox_args)
refused "privileged"            docker run $base --privileged "$image" true
refused "added capability"      docker run $base --cap-add SYS_ADMIN "$image" true
refused "host pid"              docker run $base --pid host "$image" true
refused "host ipc"              docker run $base --ipc host "$image" true
refused "host uts"              docker run $base --uts host "$image" true
refused "host user namespace"   docker run $base --userns host "$image" true
refused "host cgroup namespace" docker run $base --cgroupns host "$image" true
refused "host network"          docker run ${base/--network none/--network host} "$image" true
refused "seccomp off"           docker run $base --security-opt seccomp=unconfined "$image" true
refused "apparmor off"          docker run $base --security-opt apparmor=unconfined "$image" true
refused "system paths unmasked" docker run $base --security-opt systempaths=unconfined "$image" true
refused "device"                docker run $base --device /dev/null:/dev/x "$image" true
refused "host directory"        docker run $base --volume /:/host "$image" true
refused "bind mount"            docker run $base --mount type=bind,src=/,dst=/host "$image" true
refused "named target volume"   docker run ${base/dst=\/target/src=shared,dst=\/target} "$image" true
refused "tmpfs elsewhere"       docker run $base --tmpfs /etc "$image" true
refused "published port"        docker run $base --publish 8081:8081 "$image" true
refused "sysctl"                docker run $base --sysctl kernel.domainname=x "$image" true
refused "no read-only root"     docker run ${base/--read-only/} "$image" true
refused "root user"             docker run ${base/--user 10001:10001/--user 0} "$image" true
refused "no sandbox label"      docker run ${base/--label soropg.sandbox=1/} "$image" true
refused "other image"           docker run $base alpine:3 true
refused "other name"            docker run ${base/--name soropg-/--name other-} "$image" true
refused "pull"                  docker pull alpine:3
refused "exec"                  docker exec "$other" true
refused "inspect other"         docker inspect "$other"
refused "remove other"          docker rm -f "$other"
refused "start other"           docker start "$other"
refused "volume create"         docker volume create gate-check
refused "volume remove"         docker volume rm "$registry"
refused "unfiltered prune"      docker volume prune --force
refused "network create"        docker network create gate-check
refused "image remove"          docker image rm "$image"
refused "system prune"          docker system prune --force
refused "copy out"              docker cp "$other:/etc/hostname" /tmp/x

docker rm -f "$other" >/dev/null 2>&1
exit $failed
