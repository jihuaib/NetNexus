const BGP_AS_PATH_TYPE = {
    AS_SET: 1,
    AS_SEQUENCE: 2,
    AS_CONFED_SEQUENCE: 3,
    AS_CONFED_SET: 4
};

function formatAsPath(segments) {
    return segments
        .map(({ type, asNumbers }) => {
            const text = asNumbers.join(' ');
            if (type === BGP_AS_PATH_TYPE.AS_SET) return `{${text}}`;
            if (type === BGP_AS_PATH_TYPE.AS_CONFED_SEQUENCE) return `(${text})`;
            if (type === BGP_AS_PATH_TYPE.AS_CONFED_SET) return `[${text}]`;
            return text;
        })
        .join(' ');
}

// Each child uses the single-segment generator. Only the parent can contain a list of segments.
function mapAsPathSegments(segments, callback) {
    if (!Array.isArray(segments) || !segments.length) throw new Error('AS Path 至少需要一个路径段');
    return segments.map((segment, index) => {
        try {
            if (!segment || typeof segment !== 'object' || Array.isArray(segment) || segment.segments !== undefined)
                throw new Error('路径段必须为单段规则');
            if (segment.type !== undefined && segment.type !== 'asPath') throw new Error('属性类型必须为 asPath');
            return callback({ ...segment, type: 'asPath', mode: segment.mode || 'fixed' }, index);
        } catch (error) {
            throw new Error(`AS Path 第 ${index + 1} 段：${error.message}`);
        }
    });
}

module.exports = { BGP_AS_PATH_TYPE, formatAsPath, mapAsPathSegments };
