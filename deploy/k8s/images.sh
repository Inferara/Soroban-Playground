# Sourced by apply.sh and verify.sh.

# Where the images are built from: their commits must be on this branch.
source_repo=https://github.com/Inferara/Soroban-Playground.git
source_branch=main

# The oldest commit whose server image may be deployed (the gate in that image has the limits
# the deployment relies on). Set together with the server digest in 10-soropg.yaml; until then
# nothing is applied.
min_server_commit=9da1be1923c625d904b8e968d993b438be1ca555
