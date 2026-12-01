#!/usr/bin/env bash
# Checks env-value.py on the ways a manifest can write MCP_MIN_VERSION (the forms apply.sh must
# not miss), and on the ones it must refuse. Run from anywhere; CI runs it.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
failures=0

# expect <case> <exit code> <stdout> <manifest>
expect() {
    local name=$1 code=$2 out=$3 manifest=$4 got_out got_code=0
    printf '%s' "$manifest" > "$work/m.yaml"
    got_out=$(python3 "$here/env-value.py" "$work/m.yaml" MCP_MIN_VERSION 2>/dev/null) || got_code=$?
    if [ "$got_code" != "$code" ] || [ "$got_out" != "$out" ]; then
        echo "FAIL $name: exit $got_code, output '$got_out' (wanted exit $code, '$out')"
        failures=$((failures + 1))
    else
        echo "ok   $name"
    fi
}

deployment() { # the env lines go under the server container
    cat <<EOF
apiVersion: apps/v1
kind: Deployment
metadata:
  name: soropg
spec:
  template:
    spec:
      containers:
        - name: server
          image: example
          env:
$1
        - name: gate
          image: example
EOF
}

expect "not set" 0 "" "$(deployment '            - name: PORT
              value: "8080"')"
expect "plain" 0 "0.2.0" "$(deployment '            - name: MCP_MIN_VERSION
              value: 0.2.0')"
expect "quoted name and value" 0 "0.2.0" "$(deployment '            - name: "MCP_MIN_VERSION"
              value: "0.2.0"')"
expect "single quotes, trailing comment" 0 "0.3.1" "$(deployment "            - name: 'MCP_MIN_VERSION'  # the minimum
              value: '0.3.1'  # set with the fix")"
expect "inline map" 0 "0.2.0" "$(deployment '            - {name: MCP_MIN_VERSION, value: "0.2.0"}')"
expect "value before name" 0 "0.2.0" "$(deployment '            - value: 0.2.0
              name: MCP_MIN_VERSION')"
expect "commented out" 0 "" "$(deployment '            # - name: MCP_MIN_VERSION
            #   value: 9.9.9
            - name: PORT
              value: "8080"')"
expect "from a Secret: refused" 1 "" "$(deployment '            - name: MCP_MIN_VERSION
              valueFrom:
                secretKeyRef: {name: s, key: k}')"
expect "outside env (a ConfigMap): refused" 1 "" "$(deployment '            - name: PORT
              value: "8080"')
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: x
data:
  MCP_MIN_VERSION: 9.9.9"
expect "two containers disagree: refused" 1 "" "apiVersion: v1
kind: Pod
metadata:
  name: p
spec:
  containers:
    - name: a
      env: [{name: MCP_MIN_VERSION, value: 0.2.0}]
    - name: b
      env: [{name: MCP_MIN_VERSION, value: 0.3.0}]"

[ "$failures" -eq 0 ] || { echo "$failures case(s) failed"; exit 1; }
echo "all cases pass"
