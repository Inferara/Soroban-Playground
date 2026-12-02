# Sourced by apply.sh and verify.sh.

# Where the images are built from: their commits must be on this branch.
source_repo=https://github.com/Inferara/Soroban-Playground.git
source_branch=main

# The oldest commit whose server image may be deployed (the gate in that image has the limits
# and the egress check, and the image has the egress proxy and sign-in, the deployment relies on;
# an image without sign-in would ignore PORTAL_URL and run everyone's jobs). Set together with the server
# digest in 10-soropg.yaml; until then nothing is applied.
min_server_commit=bbe4b2df82f5e3f12e61e929a74b39ebd753c3da

# The sandbox image: the pinned build on ghcr.io, and its config digest, which is the image ID
# dind gives it once the loader has loaded it (SANDBOX_IMAGE in 10-soropg.yaml). The loader
# image is the same build's load-sha-<commit> tag. Set all three together.
sandbox_repo=ghcr.io/inferara/soropg-sandbox
sandbox_digest=sha256:ec1e4059cd67dff55e637c066fc804c1df3fb9d849cd235630fd9525f4527d80
sandbox_config_id=sha256:033e94528be19085848ff7621674e22b8c6fda5b87bbcf613384b9f0c6d89d4d
