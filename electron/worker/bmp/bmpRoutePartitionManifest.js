const { MAX_AFI, MAX_SAFI } = require('../../utils/bgp/bgpWire');
const { BGP_AFI_TYPE: AFI, BGP_SAFI_TYPE: SAFI } = require('../../../shared/bgpAddressFamilies.json');

const PARTITION_SCOPE_STRIDE = 100;

const BMP_ROUTE_SCOPE_KINDS = Object.freeze({
    PEER: 'peer',
    LOC_RIB: 'loc-rib'
});

// Family IDs are stable storage identifiers, independent of the wire AFI/SAFI.
function routeFamily(familyId, familyKey, token, afi, safi) {
    return Object.freeze({ familyId, familyKey, token, afi, safi });
}

const BMP_ROUTE_FAMILIES = Object.freeze([
    routeFamily(1, 'ipv4-unicast', 'ipv4_unicast', AFI.AFI_IPV4, SAFI.SAFI_UNICAST),
    routeFamily(2, 'ipv6-unicast', 'ipv6_unicast', AFI.AFI_IPV6, SAFI.SAFI_UNICAST),
    routeFamily(3, 'ipv4-multicast', 'ipv4_multicast', AFI.AFI_IPV4, SAFI.SAFI_MULTICAST),
    routeFamily(4, 'ipv6-multicast', 'ipv6_multicast', AFI.AFI_IPV6, SAFI.SAFI_MULTICAST),
    routeFamily(5, 'ipv4-labeled-unicast', 'ipv4_labeled_unicast', AFI.AFI_IPV4, SAFI.SAFI_LABEL_UNICAST),
    routeFamily(6, 'ipv6-labeled-unicast', 'ipv6_labeled_unicast', AFI.AFI_IPV6, SAFI.SAFI_LABEL_UNICAST),
    routeFamily(7, 'ipv4-mvpn', 'ipv4_mvpn', AFI.AFI_IPV4, SAFI.SAFI_MVPN),
    routeFamily(8, 'ipv6-mvpn', 'ipv6_mvpn', AFI.AFI_IPV6, SAFI.SAFI_MVPN),
    routeFamily(9, 'l2vpn-evpn', 'l2vpn_evpn', AFI.AFI_L2VPN, SAFI.SAFI_EVPN),
    routeFamily(10, 'vpnv4', 'vpnv4', AFI.AFI_IPV4, SAFI.SAFI_VPN),
    routeFamily(11, 'vpnv6', 'vpnv6', AFI.AFI_IPV6, SAFI.SAFI_VPN),
    routeFamily(12, 'ipv4-flowspec', 'ipv4_flowspec', AFI.AFI_IPV4, SAFI.SAFI_FLOW_SPEC),
    routeFamily(13, 'ipv6-flowspec', 'ipv6_flowspec', AFI.AFI_IPV6, SAFI.SAFI_FLOW_SPEC),
    routeFamily(14, 'ipv4-qp', 'ipv4_qp', AFI.AFI_IPV4, SAFI.SAFI_QP),
    routeFamily(15, 'ipv6-qp', 'ipv6_qp', AFI.AFI_IPV6, SAFI.SAFI_QP),
    routeFamily(16, 'bgp-ls', 'bgp_ls', AFI.AFI_BGP_LS, SAFI.SAFI_BGP_LS),
    routeFamily(17, 'bgp-ls-vpn', 'bgp_ls_vpn', AFI.AFI_BGP_LS, SAFI.SAFI_BGP_LS_VPN),
    Object.freeze({ familyId: 18, familyKey: 'other', token: 'other', afi: null, safi: null, fallback: true })
]);

const familyByPair = new Map(
    BMP_ROUTE_FAMILIES.filter(family => family.fallback !== true).map(family => [
        `${family.afi}|${family.safi}`,
        family
    ])
);
if (
    new Set(BMP_ROUTE_FAMILIES.map(family => family.familyId)).size !== BMP_ROUTE_FAMILIES.length ||
    familyByPair.size !== BMP_ROUTE_FAMILIES.filter(family => family.fallback !== true).length ||
    BMP_ROUTE_FAMILIES.filter(family => family.fallback === true).length !== 1
) {
    throw new Error(
        'BMP route family manifest contains duplicate IDs, duplicate AFI/SAFI pairs, or invalid fallback entries'
    );
}

const scopeKinds = [BMP_ROUTE_SCOPE_KINDS.PEER, BMP_ROUTE_SCOPE_KINDS.LOC_RIB];
const partitions = [];
scopeKinds.forEach((scopeKind, scopeIndex) => {
    BMP_ROUTE_FAMILIES.forEach(family => {
        const ownerToken = scopeKind === BMP_ROUTE_SCOPE_KINDS.PEER ? 'peer' : 'loc_rib';
        const tableName = `bmp_current_routes_${ownerToken}_${family.token}`;
        if (!/^[a-z][a-z0-9_]*$/.test(tableName)) {
            throw new Error(`Unsafe BMP route partition table name: ${tableName}`);
        }
        partitions.push(
            Object.freeze({
                partitionId: (scopeIndex + 1) * PARTITION_SCOPE_STRIDE + family.familyId,
                key: `${scopeKind}:${family.familyKey}`,
                scopeKind,
                familyKey: family.familyKey,
                afi: family.afi,
                safi: family.safi,
                fallback: family.fallback === true,
                tableName,
                quotedTableName: `"${tableName}"`
            })
        );
    });
});

const BMP_ROUTE_PARTITIONS = Object.freeze(partitions);
if (new Set(BMP_ROUTE_PARTITIONS.map(partition => partition.partitionId)).size !== BMP_ROUTE_PARTITIONS.length) {
    throw new Error('BMP route partition manifest contains duplicate partition IDs');
}
const partitionByKey = new Map(BMP_ROUTE_PARTITIONS.map(partition => [partition.key, partition]));
const partitionById = new Map(BMP_ROUTE_PARTITIONS.map(partition => [partition.partitionId, partition]));

function normalizeBmpRouteScopeKind(value) {
    if (value !== BMP_ROUTE_SCOPE_KINDS.PEER && value !== BMP_ROUTE_SCOPE_KINDS.LOC_RIB) {
        throw new Error(`Unsupported BMP route scope kind: ${value}`);
    }
    return value;
}

function normalizeBmpAfiSafi(afi, safi) {
    const normalizedAfi = Number(afi);
    const normalizedSafi = Number(safi);
    if (!Number.isInteger(normalizedAfi) || normalizedAfi < 0 || normalizedAfi > MAX_AFI) {
        throw new Error(`BMP route AFI must be an integer between 0 and ${MAX_AFI}: ${afi}`);
    }
    if (!Number.isInteger(normalizedSafi) || normalizedSafi < 0 || normalizedSafi > MAX_SAFI) {
        throw new Error(`BMP route SAFI must be an integer between 0 and ${MAX_SAFI}: ${safi}`);
    }
    return { afi: normalizedAfi, safi: normalizedSafi };
}

function resolveBmpRoutePartition({ scopeKind, afi, safi }) {
    const normalizedScopeKind = normalizeBmpRouteScopeKind(scopeKind);
    const normalized = normalizeBmpAfiSafi(afi, safi);
    const family = familyByPair.get(`${normalized.afi}|${normalized.safi}`) || BMP_ROUTE_FAMILIES.at(-1);
    const partition = partitionByKey.get(`${normalizedScopeKind}:${family.familyKey}`);
    if (!partition) {
        throw new Error(
            `BMP route partition is not registered for ${normalizedScopeKind} AFI ${normalized.afi} SAFI ${normalized.safi}`
        );
    }
    return partition;
}

function getBmpRoutePartitionById(partitionId) {
    const normalized = Number(partitionId);
    const partition = partitionById.get(normalized);
    if (!partition) {
        throw new Error(`Unknown BMP route partition ID: ${partitionId}`);
    }
    return partition;
}

function selectBmpRoutePartitions(query = {}) {
    const hasScopeKind = query.scopeKind !== undefined && query.scopeKind !== null && query.scopeKind !== '';
    const hasAfi = query.afi !== undefined && query.afi !== null && query.afi !== '';
    const hasSafi = query.safi !== undefined && query.safi !== null && query.safi !== '';
    const normalizedScopeKind = hasScopeKind ? normalizeBmpRouteScopeKind(query.scopeKind) : null;
    const normalizedAfi = hasAfi ? Number(query.afi) : null;
    const normalizedSafi = hasSafi ? Number(query.safi) : null;
    if (hasAfi && (!Number.isInteger(normalizedAfi) || normalizedAfi < 0 || normalizedAfi > MAX_AFI)) {
        throw new Error(`BMP route AFI must be an integer between 0 and ${MAX_AFI}: ${query.afi}`);
    }
    if (hasSafi && (!Number.isInteger(normalizedSafi) || normalizedSafi < 0 || normalizedSafi > MAX_SAFI)) {
        throw new Error(`BMP route SAFI must be an integer between 0 and ${MAX_SAFI}: ${query.safi}`);
    }
    const normalized = hasAfi && hasSafi ? { afi: normalizedAfi, safi: normalizedSafi } : null;

    if (normalized) {
        const kinds = normalizedScopeKind ? [normalizedScopeKind] : scopeKinds;
        return Object.freeze(
            kinds.map(scopeKind => resolveBmpRoutePartition({ scopeKind, afi: normalized.afi, safi: normalized.safi }))
        );
    }

    return Object.freeze(
        BMP_ROUTE_PARTITIONS.filter(partition => {
            if (normalizedScopeKind && partition.scopeKind !== normalizedScopeKind) {
                return false;
            }
            if (hasAfi && !partition.fallback && partition.afi !== normalizedAfi) {
                return false;
            }
            if (hasSafi && !partition.fallback && partition.safi !== normalizedSafi) {
                return false;
            }
            return true;
        })
    );
}

function assertBmpRouteMatchesScope(route, scope) {
    if (!route || !scope) {
        throw new Error('BMP route and scope are required for partition validation');
    }
    const scopePartition = resolveBmpRoutePartition({
        scopeKind: scope.kind,
        afi: scope.afi,
        safi: scope.safi
    });
    const routeFamily = normalizeBmpAfiSafi(route.afi, route.safi);
    if (routeFamily.afi !== Number(scope.afi) || routeFamily.safi !== Number(scope.safi)) {
        throw new Error(
            `BMP route AFI/SAFI ${routeFamily.afi}/${routeFamily.safi} does not match scope ${scope.afi}/${scope.safi}`
        );
    }
    return scopePartition;
}

module.exports = {
    BMP_ROUTE_SCOPE_KINDS,
    BMP_ROUTE_FAMILIES,
    BMP_ROUTE_PARTITIONS,
    normalizeBmpRouteScopeKind,
    normalizeBmpAfiSafi,
    resolveBmpRoutePartition,
    getBmpRoutePartitionById,
    selectBmpRoutePartitions,
    assertBmpRouteMatchesScope
};
