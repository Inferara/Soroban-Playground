#!/bin/sh
# Measures the peak memory of the docker CLI this image ships while it runs a container the way
# a sandbox job does: a project fed on stdin, output read from stdout. The Docker gate counts
# DOCKER_CLI_BYTES (src/gate.rs, 64 MiB) for each docker process it runs; this fails if one
# uses more. Runs inside the server image, with the Docker socket mounted.
#
#   sh docker-cli-memory.sh <image to run>
set -eu
image=$1
limit_kb=65536

head -c 2000000 /dev/urandom \
    | docker run -i --rm --network none --entrypoint sh "$image" \
        -c 'cat >/dev/null; head -c 3000000 /dev/zero | base64; sleep 4' >/dev/null &
cli=$!
sleep 3
peak_kb=$(awk '/^VmHWM:/ {print $2}' "/proc/$cli/status")
wait "$cli"
echo "docker CLI peak memory: ${peak_kb} kB (allowed ${limit_kb} kB)"
[ -n "$peak_kb" ] && [ "$peak_kb" -le "$limit_kb" ]
