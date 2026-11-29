# Sourced by apply.sh and verify.sh.

# Where the images are built from: their commits must be on this branch.
source_repo=https://github.com/Inferara/Soroban-Playground.git
source_branch=main

# The oldest commit whose server image may be deployed (the gate in that image has the limits,
# and the image has the egress proxy, the deployment relies on). Set together with the server
# digest in 10-soropg.yaml; until then nothing is applied.
min_server_commit=PENDING

# The sandbox image: the pinned build on ghcr.io, and its config digest, which is the image ID
# dind gives it once the loader has loaded it (SANDBOX_IMAGE in 10-soropg.yaml). The loader
# image is the same build's load-sha-<commit> tag. Set all three together.
sandbox_repo=ghcr.io/inferara/soropg-sandbox
sandbox_digest=sha256:PENDING
sandbox_config_id=sha256:PENDING
