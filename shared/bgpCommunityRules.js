const communityParser = require('./bgpCommunityParser');
const extended = require('./bgpExtendedCommunities');
const { MAX_UINT16 } = communityParser.communityWire;

// Keep the configured spelling in the editor, but use ASN:value for storage and encoding.
function normalizeStandardEntry(text) {
    if (/^hex:[\da-f]{8}$/i.test(text))
        return communityParser.parseStandardCommunity(parseInt(text.slice(4), 16)).formatted;
    if (/^\d+:\d+$/.test(text)) {
        const [asn, value] = text.split(':').map(Number);
        if (asn > MAX_UINT16) throw new Error('Community ASN范围为 0 ~ 65535');
        if (value > MAX_UINT16) throw new Error('Community数值范围为 0 ~ 65535');
        return `${asn}:${value}`;
    }
    if (/^[a-z][a-z0-9_-]*$/i.test(text)) {
        try {
            return communityParser.parseStandardCommunity(text).formatted;
        } catch (_error) {
            throw new Error(`未知的公认团体名称 ${text}`);
        }
    }
    throw new Error('Community格式应为 ASN:数值、公认团体名称或 hex:8位十六进制');
}

function normalizeStandardCommunities(value) {
    const text = Array.isArray(value) ? value.join(' ') : String(value ?? '');
    return text.trim().split(/\s+/).filter(Boolean).map(normalizeStandardEntry);
}

function communityInput(rule, key, defaults) {
    if (rule.type === 'extendedCommunities') return extended.extendedCommunityInput(rule, key, defaults);
    const field = `${key}Entry`;
    if (rule[field] !== undefined) return rule[field];
    // Older workspaces stored the ASN separately from the numeric bounds.
    const value = rule[key];
    if (value === undefined || value === null || value === '') return '';
    return `${rule.base ?? defaults.base}:${value}`;
}

function getCommunityGenerator(rule, defaults) {
    if (rule.type === 'extendedCommunities') return extended.getExtendedCommunityGenerator(rule, defaults);
    const read = key => {
        const entry = String(communityInput(rule, key, defaults) ?? '').trim();
        if (!entry) throw new Error('请填写完整的标准团体条目');
        const [prefix, number] = normalizeStandardEntry(entry).split(':');
        return { prefix, number: Number(number) };
    };
    const first = read(rule.mode === 'increment' ? 'start' : 'min');
    const generator = { prefix: first.prefix, max: MAX_UINT16, start: first.number };
    if (rule.mode === 'random') {
        const last = read('max');
        if (first.prefix !== last.prefix) throw new Error('标准团体随机范围两端的 ASN 必须一致');
        generator.end = last.number;
    }
    return generator;
}

module.exports = {
    communityInput,
    getCommunityGenerator,
    normalizeStandardCommunities,
    formatGeneratedCommunity: extended.formatGeneratedCommunity
};
