# Sourced by apply.sh and policy-check.sh. The build machine's address isn't kept in the repository:
# it is the `host` in the Secret stellar-ide-build-tunnel. 20-network-policies.yaml has an address
# that is never anyone's instead, and apply.sh puts the real one in its place.
address_placeholder=192.0.2.1/32

# is_public_address ADDRESS: a plain public IPv4 address.
is_public_address() {
    local a b c d part
    [[ "$1" =~ ^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$ ]] || return 1
    a=${BASH_REMATCH[1]} b=${BASH_REMATCH[2]} c=${BASH_REMATCH[3]} d=${BASH_REMATCH[4]}
    for part in "$a" "$b" "$c" "$d"; do
        [[ "$part" =~ ^(0|[1-9][0-9]*)$ ]] && [ "$part" -le 255 ] || return 1
    done
    case "$a.$b.$c" in
        0.* | 10.* | 127.* | 169.254.* | 192.168.* | 192.0.2 | 198.51.100 | 203.0.113) return 1 ;;
    esac
    [ "$a" -lt 224 ] || return 1
    [ "$a" -ne 172 ] || [ "$b" -lt 16 ] || [ "$b" -gt 31 ] || return 1
    [ "$a" -ne 100 ] || [ "$b" -lt 64 ] || [ "$b" -gt 127 ] || return 1
}

# build_machine_address NAMESPACE prints it, or fails.
build_machine_address() {
    local address
    address=$(kubectl -n "$1" get secret stellar-ide-build-tunnel -o jsonpath='{.data.host}' | base64 -d) || return 1
    is_public_address "$address" || return 1
    printf '%s\n' "$address"
}

# One more address the egress proxy must refuse can be set in the Secret stellar-ide-extra-deny, key
# `address`. It is optional. The manifests have a placeholder in its place, which apply.sh fills in;
# without the Secret the placeholder stays, and that is never anyone's address either.
extra_placeholder=192.0.2.2/32

# extra_denied_address NAMESPACE prints it, or nothing if there is none. Fails if it isn't a plain
# public address, or can't be read.
extra_denied_address() {
    local encoded address
    encoded=$(kubectl -n "$1" get secret stellar-ide-extra-deny --ignore-not-found -o jsonpath='{.data.address}') || return 1
    [ -n "$encoded" ] || return 0
    address=$(printf '%s' "$encoded" | base64 -d) || return 1
    is_public_address "$address" || return 1
    printf '%s\n' "$address"
}

# with_extra_denied ADDRESS: standard input with the address in the placeholder's place.
with_extra_denied() {
    if [ -n "$1" ]; then sed "s|${extra_placeholder//./\\.}|$1/32|g"; else cat; fi
}
