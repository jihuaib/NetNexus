#!/bin/bash
# This process already runs in the GoBGP network namespace. Move only the far
# end of the veth from NetNexus, leaving both trunks without IP addresses.
set -euo pipefail
netnexus_pid=$1
peer_count=$2
shift 2
nsenter --target "$netnexus_pid" --net ip link set dev go-trunk netns "$$"
ip link set lo up
ip link set go-trunk up
for ((i = 1; i <= peer_count; i++)); do
    tag=$((100 + i))
    ip link add link go-trunk name "go.$tag" type vlan id "$tag"
    ip address add "10.77.$i.2/30" dev "go.$tag"
    ip link set "go.$tag" up
done
exec "$@"
