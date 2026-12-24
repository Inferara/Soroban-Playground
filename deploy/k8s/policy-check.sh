#!/usr/bin/env bash
# The network policies the IDE relies on, and how verify.sh checks them. verify.sh sources this
# file; run on its own, it tests those checks offline (no cluster needed):
#
#   deploy/k8s/policy-check.sh --self-test
#
# Policies add up: every policy that selects a pod adds to what it may do. So the namespace must
# hold exactly the policies in 20-network-policies.yaml, each exactly as written there. The five
# that keep sandbox traffic in (the IDE pod's egress, and the egress proxy's and the build tunnel's
# ingress and egress) must also equal the specs written out below, so a change to the file can't widen them unnoticed.

policy_names="build-tunnel-egress build-tunnel-ingress egress-proxy-egress egress-proxy-ingress soropg-egress soropg-ingress"
strict_names="soropg-egress egress-proxy-ingress egress-proxy-egress build-tunnel-ingress build-tunnel-egress"
policy_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
. "$policy_dir/build-machine-address.sh"

expected_spec() {
    case "$1" in
        soropg-egress) cat <<'JSON'
{"podSelector": {"matchLabels": {"app": "soropg"}}, "policyTypes": ["Egress"], "egress": [
  {"to": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "kube-system"}},
           "podSelector": {"matchLabels": {"k8s-app": "kube-dns"}}}],
   "ports": [{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}]},
  {"to": [{"podSelector": {"matchLabels": {"app": "egress-proxy"}}}],
   "ports": [{"protocol": "TCP", "port": 8443}, {"protocol": "TCP", "port": 9443}]},
  {"to": [{"podSelector": {"matchLabels": {"app": "build-tunnel"}}}],
   "ports": [{"protocol": "TCP", "port": 7443}]}]}
JSON
            ;;
        build-tunnel-ingress) cat <<'JSON'
{"podSelector": {"matchLabels": {"app": "build-tunnel"}}, "policyTypes": ["Ingress"], "ingress": [
  {"from": [{"podSelector": {"matchLabels": {"app": "soropg"}}}],
   "ports": [{"protocol": "TCP", "port": 7443}]}]}
JSON
            ;;
        build-tunnel-egress) cat <<'JSON'
{"podSelector": {"matchLabels": {"app": "build-tunnel"}}, "policyTypes": ["Egress"], "egress": [
  {"to": [{"ipBlock": {"cidr": "192.0.2.1/32"}}], "ports": [{"protocol": "TCP", "port": 22}]},
  {"to": [{"ipBlock": {"cidr": "10.42.0.1/32"}}],
   "ports": [{"protocol": "TCP", "port": 32768, "endPort": 60999}]}]}
JSON
            ;;
        egress-proxy-ingress) cat <<'JSON'
{"podSelector": {"matchLabels": {"app": "egress-proxy"}}, "policyTypes": ["Ingress"], "ingress": [
  {"from": [{"podSelector": {"matchLabels": {"app": "soropg"}}}],
   "ports": [{"protocol": "TCP", "port": 8443}, {"protocol": "TCP", "port": 9443}]}]}
JSON
            ;;
        egress-proxy-egress) cat <<'JSON'
{"podSelector": {"matchLabels": {"app": "egress-proxy"}}, "policyTypes": ["Egress"], "egress": [
  {"to": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "kube-system"}},
           "podSelector": {"matchLabels": {"k8s-app": "kube-dns"}}}],
   "ports": [{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}]},
  {"to": [{"ipBlock": {"cidr": "0.0.0.0/0", "except": ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16",
           "100.64.0.0/10", "169.254.0.0/16", "127.0.0.0/8", "88.201.225.137/32", "95.182.119.3/32", "192.0.2.2/32"]}}],
   "ports": [{"protocol": "TCP", "port": 443}]},
  {"to": [{"ipBlock": {"cidr": "10.42.0.1/32"}}],
   "ports": [{"protocol": "TCP", "port": 32768, "endPort": 60999}]}]}
JSON
            ;;
        *) return 1 ;;
    esac
}

# spec_is NAME SPEC: SPEC (JSON) is exactly NAME's expected spec.
spec_is() {
    [ "$(printf '%s' "$2" | jq -cS . 2>/dev/null)" = "$(expected_spec "$1" | jq -cS .)" ]
}

# {name: spec} for every policy in 20-network-policies.yaml, read offline.
file_specs() {
    (cd "$policy_dir" && kubectl patch --local -f 20-network-policies.yaml --type merge -p '{}' -o json) \
        | jq -s 'map(if .kind == "List" then .items[] else . end) | map({(.metadata.name): .spec}) | add'
}

# with_extra_placeholder "ADDRESS ...": the {name: spec} on standard input with the file's
# placeholder in the addresses' place. It stays as it is if they aren't all there, in that order.
with_extra_placeholder() {
    jq --arg extra "$1" --arg placeholder "$extra_placeholder" '
        ($extra | split(" ") | map(. + "/32")) as $extra
        | ."egress-proxy-egress".egress[1].to[0].ipBlock.except |=
            (indices($extra)[0] as $at | if $at == null then . else .[:$at] + [$placeholder] + .[$at + ($extra | length):] end)'
}

# Checks the live policies in namespace $1, reporting with the caller's pass and fail.
check_live_policies() {
    local ns=$1 live specs names name address
    if ! live=$(kubectl -n "$ns" get networkpolicy -o json | jq -e 'reduce .items[] as $p ({}; . + {($p.metadata.name): $p.spec})'); then
        fail "couldn't read the namespace's network policies"
        return
    fi
    if ! specs=$(file_specs); then
        fail "couldn't read 20-network-policies.yaml"
        return
    fi
    # The file has a placeholder for the build machine's address; what is live must have the address.
    if ! address=$(build_machine_address "$ns"); then
        fail "couldn't read the build machine's address from its Secret"
    elif [ "$(jq -r '."build-tunnel-egress".egress[0].to[0].ipBlock.cidr' <<<"$live")" = "$address/32" ]; then
        pass "build-tunnel-egress has the build machine's address, and only that one"
        live=$(jq --arg placeholder "$address_placeholder" '."build-tunnel-egress".egress[0].to[0].ipBlock.cidr = $placeholder' <<<"$live")
    else
        fail "build-tunnel-egress doesn't have the build machine's address"
    fi
    # The same for the extra addresses to refuse, if any are set: all of them, where the file has its
    # placeholder.
    if ! address=$(extra_denied_addresses "$ns"); then
        fail "couldn't read the Secret stellar-ide-extra-deny"
    elif [ -n "$address" ]; then
        live=$(with_extra_placeholder "$address" <<<"$live")
    fi
    names=$(jq -r 'keys | join(" ")' <<<"$live")
    if [ "$names" = "$policy_names" ]; then
        pass "the namespace has exactly the IDE's network policies"
    else
        fail "the namespace's network policies are \"$names\", not \"$policy_names\""
    fi
    for name in $policy_names; do
        if [ "$(jq -cS --arg n "$name" '.[$n]' <<<"$live")" = "$(jq -cS --arg n "$name" '.[$n]' <<<"$specs")" ]; then
            pass "$name is as in 20-network-policies.yaml"
        else
            fail "$name differs from 20-network-policies.yaml"
        fi
    done
    for name in $strict_names; do
        if spec_is "$name" "$(jq -c --arg n "$name" '.[$n]' <<<"$live")"; then
            pass "$name allows exactly what it should"
        else
            fail "$name allows other traffic than it should"
        fi
    done
}

self_test() {
    local failed=0 specs spec name label change verdict address
    check() {
        if [ "$1" = "$2" ]; then echo "ok    $3"; else echo "FAIL  $3"; failed=1; fi
    }
    specs=$(file_specs) || { echo "FAIL  couldn't read 20-network-policies.yaml"; return 1; }
    check "$(jq -r 'keys | join(" ")' <<<"$specs")" "$policy_names" "the file has exactly the expected policies"
    for name in $strict_names; do
        spec_is "$name" "$(jq -c --arg n "$name" '.[$n]' <<<"$specs")" && verdict=same || verdict=different
        check "$verdict" same "the file's $name is the expected spec"
    done
    for address in 8.8.8.8 100.128.0.1 172.32.0.1; do
        is_public_address "$address" && verdict=taken || verdict=refused
        check "$verdict" taken "$address is an address for the build machine"
    done
    for address in "" 10.1.2.3 100.64.0.1 127.0.0.1 169.254.169.254 172.16.0.1 192.168.0.1 192.0.2.1 224.0.0.1 256.1.1.1 1.2.3 08.8.8.8 8.8.8.8/0 "8.8.8.8 9.9.9.9" host.example; do
        is_public_address "$address" && verdict=taken || verdict=refused
        check "$verdict" refused "\"$address\" isn't an address for the build machine"
    done
    # The extra addresses to refuse: one or several, in the policy and in EGRESS_DENY.
    for address in 8.8.8.8 "8.8.8.8,9.9.9.9" "8.8.8.8, 9.9.9.9" $'8.8.8.8\r\n9.9.9.9\n'; do
        address_list "$address" >/dev/null && verdict=taken || verdict=refused
        check "$verdict" taken "$(printf %q "$address") is a list of addresses to refuse"
    done
    for address in "" " " "," 10.1.2.3 "8.8.8.8 10.1.2.3" "8.8.8.8/32" "8.8.8.8;9.9.9.9" "8.8.8.8 *"; do
        address_list "$address" >/dev/null && verdict=taken || verdict=refused
        check "$verdict" refused "\"$address\" isn't a list of addresses to refuse"
    done
    check "$(printf '  - 192.0.2.2/32\n  value: 1.1.1.1/32,192.0.2.2/32,10.0.0.0/8\n' | with_extra_denied "8.8.8.8 9.9.9.9")" \
        "$(printf '  - 8.8.8.8/32\n  - 9.9.9.9/32\n  value: 1.1.1.1/32,8.8.8.8/32,9.9.9.9/32,10.0.0.0/8')" "several addresses go in the placeholder's place"
    check "$(printf '  - 192.0.2.2/32\n  value: 192.0.2.2/32\n' | with_extra_denied 8.8.8.8)" "$(printf '  - 8.8.8.8/32\n  value: 8.8.8.8/32')" "one address does too"
    check "$(printf '  - 192.0.2.2/32\n' | with_extra_denied "")" "  - 192.0.2.2/32" "without any the placeholder stays"
    spec=$(jq -c '."egress-proxy-egress".egress[1].to[0].ipBlock.except |= (.[:-1] + ["8.8.8.8/32", "9.9.9.9/32"])' <<<"$specs")
    [ "$(with_extra_placeholder "8.8.8.8 9.9.9.9" <<<"$spec" | jq -cS .)" = "$(jq -cS . <<<"$specs")" ] && verdict=same || verdict=different
    check "$verdict" same "a live policy with all the extra addresses is as in the file"
    [ "$(with_extra_placeholder "8.8.8.8 9.9.9.9 7.7.7.7" <<<"$spec" | jq -cS .)" = "$(jq -cS . <<<"$specs")" ] && verdict=same || verdict=different
    check "$verdict" different "a live policy that lacks one of them is caught"
    # Each change widens (or loosens) the policy, and each must be caught.
    spec=$(jq -c '."soropg-egress"' <<<"$specs")
    while IFS='|' read -r label change; do
        spec_is soropg-egress "$(jq -c "$change" <<<"$spec")" && verdict=passed || verdict=caught
        check "$verdict" caught "soropg-egress with $label is caught"
    done <<'CASES'
any namespace as a peer|.egress[1].to += [{"namespaceSelector": {}}]
any pod as a peer|.egress[1].to += [{"podSelector": {}}]
a rule with ports only|.egress += [{"ports": [{"protocol": "TCP", "port": 32768}]}]
an empty rule (allow all)|.egress += [{}]
an address rule|.egress += [{"to": [{"ipBlock": {"cidr": "0.0.0.0/0"}}]}]
another port to the proxy|.egress[1].ports += [{"protocol": "TCP", "port": 22}]
no ports on the DNS rule|del(.egress[0].ports)
no policy types|del(.policyTypes)
CASES
    spec=$(jq -c '."egress-proxy-ingress"' <<<"$specs")
    while IFS='|' read -r label change; do
        spec_is egress-proxy-ingress "$(jq -c "$change" <<<"$spec")" && verdict=passed || verdict=caught
        check "$verdict" caught "egress-proxy-ingress with $label is caught"
    done <<'CASES'
any namespace as a peer|.ingress[0].from += [{"namespaceSelector": {}}]
an address peer|.ingress[0].from += [{"ipBlock": {"cidr": "0.0.0.0/0"}}]
an empty rule (allow all)|.ingress += [{}]
no ports|del(.ingress[0].ports)
CASES
    spec=$(jq -c '."egress-proxy-egress"' <<<"$specs")
    while IFS='|' read -r label change; do
        spec_is egress-proxy-egress "$(jq -c "$change" <<<"$spec")" && verdict=passed || verdict=caught
        check "$verdict" caught "egress-proxy-egress with $label is caught"
    done <<'CASES'
the node's port range opened to the top|.egress[2].ports[0].endPort = 65535
the node's port range down to the NodePorts|.egress[2].ports[0].port = 30000
the node's port range without its end|del(.egress[2].ports[0].endPort)
the whole pod network instead of the node|.egress[2].to[0].ipBlock.cidr = "10.42.0.0/16"
a private range no longer excepted|.egress[1].to[0].ipBlock.except -= ["192.168.0.0/16"]
our own address no longer excepted|.egress[1].to[0].ipBlock.except -= ["88.201.225.137/32"]
another public port|.egress[1].ports += [{"protocol": "TCP", "port": 80}]
an empty rule (allow all)|.egress += [{}]
CASES
    spec=$(jq -c '."build-tunnel-ingress"' <<<"$specs")
    while IFS='|' read -r label change; do
        spec_is build-tunnel-ingress "$(jq -c "$change" <<<"$spec")" && verdict=passed || verdict=caught
        check "$verdict" caught "build-tunnel-ingress with $label is caught"
    done <<'CASES'
any pod as a peer|.ingress[0].from += [{"podSelector": {}}]
an empty rule (allow all)|.ingress += [{}]
CASES
    spec=$(jq -c '."build-tunnel-egress"' <<<"$specs")
    while IFS='|' read -r label change; do
        spec_is build-tunnel-egress "$(jq -c "$change" <<<"$spec")" && verdict=passed || verdict=caught
        check "$verdict" caught "build-tunnel-egress with $label is caught"
    done <<'CASES'
any address|.egress[0].to[0].ipBlock.cidr = "0.0.0.0/0"
another port|.egress[0].ports += [{"protocol": "TCP", "port": 443}]
CASES
    return $failed
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    case "${1-}" in
        --self-test) self_test ;;
        *) echo "usage: $0 --self-test (or source it)" >&2; exit 2 ;;
    esac
fi
