#!/bin/sh
# Entry point of the server image. With a Docker gate (SANDBOX_GATE_SOCKET), waits for the
# gate's socket, unless the gate is on another machine (tcp://): the page works without it, so
# the server doesn't wait for that one. Without a gate, waits for the Docker daemon that DOCKER_HOST points at and makes
# sure the sandbox image (SANDBOX_IMAGE) is there. Then starts the server on PORT.
set -eu

case "${SANDBOX_GATE_SOCKET:-}" in tcp://*) exec /usr/local/bin/soroban-playground --port "${PORT:-8080}" ;; esac

if [ -n "${SANDBOX_GATE_SOCKET:-}" ]; then
    tries=0
    until [ -S "$SANDBOX_GATE_SOCKET" ]; do
        tries=$((tries + 1))
        if [ "$tries" -gt 90 ]; then
            echo "The Docker gate's socket $SANDBOX_GATE_SOCKET did not appear." >&2
            exit 1
        fi
        sleep 2
    done
    exec /usr/local/bin/soroban-playground --port "${PORT:-8080}"
fi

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
