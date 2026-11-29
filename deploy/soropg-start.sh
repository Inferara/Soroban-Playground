#!/bin/sh
# Entry point of the server image: waits for the Docker daemon that DOCKER_HOST points at,
# makes sure the sandbox image (SANDBOX_IMAGE) is there, then starts the server on PORT.
set -eu

tries=0
until docker info >/dev/null 2>&1; do
    tries=$((tries + 1))
    if [ "$tries" -gt 90 ]; then
        echo "The Docker daemon at ${DOCKER_HOST:-the default socket} did not answer." >&2
        exit 1
    fi
    sleep 2
done

if [ -n "${SANDBOX_IMAGE:-}" ] && ! docker image inspect "$SANDBOX_IMAGE" >/dev/null 2>&1; then
    echo "Pulling the sandbox image $SANDBOX_IMAGE" >&2
    docker pull --quiet "$SANDBOX_IMAGE" >&2
fi

exec /usr/local/bin/soroban-playground --port "${PORT:-8080}"
