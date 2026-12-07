#!/usr/bin/env bash
# Checks that the containers dind starts are within the dind container's own limits, by running
# its start script from 10-soropg.yaml the way Kubernetes runs a privileged container: in the
# host's cgroup namespace. Needs Docker on cgroup v2 (for a privileged container) and python3 with
# PyYAML; CI runs it.
#
#   deploy/k8s/job-cgroup-test.sh
set -euo pipefail
# Git Bash on Windows would otherwise turn the container paths below into Windows paths.
export MSYS_NO_PATHCONV=1

here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
dind_field() {
    python3 - "$1" <<'PY'
import sys
import yaml

for doc in yaml.safe_load_all(open("10-soropg.yaml", encoding="utf-8")):
    if doc["kind"] == "Deployment" and doc["metadata"]["name"] == "soropg":
        dind = next(c for c in doc["spec"]["template"]["spec"]["initContainers"] if c["name"] == "dind")
        print(dind["image"] if sys.argv[1] == "image" else dind["command"][-1])
PY
}
image=$(dind_field image | tr -d '\r')
script=$(dind_field script | tr -d '\r')
tag=job-cgroup-test:dind
dind=job-cgroup-test-$$
failed=0
check() { if [ "$1" = "$2" ]; then echo "ok    $3"; else echo "FAIL  $3 ($1, not $2)"; failed=1; fi; }
trap 'docker rm -fv "$dind" >/dev/null 2>&1 || true' EXIT

docker pull -q "$image" >/dev/null
docker tag "$image" "$tag"
# The start script does what the image's own wrapper would (see there), as it was in this version.
wrapper=$(docker run --rm --network none --entrypoint sha256sum "$image" /usr/local/bin/dind | cut -d' ' -f1)
check "$wrapper" 673bb7adc8b463b56e9e929672ea74b40951f655a023d0b9801f46c9da4bc509 "the image's dind wrapper is the one the start script was written from"
docker run -d --privileged --cgroupns host --memory 1g --memory-swap 1g --cpus 1 --oom-score-adj 968 --name "$dind" \
    -e DOCKER_HOST=unix:///var/run/docker/docker.sock --entrypoint sh "$image" -c "$script" >/dev/null
in_dind() { docker exec "$dind" "$@"; }
up=
for _ in $(seq 1 60); do
    if in_dind docker info >/dev/null 2>&1; then up=1; break; fi
    sleep 1
done
[ -n "$up" ] || { echo "dind didn't start:"; docker logs --tail 20 "$dind"; exit 1; }
docker save "$tag" | docker exec -i "$dind" docker load -q >/dev/null

# Where the processes are, as the host sees them.
own=$(in_dind sed -n 's/^0:://p' /proc/1/cgroup)
case "$own" in
    */init) own=${own%/init}; echo "ok    dockerd moved to a cgroup of its own" ;;
    *) echo "FAIL  dockerd is in $own"; exit 1 ;;
esac
check "$(in_dind cat "/sys/fs/cgroup$own/memory.max")" 1073741824 "the cgroup above it has the dind container's memory limit"
check "$(in_dind cat "/sys/fs/cgroup$own/jobs/memory.max")" 536870912 "half of it is for the containers"
job=$(in_dind docker run -d --network none --entrypoint sleep "$tag" 300)
pid=$(in_dind docker inspect -f '{{.State.Pid}}' "$job")
check "$(in_dind sed -n 's/^0:://p' "/proc/$pid/cgroup")" "$own/jobs/$job" "a container dind starts is below it"
in_dind docker rm -f "$job" >/dev/null

# A container's own limit still works, and one without a limit is stopped at the limit for all of
# them. dockerd survives that, also with what Kubernetes sets: at the limit of the whole container,
# everything in it is killed.
in_dind sh -c "echo 1 > /sys/fs/cgroup$own/memory.oom.group"
eat='tail -c 3000m /dev/zero'
for limit in 64m none; do
    option=; [ "$limit" = none ] || option="--memory $limit --memory-swap $limit"
    # shellcheck disable=SC2086
    if in_dind docker run --rm --network none $option --entrypoint sh "$tag" -c "$eat" >/dev/null 2>&1; then
        result=finished
    else
        result=stopped
    fi
    check "$result" stopped "a container that wants 3 GB is stopped (its own limit: $limit)"
done
if in_dind docker info >/dev/null 2>&1; then still=up; else still=down; fi
check "$still" up "dockerd still runs"
check "$(docker inspect -f '{{.RestartCount}} {{.State.Running}}' "$dind")" "0 true" "and so does its container"
exit $failed
