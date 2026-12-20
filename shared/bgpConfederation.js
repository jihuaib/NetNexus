const MAX_MEMBER_ASN = 0xfffffffe;

function invalid(field, message) {
    const error = new Error(message);
    error.field = field;
    throw error;
}

function normalizeConfederationAsn(value, field, label) {
    const decimal = typeof value === 'number' || (typeof value === 'string' && /^\d+$/.test(value.trim()));
    const asn = decimal ? Number(value) : NaN;
    if (!Number.isInteger(asn) || asn < 1 || asn > MAX_MEMBER_ASN) {
        invalid(field, `${label} 必须是 1–4294967294 之间的整数`);
    }
    return asn;
}

function normalizeConfederation(localAs, confederation) {
    if (!confederation?.enabled) return { enabled: false, identifier: 0, peers: [] };
    const member = normalizeConfederationAsn(localAs, 'localAs', 'Local AS');
    const identifier = normalizeConfederationAsn(confederation.identifier, 'identifier', '联盟 ID');
    if (identifier === member) invalid('identifier', '联盟 ID 不能与 Local AS 相同');

    const { peers = [] } = confederation;
    if (!Array.isArray(peers)) invalid('peers', '联盟成员 AS 必须为列表');
    const members = new Set();
    for (const value of peers) {
        const asn = normalizeConfederationAsn(value, 'peers', '联盟成员 AS');
        if (asn === member) invalid('peers', '联盟成员 AS 列表无需填写本地成员 Local AS');
        if (asn === identifier) invalid('peers', '联盟成员 AS 不能与联盟 ID 相同');
        if (members.has(asn)) invalid('peers', `联盟成员 AS ${asn} 重复`);
        members.add(asn);
    }
    return { enabled: true, identifier, peers: [...members] };
}

module.exports = { normalizeConfederation, normalizeConfederationAsn };
