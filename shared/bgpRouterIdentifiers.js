const IPV4_OCTETS = 4;
const MAX_OCTET = 0xff;
const MAX_ASN = 0xffffffff;
const MAX_ATTRIBUTE_BYTES = 0xffff;
const MAX_CLUSTER_IDS = Math.floor(MAX_ATTRIBUTE_BYTES / IPV4_OCTETS);

function normalizeRouterId(value) {
    const octets = typeof value === 'string' ? value.trim().split('.') : [];
    if (octets.length !== IPV4_OCTETS || octets.some(octet => !/^\d{1,3}$/.test(octet) || Number(octet) > MAX_OCTET))
        throw new Error('路由器标识必须为点分十进制 IPv4 地址');
    return octets.map(Number).join('.');
}

function normalizeClusterList(value) {
    const ids = Array.isArray(value)
        ? value
        : String(value ?? '')
              .trim()
              .split(/\s+/)
              .filter(Boolean);
    if (ids.length === 0 || ids.length > MAX_CLUSTER_IDS) throw new Error('Cluster List 需要 1–16383 个 Cluster ID');
    return Array.from(ids, normalizeRouterId);
}

function normalizeAggregator({ as, ip }) {
    const asn = Number(as);
    const decimal = typeof as === 'number' || (typeof as === 'string' && /^\d+$/.test(as.trim()));
    if (!decimal || !Number.isInteger(asn) || asn < 1 || asn > MAX_ASN)
        throw new Error('Aggregator ASN 范围为 1–4294967295');
    return { as: asn, ip: normalizeRouterId(ip) };
}

module.exports = { normalizeRouterId, normalizeClusterList, normalizeAggregator };
