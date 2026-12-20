const identifiers = require('./bgpRouterIdentifiers.js');

const MAX_ASN = 0xffffffff;
const MAX_REASON = 0xffff;
const MAX_TIMESTAMP = 0xffffffffffffffffn;

function assertNoAddPath(config) {
    if (
        Number(config.pathId ?? 0) !== 0 ||
        config.addPathEnabled === true ||
        config.addPathEnabled === 'true' ||
        config.nlriRules?.some(rule => rule?.type === 'addPath')
    )
        throw new Error('不可达地址族不支持 ADD-PATH');
}

function isBlank(value) {
    return value === undefined || value === null || (typeof value === 'string' && !value.trim());
}

function decimal(value, minimum, maximum, label) {
    const text = String(value ?? '').trim();
    const integer =
        (typeof value === 'string' || Number.isSafeInteger(value)) && /^\d{1,20}$/.test(text) ? BigInt(text) : null;
    if (integer === null || integer < minimum || integer > maximum)
        throw new Error(`${label} 范围为 ${minimum}–${maximum}`);
    return integer;
}

function normalizeReporters(reporters, { allowLocal = false, local } = {}) {
    if (!Array.isArray(reporters) || !reporters.length) throw new Error('每个不可达前缀至少需要一个 Reporter');

    // Preserve wire order and repeated Reporter TLVs for simulator test cases.
    return Array.from(reporters, (input, index) => {
        const reporter = {};
        try {
            if (!input || typeof input !== 'object' || Array.isArray(input)) throw new Error('格式无效');
            // The editor can leave the first speaker implicit until generation.
            const placeholder = index === 0 && allowLocal;
            const routerId = index === 0 && isBlank(input.routerId) ? local?.routerId : input.routerId;
            const asn = index === 0 && isBlank(input.asn) ? local?.localAs : input.asn;
            if (!placeholder || !isBlank(routerId)) reporter.routerId = identifiers.normalizeRouterId(routerId);
            if (!placeholder || !isBlank(asn)) reporter.asn = Number(decimal(asn, 1, MAX_ASN, 'ASN'));
            if (!isBlank(input.reason)) reporter.reason = Number(decimal(input.reason, 0, MAX_REASON, 'Reason'));
            // Decimal strings preserve all 64 bits through IPC, JSON and SQLite.
            if (!isBlank(input.timestamp))
                reporter.timestamp = decimal(input.timestamp, 0, MAX_TIMESTAMP, 'Timestamp').toString();
        } catch (error) {
            throw new Error(`Reporter ${index + 1} ${error.message}`);
        }
        return reporter;
    });
}

module.exports = { assertNoAddPath, normalizeReporters };
