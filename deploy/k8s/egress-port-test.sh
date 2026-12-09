#!/usr/bin/env bash
# Checks that the containers dind starts can't reach the egress proxy's port for the server
# (9443) or the tunnel to the build machine (7443), by running the dind container's own start script from 10-soropg.yaml next to a
# stand-in for the proxy. Needs Docker (for a privileged container) and python3 with PyYAML;
# CI runs it.
#
#   deploy/k8s/egress-port-test.sh
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
dind_field() {
    python3 - "$here/10-soropg.yaml" "$1" <<'PY'
import sys
import yaml

for doc in yaml.safe_load_all(open(sys.argv[1], encoding="utf-8")):
    if doc["kind"] == "Deployment" and doc["metadata"]["name"] == "soropg":
        dind = next(c for c in doc["spec"]["template"]["spec"]["initContainers"] if c["name"] == "dind")
        print(dind["image"] if sys.argv[2] == "image" else dind["command"][-1])
PY
}
image=$(dind_field image)
script=$(dind_field script)
# dind gets the image by a name, since a saved image has no digest.
tag=egress-port-test:dind
id=egress-port-test-$$
failed=0
check() { if [ "$1" = "$2" ]; then echo "ok    $3"; else echo "FAIL  $3 ($1, not $2)"; failed=1; fi; }

cleanup() {
    docker rm -fv "$id-dind" "$id-proxy" >/dev/null 2>&1 || true
    docker network rm "$id" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker pull -q "$image" >/dev/null
docker tag "$image" "$tag"
docker network create "$id" >/dev/null

# The stand-in: a listener on each of the proxy's two Service ports, and on the tunnel's.
docker run -d --name "$id-proxy" --network "$id" --entrypoint sh "$image" \
    -c 'nc -lk -p 443 -e true & nc -lk -p 7443 -e true & exec nc -lk -p 9443 -e true' >/dev/null
proxy=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$id-proxy")
[ -n "$proxy" ] || { echo "the stand-in for the proxy has no address"; exit 1; }

docker run -d --privileged --name "$id-dind" --network "$id" \
    -e DOCKER_HOST=unix:///var/run/docker/docker.sock --entrypoint sh "$image" -c "$script" >/dev/null
in_dind() { docker exec "$id-dind" "$@"; }
up=
for _ in $(seq 1 60); do
    if in_dind docker info >/dev/null 2>&1; then up=1; break; fi
    sleep 1
done
[ -n "$up" ] || { echo "dind didn't start:"; docker logs --tail 20 "$id-dind"; exit 1; }
docker save "$tag" | docker exec -i "$id-dind" docker load -q >/dev/null

# From the pod itself (where the server runs), and from a container dind starts.
from_pod() { if in_dind nc -z -w 5 "$proxy" "$1" >/dev/null 2>&1; then echo open; else echo blocked; fi; }
from_container() {
    if in_dind docker run --rm --entrypoint nc "$tag" -z -w 5 "$proxy" "$1" >/dev/null 2>&1; then echo open; else echo blocked; fi
}
check "$(from_pod 443)" open "the pod reaches the proxy on 443"
for port in 9443 7443; do check "$(from_pod $port)" open "the pod reaches port $port"; done
check "$(from_container 443)" open "a container reaches the proxy on 443"
for port in 9443 7443; do
    check "$(from_container $port)" blocked "a container can't reach port $port"
    # Without the rule it could, so the rule is what blocks it.
    in_dind iptables -t mangle -D PREROUTING -p tcp --dport $port -j DROP
    check "$(from_container $port)" open "without the rule, a container reaches port $port"
done
exit $failed
