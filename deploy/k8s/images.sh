# Sourced by apply.sh and verify.sh.

# Where the images are built from: their commits must be on this branch.
source_repo=https://github.com/Inferara/Soroban-Playground.git
source_branch=main

# The oldest commit whose server image may be deployed (the gate in that image has the limits
# and the egress check, and the image has the egress proxy with its two lists and sign-in, the deployment relies on;
# an image without sign-in would ignore PORTAL_URL and run everyone's jobs; and it has SSH for the tunnel and sends the gate's token). Set together with the server
# digest in 10-soropg.yaml; until then nothing is applied.
min_server_commit=fc6d3f4113ee714a4b1ff21f70508401394663a8

# The sandbox image: the pinned build on ghcr.io, and its config digest, which is the image ID
# dind gives it once the loader has loaded it (SANDBOX_IMAGE in 10-soropg.yaml). The loader
# image is the same build's load-sha-<commit> tag. Set all three together.
sandbox_repo=ghcr.io/inferara/soropg-sandbox
sandbox_digest=sha256:92b0e4ad1e871f44148083e4bd489f361b4a7639b7cefad0c9f2ed2effced7d1
sandbox_config_id=sha256:788e987787994d645bbacba3620a2c6644579adeb7dcd24c74e254393ab007f7
