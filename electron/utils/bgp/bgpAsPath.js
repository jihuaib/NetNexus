const { BGP_AS_PATH_TYPE: TYPE } = require('../../const/bgpConst');
const { getBgpAsPathTypeName } = require('./bgpUtils');

function normalizeAsPathSegmentType(value = TYPE.AS_SEQUENCE) {
    const type = typeof value === 'string' ? Number(value) : value;
    if (!Number.isInteger(type) || type < TYPE.AS_SET || type > TYPE.AS_CONFED_SET)
        throw new Error('AS Path 段类型必须为 1–4');
    return type;
}

function parseAsPathSegments(buffer, asnSize) {
    const segments = [];
    const errors = [];
    let position = 0;
    while (position < buffer.length) {
        if (position + 2 > buffer.length) {
            errors.push('AS_PATH segment header is truncated');
            break;
        }
        const type = buffer[position];
        const count = buffer[position + 1];
        position += 2;
        if (type < 1 || type > 4 || count === 0) {
            errors.push('AS_PATH segment type or count is invalid');
            break;
        }
        if (position + count * asnSize > buffer.length) {
            errors.push('AS_PATH segment value is truncated');
            break;
        }
        const asNumbers = [];
        for (let i = 0; i < count; i++) {
            asNumbers.push(buffer.readUIntBE(position, asnSize));
            position += asnSize;
        }
        segments.push({ type, typeName: getBgpAsPathTypeName(type), asNumbers });
    }
    return { segments, errors, asnSize };
}

function parseAsPath(buffer, asnSize) {
    const parsed = parseAsPathSegments(buffer, asnSize || 4);
    if (asnSize || !parsed.errors.length) return parsed;

    // A capture may lack the negotiated ASN width. Accept a legacy path only
    // when every segment fits the two-octet encoding.
    const legacy = parseAsPathSegments(buffer, 2);
    return legacy.errors.length ? parsed : legacy;
}

function formatAsPath(segments) {
    return segments
        .map(({ type, asNumbers }) => {
            const text = asNumbers.join(' ');
            if (type === TYPE.AS_SET) return `{${text}}`;
            if (type === TYPE.AS_CONFED_SEQUENCE) return `(${text})`;
            if (type === TYPE.AS_CONFED_SET) return `[${text}]`;
            return text;
        })
        .join(' ');
}

function isConfederation(segment) {
    return segment.type === TYPE.AS_CONFED_SEQUENCE || segment.type === TYPE.AS_CONFED_SET;
}

function pathLength(segments) {
    return segments.reduce(
        (length, segment) =>
            length + (isConfederation(segment) ? 0 : segment.type === TYPE.AS_SET ? 1 : segment.asNumbers.length),
        0
    );
}

// RFC 6793 sections 4.2.3 and 6: AS_SET counts as one, confederation
// segments do not count, and AS4_PATH replaces the matching trailing length.
function reconstructLegacyAsPath(asPath, rawAs4Path) {
    const as4Path = rawAs4Path.filter(segment => !isConfederation(segment));
    let remaining = pathLength(asPath) - pathLength(as4Path);
    if (remaining < 0 || as4Path.length === 0) return asPath;

    const prefix = [];
    for (const segment of asPath) {
        if (isConfederation(segment)) {
            prefix.push(segment);
            continue;
        }
        if (remaining === 0) break;
        if (segment.type === TYPE.AS_SET) {
            prefix.push(segment);
            remaining -= 1;
        } else {
            const count = Math.min(remaining, segment.asNumbers.length);
            prefix.push(
                count === segment.asNumbers.length
                    ? segment
                    : { ...segment, asNumbers: segment.asNumbers.slice(0, count) }
            );
            remaining -= count;
            if (count < segment.asNumbers.length) break;
        }
    }
    return prefix.concat(as4Path);
}

module.exports = { parseAsPath, formatAsPath, reconstructLegacyAsPath, normalizeAsPathSegmentType, isConfederation };
