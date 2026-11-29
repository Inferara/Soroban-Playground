#!/usr/bin/env bash
# Fails if an image's configuration or build history holds something that looks like a secret:
# an environment variable named like a key, token or password that has a value, or a known
# token format anywhere in the image config or layer commands. The layer contents are checked
# separately by a Trivy secret scan in the workflow.
#
#   scripts/scan-image-secrets.sh <image>
set -euo pipefail

image=${1:?usage: scan-image-secrets.sh <image>}

# Known token formats: GitHub, OpenRouter/OpenAI-style, AWS, Slack, private keys.
token_formats='(gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-(or-v1-|proj-|ant-)?[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----)'
# Environment variables that must never carry a value inside an image.
secret_names='^[A-Za-z0-9_]*(KEY|TOKEN|SECRET|PASSW|CREDENTIAL|PRIVATE)[A-Za-z0-9_]*=.+'

found=0

env_lines=$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$image")
if bad=$(printf '%s\n' "$env_lines" | grep -E "$secret_names"); then
    echo "Environment variables with secret-like names have values in $image:" >&2
    printf '%s\n' "$bad" | sed -E 's/=.*/=<redacted>/' >&2
    found=1
fi

config=$(docker image inspect "$image")
history=$(docker history --no-trunc --format '{{.CreatedBy}}' "$image")
for what in config history; do
    if printf '%s\n' "${!what}" | grep -Eq "$token_formats"; then
        echo "The image $what of $image contains something in a known token format." >&2
        found=1
    fi
done

if [ "$found" -ne 0 ]; then
    exit 1
fi
echo "No secrets found in the config or history of $image."
