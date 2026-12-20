const ipaddr = require('ipaddr.js');
const routeTypes = require('./bgpRouteTypes.json');
const rdCodec = require('./bgpRouteDistinguisher.js');
const srPolicy = require('./bgpSrPolicy.js');
const conditions = require('./bgpAttributeConditions.js');
const evpn = require('./bgpEvpnSrv6.js');
const registry = require('./bgpAttributes.json');
const unreachability = require('./bgpUnreachability.js');

const AF = {
    IPV4: 1,
    IPV6: 2,
    EVPN: 3,
    VPNV4: 4,
    VPNV6: 5,
    MVPN4: 6,
    MVPN6: 7,
    QP4: 8,
    QP6: 9,
    LABEL: 12,
    MULTICAST4: 16,
    MULTICAST6: 17,
    SR6: 18,
    SR4: 19,
    MDT4: 20,
    UNREACH4: 21,
    UNREACH6: 22
};
const { EVPN, MVPN } = routeTypes;
const { BEHAVIOR } = evpn;
const UINT32 = 0xffffffff;
const IPV4_BITS = 32;
const IPV6_BITS = 128;
const OCTET_BITS = 8;
const OCTET_MASK = 0xffn;
const MAC_BITS = 48;
const ESI_BITS = 80;
const ESI_TYPE_SHIFT = BigInt(ESI_BITS - OCTET_BITS);
const HEX_PER_OCTET = 2;
const BITS_PER_HEX_DIGIT = OCTET_BITS / HEX_PER_OCTET;
const MVPN_HEADER_BYTES = 2;
const MVPN_HEADER_DIGITS = MVPN_HEADER_BYTES * HEX_PER_OCTET;
const MAX_MVPN_VALUE_BYTES = 255;
const MAX_LEAF_V4_DIGITS = (MAX_MVPN_VALUE_BYTES - IPV4_BITS / OCTET_BITS) * HEX_PER_OCTET;
const MAX_LEAF_V6_DIGITS = (MAX_MVPN_VALUE_BYTES - IPV6_BITS / OCTET_BITS) * HEX_PER_OCTET;
const DEFAULT_QP_START_BIT = 112;
const QP_START_BITS = [64, 80, 92, 96, DEFAULT_QP_START_BIT];
const IPV4_UNICAST_START = 0x01000000n;
const IPV4_MULTICAST_START = 0xe0000000n;
const IPV4_MULTICAST_END = 0xf0000000n;

// SplitMix64 keeps route previews and generated rows reproducible for the same seed.
const SAMPLE_BITS = 64n;
const SAMPLE_MASK = (1n << SAMPLE_BITS) - 1n;
const SAMPLE_INCREMENT = 0x9e3779b97f4a7c15n;
const MIX_FIRST = 0xbf58476d1ce4e5b9n;
const MIX_SECOND = 0x94d049bb133111ebn;
const MIX_SHIFTS = [30n, 27n, 31n];
const SEED_MULTIPLIER = 131n;
const MODES = ['fixed', 'increment', 'random', 'list'];
const ruleKeys = {
    addPath: 'pathId',
    rd: 'rd',
    dqpn: 'dqpn',
    label: 'label',
    label2: 'label2',
    vni: 'vni',
    vni2: 'vni2'
};
const isNlriSequenceRule = type => Object.hasOwn(ruleKeys, type);
const ruleDefinitions = Object.fromEntries(
    registry.attributes.filter(item => isNlriSequenceRule(item.type)).map(item => [item.type, item])
);
const present = value => value !== null && value !== undefined && value !== '';
const family = config => Number(config.addressFamily);
const isSrPolicy = af => af === AF.SR4 || af === AF.SR6;
const isMvpn = af => af === AF.MVPN4 || af === AF.MVPN6;
const isUnreachability = af => af === AF.UNREACH4 || af === AF.UNREACH6;
const isQp = af => af === AF.QP4 || af === AF.QP6;
const rulesOf = config => (config.nlriRules || []).filter(Boolean);
const bitMax = bits => (1n << BigInt(bits)) - 1n;
function bitsFor(config) {
    const rule = config.nlriPatterns?.prefix;
    const first =
        rule?.mode === 'list'
            ? rule.values?.[0]
            : rule?.mode === 'random'
              ? rule.min
              : (config.prefix ?? config.ip ?? config.ipPrefix);
    return [AF.IPV6, AF.VPNV6, AF.QP6, AF.MULTICAST6, AF.UNREACH6].includes(family(config)) ||
        (family(config) === AF.EVPN && String(first).includes(':'))
        ? IPV6_BITS
        : IPV4_BITS;
}
const labels = {
    prefix: 'Prefix',
    mask: 'Mask',
    rd: 'RD',
    pathId: 'ADD-PATH（Path ID）',
    dqpn: 'DQPN',
    esi: 'ESI',
    ethernetTagId: 'Ethernet Tag ID',
    macAddress: 'MAC Address',
    ipAddress: 'IP Address',
    originatingRouterIp: 'Originating Router IP',
    gatewayIp: 'Gateway IP',
    sourceAs: 'Source AS',
    sourceIp: 'Source IP',
    groupIp: 'Group IP',
    leafRouteKey: 'Leaf Route Key',
    distinguisher: 'Distinguisher',
    color: 'Color',
    endpoint: 'Endpoint'
};

function invalid(field, message) {
    const error = new Error(message);
    error.field = field;
    throw error;
}

function decimal(value, key, label, signed = false) {
    const text = String(value ?? '').trim();
    if ((typeof value === 'number' && !Number.isSafeInteger(value)) || !(signed ? /^-?\d+$/ : /^\d+$/).test(text))
        invalid(key, `${label} 必须为${signed ? '' : '非负'}整数`);
    return BigInt(text);
}

function bounded(value, low, high, key, label) {
    const number = decimal(value, key, label);
    if (number < BigInt(low) || number > BigInt(high)) invalid(key, `${label} 范围为 ${low}–${high}`);
    return Number(number);
}

function field(key, kind, options = {}) {
    return { key, label: labels[key] || key, kind, identity: true, modes: MODES, ...options };
}

function getNlriFields(config) {
    const af = family(config);
    const type = Number(config.routeType);
    const fields = [];
    const add = (key, kind, options) => fields.push(field(key, kind, options));
    const prefixes = () => {
        add('prefix', 'ip', { bits: bitsFor(config), modes: af === AF.QP6 ? [...MODES, 'rangeIncrement'] : MODES });
        add('mask', 'number', { max: bitsFor(config) });
    };
    if (isSrPolicy(af)) {
        return ['distinguisher', 'color', 'endpoint'].map(key =>
            field(key, key === 'endpoint' ? 'ip' : 'number', { modes: ['fixed', 'increment'] })
        );
    }
    if (af === AF.MDT4) {
        add('rd', 'rd');
        add('originatingRouterIp', 'ip', { bits: IPV4_BITS, label: 'PE Address' });
        add('groupIp', 'ip', { bits: IPV4_BITS, label: 'MDT Group' });
    } else if (isMvpn(af)) {
        const bits = af === AF.MVPN6 ? IPV6_BITS : IPV4_BITS;
        if (type !== MVPN.LEAF_AD) add('rd', 'rd');
        if ([MVPN.INTER_AS_I_PMSI_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN].includes(type))
            add('sourceAs', 'number', { max: UINT32 });
        if ([MVPN.S_PMSI_AD, MVPN.SOURCE_ACTIVE_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN].includes(type)) {
            add('sourceIp', 'ip', { bits });
            add('groupIp', 'ip', { bits });
        }
        if (type === MVPN.LEAF_AD) add('leafRouteKey', 'leaf', { modes: ['fixed', 'list'] });
        if ([MVPN.INTRA_AS_I_PMSI_AD, MVPN.S_PMSI_AD, MVPN.LEAF_AD].includes(type))
            add('originatingRouterIp', 'ip', { bits: af === AF.MVPN4 ? IPV4_BITS : undefined });
    } else if (af === AF.EVPN) {
        if ([EVPN.AUTO_DISCOVERY, EVPN.MAC_IP, EVPN.ETHERNET_SEGMENT, EVPN.IP_PREFIX].includes(type))
            add('esi', 'hex', {
                bits: ESI_BITS,
                identity: [EVPN.AUTO_DISCOVERY, EVPN.ETHERNET_SEGMENT].includes(type)
            });
        if ([EVPN.AUTO_DISCOVERY, EVPN.MAC_IP, EVPN.INCLUSIVE_MULTICAST, EVPN.IP_PREFIX].includes(type))
            add('ethernetTagId', 'number', { max: UINT32 });
        if (type === EVPN.MAC_IP) {
            add('macAddress', 'hex', { bits: MAC_BITS });
            add('ipAddress', 'ip', { optional: true });
        }
        if ([EVPN.INCLUSIVE_MULTICAST, EVPN.ETHERNET_SEGMENT].includes(type)) add('originatingRouterIp', 'ip');
        if (type === EVPN.IP_PREFIX) {
            prefixes();
            add('gatewayIp', 'ip', { optional: true, identity: false, bits: bitsFor(config) });
        }
    } else if (
        isUnreachability(af) ||
        [AF.IPV4, AF.IPV6, AF.VPNV4, AF.VPNV6, AF.QP4, AF.QP6, AF.LABEL, AF.MULTICAST4, AF.MULTICAST6].includes(af)
    ) {
        prefixes();
    } else {
        invalid('addressFamily', '不支持该地址族的 NLRI 生成');
    }

    const configured = new Set(rulesOf(config).map(rule => rule.type));
    for (const def of Object.values(ruleDefinitions)) {
        if (
            !configured.has(def.type) ||
            !conditions.isAttributeApplicable(def, config) ||
            (af === AF.EVPN && type === EVPN.INCLUSIVE_MULTICAST && ['label', 'vni'].includes(def.type))
        )
            continue;
        if (!fields.some(item => item.key === ruleKeys[def.type])) fields.push(ruleField(def));
    }
    return fields;
}

function ruleField(rule) {
    const def = ruleDefinitions[rule.type];
    if (!def) throw new Error(`不支持的 NLRI 字段 ${rule.type}`);
    const key = ruleKeys[rule.type];
    return field(key, key === 'rd' ? 'rd' : 'number', {
        ruleType: rule.type,
        max: def.validation?.max ?? UINT32,
        label: labels[key] || def.label,
        identity: ['rd', 'pathId', 'dqpn'].includes(key)
    });
}

function isLegacyPathRule(rule) {
    return (
        rule.type === 'addPath' &&
        rule.count !== undefined &&
        (!rule.mode || rule.mode === 'fixed') &&
        !present(rule.value) &&
        !present(rule.start)
    );
}

function legacyPathCount(config) {
    const rule = rulesOf(config).find(isLegacyPathRule);
    return rule ? bounded(rule.count, 1, UINT32 + 1, 'pathId', 'ADD-PATH 数量') : 1;
}

function defaultPattern(config, key) {
    const af = family(config);
    const type = Number(config.routeType);
    let step = 0;
    if (key === 'prefix') step = config.ipStep ?? 1;
    if (af === AF.EVPN) {
        if (key === 'macAddress') step = config.macStep ?? 1;
        if (key === 'ethernetTagId' && type === EVPN.AUTO_DISCOVERY && Number(config.ethernetTagId) !== UINT32)
            step = config.ethernetTagStep ?? 1;
        if (key === 'originatingRouterIp' || (key === 'ipAddress' && present(config.ipAddress)))
            step = config.ipStep ?? 1;
    }
    if (af === AF.MDT4 && key === 'originatingRouterIp') step = 1;
    if (
        isMvpn(af) &&
        key ===
            (type === MVPN.INTER_AS_I_PMSI_AD
                ? 'sourceAs'
                : [MVPN.INTRA_AS_I_PMSI_AD, MVPN.LEAF_AD].includes(type)
                  ? 'originatingRouterIp'
                  : 'groupIp')
    )
        step = 1;
    const mode =
        key === 'prefix' && config.ipGenerationMode === 'rangeIncrement'
            ? 'rangeIncrement'
            : key === 'prefix' && isQp(af) && (config.ipGenerationMode === 'fixed' || config.routeGrowthMode === 'dqpn')
              ? 'fixed'
              : Number(step) === 0
                ? 'fixed'
                : 'increment';
    return {
        mode,
        step: String(Number(step) === 0 ? 1 : step),
        repeat: key === 'prefix' ? legacyPathCount(config) : 1,
        cycle: 0
    };
}

function getNlriPattern(config, key) {
    if (isSrPolicy(family(config))) return srPolicy.getSrPolicyPattern(config, key);
    const rule = rulesOf(config).find(item => ruleKeys[item.type] === key);
    if (rule) return normalizedRule(rule, config);
    return { ...defaultPattern(config, key), ...config.nlriPatterns?.[key] };
}

function normalizedRule(rule, config) {
    const legacy = isLegacyPathRule(rule);
    const pattern = { repeat: 1, cycle: 0, ...ruleDefinitions[rule.type].default, ...rule };
    if (legacy)
        Object.assign(pattern, {
            mode: 'increment',
            start: 0,
            step: 1,
            cycle: bounded(rule.count, 1, UINT32 + 1, 'pathId', 'ADD-PATH 数量')
        });
    if (
        rule.type === 'dqpn' &&
        config.routeGrowthMode === 'ip' &&
        !config.nlriPatterns &&
        config.ipGenerationMode !== 'rangeIncrement'
    ) {
        pattern.repeat = Number.MAX_SAFE_INTEGER;
    }
    return pattern;
}

// A codec retains its numeric domain (IP width or RD administrator) so independent
// counters can be compared without treating unlike addresses as the same number.
function valueCodec(f, value, config) {
    const key = f.key;
    const fail = message => invalid(key, `${f.label} ${message}`);
    if (f.optional && !present(value)) return { domain: 'empty', number: 0n, max: 0n, format: () => '' };
    if (f.kind === 'rd') {
        const rd = rdCodec.parseRouteDistinguisher(value);
        const perEs =
            family(config) === AF.EVPN &&
            Number(config.routeType) === EVPN.AUTO_DISCOVERY &&
            Number(config.ethernetTagId) === UINT32 &&
            getNlriPattern(config, 'ethernetTagId').mode === 'fixed';
        if (
            family(config) === AF.EVPN &&
            (Number(config.routeType) === EVPN.ETHERNET_SEGMENT || perEs) &&
            rd.type !== rdCodec.RD_TYPE.IPV4
        )
            fail('必须使用 IPv4 管理员');
        if (perEs && rd.assigned === 0) fail('数值必须为非零值');
        return {
            domain: 'rd:' + rd.base,
            number: BigInt(rd.assigned),
            min: perEs ? 1n : 0n,
            max: BigInt(rd.maxAssigned),
            format: n => rd.base + ':' + n
        };
    }
    if (f.kind === 'number') {
        const number = bounded(value, 0, f.max ?? UINT32, key, f.label);
        return { domain: 'number', number: BigInt(number), max: BigInt(f.max ?? UINT32), format: Number };
    }
    if (f.kind === 'ip') {
        const input = String(value ?? '').trim();
        if (!ipaddr.isValid(input) || (!input.includes(':') && !/^\d{1,3}(\.\d{1,3}){3}$/.test(input)))
            fail('需要有效的 IP 地址');
        const address = ipaddr.parse(input);
        const bytes = address.toByteArray();
        const bits = bytes.length * OCTET_BITS;
        if (f.bits && f.bits !== bits) fail(`需要 IPv${f.bits === IPV4_BITS ? '4' : '6'} 地址`);
        return {
            domain: 'ip:' + bits,
            bits,
            number: bytes.reduce((n, b) => (n << BigInt(OCTET_BITS)) + BigInt(b), 0n),
            max: bitMax(bits),
            format: n =>
                ipaddr
                    .fromByteArray(
                        Array.from({ length: bits / OCTET_BITS }, (_, i) =>
                            Number((n >> BigInt(bits - OCTET_BITS * (i + 1))) & OCTET_MASK)
                        )
                    )
                    .toString()
        };
    }
    const hex = String(value ?? '')
        .trim()
        .replace(f.kind === 'leaf' ? /\s/g : /[:-]/g, '')
        .toLowerCase();
    if (!/^(?:[\da-f]{2})+$/.test(hex)) fail('需要十六进制字节');
    if (f.kind === 'leaf') {
        if (
            hex.length > MAX_LEAF_V4_DIGITS ||
            hex.length < MVPN_HEADER_DIGITS ||
            parseInt(hex.slice(HEX_PER_OCTET, MVPN_HEADER_DIGITS), 16) !==
                hex.length / HEX_PER_OCTET - MVPN_HEADER_BYTES
        )
            fail('Route Key 的长度与引用的 NLRI 不符');
    } else if (hex.length * BITS_PER_HEX_DIGIT !== f.bits) fail(`需要 ${f.bits / OCTET_BITS} 字节`);
    const format = n => {
        const text = n.toString(16).padStart(hex.length, '0');
        return f.kind === 'leaf' ? text : text.match(/../g).join(':');
    };
    return {
        domain: f.kind + ':' + hex.length,
        number: BigInt('0x' + hex),
        max: bitMax(hex.length * BITS_PER_HEX_DIGIT),
        format
    };
}

// A seed and row index give a repeatable sample for the preview, validation, and
// worker, independent of the order in which each consumer requests rows.
function sample(min, max, tick, seed) {
    const mask = SAMPLE_MASK;
    let x = (BigInt(tick) + seed) & mask;
    let value = 0n;
    const span = max - min + 1n;
    for (let word = 0n; 1n << word < span; word += SAMPLE_BITS) {
        x = (x + SAMPLE_INCREMENT) & mask;
        let z = x;
        z = ((z ^ (z >> MIX_SHIFTS[0])) * MIX_FIRST) & mask;
        z = ((z ^ (z >> MIX_SHIFTS[1])) * MIX_SECOND) & mask;
        value = (value << SAMPLE_BITS) | (z ^ (z >> MIX_SHIFTS[2]));
    }
    return min + (value % span);
}

function compileField(f, pattern, value, config, count) {
    const { key } = f;
    const mode = pattern.mode;
    if (!f.modes.includes(mode)) invalid(key, `${f.label} 取值方式无效`);
    const repeat =
        mode === 'fixed'
            ? 1
            : bounded(pattern.repeat ?? 1, 1, Number.MAX_SAFE_INTEGER, key, `${f.label} 每个值使用条数`);
    const cycle =
        mode === 'fixed' ? 0 : bounded(pattern.cycle ?? 0, 0, Number.MAX_SAFE_INTEGER, key, `${f.label} 循环取值数`);
    const group = i => {
        const n = Math.floor(i / repeat);
        return cycle ? n % cycle : n;
    };
    const codec = input => {
        try {
            return valueCodec(f, input, config);
        } catch (error) {
            if (!error.field) error.field = key;
            throw error;
        }
    };
    const info = { ...f, mode, repeat, cycle };
    if (mode === 'list') {
        if (!Array.isArray(pattern.values) || !pattern.values.length) invalid(key, `${f.label} 值列表不能为空`);
        const list = pattern.values.map(codec);
        const values = list.map(item => item.format(item.number));
        const unique = new Set(values).size === values.length;
        const regular = !cycle || cycle <= values.length || cycle % values.length === 0;
        const period = cycle && cycle < values.length ? cycle : values.length;
        const active = list.slice(0, Math.min(Math.floor((count - 1) / repeat) + 1, period));
        return {
            ...info,
            low: active.reduce((low, v) => (v.number < low ? v.number : low), active[0].number),
            high: active.reduce((high, v) => (v.number > high ? v.number : high), active[0].number),
            domains: new Set(active.map(v => v.domain)),
            cycle: regular ? period : cycle,
            distinctTicks: unique && regular,
            at: i => values[group(i) % values.length]
        };
    }
    const rdRule = key === 'rd' && f.ruleType;
    const qualified = input =>
        rdRule && present(input) && !String(input).includes(':')
            ? rdCodec.composeRouteDistinguisher(pattern.base, input)
            : input;
    if (mode === 'random') {
        const lo = codec(qualified(pattern.min));
        const hi = codec(qualified(pattern.max));
        if (lo.domain !== hi.domain || lo.number > hi.number)
            invalid(key, `${f.label} 随机最大值必须与最小值同类型且不小于最小值`);
        const seed = [...(String(config.nlriSeed ?? 0) + ':' + key)].reduce(
            (n, ch) => (n * SEED_MULTIPLIER + BigInt(ch.charCodeAt(0))) & SAMPLE_MASK,
            0n
        );
        return {
            ...info,
            low: lo.number,
            high: hi.number,
            domains: new Set([lo.domain]),
            at: i => lo.format(sample(lo.number, hi.number, group(i), seed))
        };
    }
    const base = codec(mode === 'fixed' ? value : qualified(value));
    let unit = 1n;
    if (key === 'prefix') {
        const p = getNlriPattern(config, 'mask');
        const firstMask =
            p.mode === 'random' ? p.min : p.mode === 'list' ? p.values?.[0] : (config.mask ?? config.prefixLength);
        const mask = bounded(firstMask, 0, base.bits, 'mask', 'Mask');
        unit = 1n << BigInt(base.bits - mask);
    }
    const initial =
        key === 'prefix' && getNlriPattern(config, 'mask').mode === 'fixed' ? (base.number / unit) * unit : base.number;
    const step = mode === 'fixed' ? 0n : decimal(pattern.step ?? 1, key, f.label + ' 步长', true) * unit;
    if (!f.ruleType && mode !== 'fixed' && step < 1n) invalid(key, `${f.label} 步长必须为正整数`);
    if (mode === 'rangeIncrement') {
        if (
            family(config) !== AF.QP6 ||
            Number(config.mask) !== IPV6_BITS ||
            getNlriPattern(config, 'mask').mode !== 'fixed'
        )
            invalid('mask', '区间递增仅支持 IPv6 QP /128 主机路由');
        const bit = Number(config.ipRangeStartBit ?? DEFAULT_QP_START_BIT);
        if (!QP_START_BITS.includes(bit)) invalid('ipRangeStartBit', '递增起始位请选择 64、80、92、96 或 112');
        if (step < 1n) invalid(key, 'QP指定范围递增IP步长必须为正整数');
        const suffix = bitMax(IPV6_BITS - bit);
        const capacity = (suffix - (initial & suffix)) / step + 1n;
        if (BigInt(Math.min(Math.floor((count - 1) / repeat), cycle ? cycle - 1 : count)) >= capacity)
            invalid('count', `递增范围超出低位地址 bit ${bit}–127，当前起点和步长最多生成 ${capacity} 个不同地址`);
    }
    const lastTick = Math.min(Math.floor((count - 1) / repeat), cycle ? cycle - 1 : count);
    const last = initial + step * BigInt(lastTick);
    if (last < (base.min ?? 0n) || last > base.max) invalid('count', `${f.label}递增超出范围`);
    Object.assign(info, {
        low: last < initial ? last : initial,
        high: last > initial ? last : initial,
        domains: new Set([base.domain])
    });
    if (step === 0n) {
        const fixed = base.format(initial);
        return { ...info, start: initial, step: 0n, repeat: 1, cycle: 0, domain: base.domain, at: () => fixed };
    }
    return {
        ...info,
        start: initial,
        step,
        domain: base.domain,
        distinctTicks: true,
        at: i => base.format(initial + BigInt(group(i)) * step)
    };
}

function compileNlriRule(rule, config = {}, count = Number(config.count ?? 1)) {
    const f = ruleField(rule);
    const pattern = normalizedRule(rule, config);
    return compileField(f, pattern, pattern.mode === 'fixed' ? pattern.value : pattern.start, config, count);
}

function identityRd(config, row) {
    if (isUnreachability(family(config))) return '0:0';
    if (isMvpn(family(config)) && Number(config.routeType) === MVPN.LEAF_AD) return '0:0';
    const rd = row.rd || '0:0';
    try {
        return rdCodec.normalizeRouteDistinguisher(rd);
    } catch {
        // The unicast database also accepts opaque routing-instance names.
        return String(rd);
    }
}

function getNlriRouteKey(config, row, { includePathId = true } = {}) {
    const keys = getNlriFields(config)
        .filter(f => f.identity && !['rd', 'pathId'].includes(f.key))
        .map(f => f.key);
    const identity = keys.map(key => [key, row[key] ?? (key === 'prefix' ? row.ip : null)]);
    return JSON.stringify([
        family(config),
        Number(config.routeType) || 0,
        identityRd(config, row),
        ...identity,
        ...(includePathId && !isUnreachability(family(config)) ? [row.pathId ?? 0] : [])
    ]);
}

function commonMultiple(a, b, limit) {
    let x = a,
        y = b;
    while (y) [x, y] = [y, x % y];
    return Math.min(limit, (a / x) * b);
}

function validateDistinct(axes, count, rowKey) {
    if (count <= 1) return;
    const active = axes.filter(f => f.distinctTicks && f.repeat < count && f.cycle !== 1);
    let stride = 1;
    let next;
    // If two rows agree, their distance must be a multiple of the already
    // resolved cycles. An unwrapped counter whose hold divides it proves uniqueness.
    while ((next = active.findIndex(f => stride % f.repeat === 0)) >= 0) {
        const [axis] = active.splice(next, 1);
        if (!axis.cycle || axis.cycle > Math.floor((count - 1) / axis.repeat)) return;
        stride = commonMultiple(stride, axis.repeat * axis.cycle, count);
        if (stride === count) return;
    }
    // Equal keys cannot cross two different values of a monotonic counter.
    // Discard completed blocks instead of retaining the entire route group.
    const block = axes.reduce(
        (smallest, axis) =>
            axis.step && axis.repeat < smallest && (!axis.cycle || axis.cycle > Math.floor((count - 1) / axis.repeat))
                ? axis.repeat
                : smallest,
        count
    );
    const seen = new Map();
    for (let i = 0; i < count; i++) {
        if (i % block === 0) seen.clear();
        const key = rowKey(i);
        if (seen.has(key))
            invalid('count', `第 ${i + 1} 条与第 ${seen.get(key) + 1} 条的 NLRI 重复，请调整 Count 或字段规则`);
        seen.set(key, i);
    }
}

// These constraints couple independent NLRI fields. Bounds discharge the usual
// constant case. Where a combination may be invalid, visit only the rows at
// which one of those fields changes, up to one joint period.
function visitFieldChanges(relevant, initialIndex, count, visit) {
    let period = 1;
    for (const axis of relevant) {
        if (axis.step === 0n) continue;
        if (!axis.cycle || axis.cycle > Math.floor(count / axis.repeat)) {
            period = count;
            break;
        }
        period = commonMultiple(period, axis.repeat * axis.cycle, count);
    }
    const limit = Math.min(count, initialIndex + period);
    for (let i = initialIndex; i < limit; ) {
        visit(i);
        let next = limit;
        for (const axis of relevant) {
            if (axis.step !== 0n) next = Math.min(next, (Math.floor(i / axis.repeat) + 1) * axis.repeat);
        }
        i = next;
    }
}

function validateMvpnLeafSize(axes, count) {
    const key = axes.find(axis => axis.key === 'leafRouteKey');
    const origin = axes.find(axis => axis.key === 'originatingRouterIp');
    // Leaf keys may occupy 251 bytes with an IPv4 PE address or 239 with an IPv6 PE address.
    if (
        !origin.domains.has('ip:128') ||
        [...key.domains].every(domain => Number(domain.slice('leaf:'.length)) <= MAX_LEAF_V6_DIGITS)
    )
        return;
    const changing = origin.domains.size === 1 ? [key] : [key, origin];
    visitFieldChanges(changing, 0, count, index => {
        if (key.at(index).length > MAX_LEAF_V6_DIGITS && origin.at(index).includes(':'))
            invalid('leafRouteKey', `第 ${index + 1} 条 NLRI 的 Route Key 与 IPv6 Orig Router 合计超过 255 字节`);
    });
}

function validateEvpnRows(config, axes, count) {
    const type = Number(config.routeType);
    const fields = Object.fromEntries(axes.map(axis => [axis.key, axis]));
    const { esi, gatewayIp, ethernetTagId, rd, ipAddress } = fields;
    const reject = (key, i, message) => invalid(key, `第 ${i + 1} 条 NLRI 的${message}`);
    const isZero = (axis, i) => valueCodec(axis, axis.at(i), config).number === 0n;
    if (type === EVPN.IP_PREFIX && esi.high > 0n && gatewayIp.high > 0n) {
        visitFieldChanges([esi, gatewayIp], 0, count, i => {
            if (!isZero(esi, i) && !isZero(gatewayIp, i)) reject('gatewayIp', i, ' ESI 与 Gateway IP 不能同时为非零值');
        });
    }
    if (type === EVPN.ETHERNET_SEGMENT) {
        if (config.esImportRt)
            valueCodec(
                field('esImportRt', 'hex', { bits: MAC_BITS, label: 'ES-Import RT' }),
                config.esImportRt,
                config
            );
        if (
            esi.low === 0n ||
            (!config.esImportRt && (esi.low < 1n << ESI_TYPE_SHIFT || esi.high >= 4n << ESI_TYPE_SHIFT))
        ) {
            visitFieldChanges([esi], 0, count, i => {
                if (isZero(esi, i)) reject('esi', i, ' ESI 不能为零');
                if (!config.esImportRt && !['01', '02', '03'].includes(esi.at(i).slice(0, 2)))
                    reject('esImportRt', i, ' ESI 类型需要显式ES-Import RT');
            });
        }
    }
    const l3 = type === EVPN.MAC_IP && rulesOf(config).find(rule => rule.type === 'srv6L3');
    if (l3) {
        const behavior = Number(l3.endpointBehavior ?? BEHAVIOR.DT46);
        const wrongDomain = domain =>
            domain === 'empty' ||
            (behavior !== BEHAVIOR.DT46 &&
                (domain === 'ip:32'
                    ? ![BEHAVIOR.DX4, BEHAVIOR.DT4].includes(behavior)
                    : ![BEHAVIOR.DX6, BEHAVIOR.DT6].includes(behavior)));
        if ([...ipAddress.domains].some(wrongDomain)) {
            visitFieldChanges([ipAddress], 0, count, i => {
                const value = ipAddress.at(i);
                if (!value) reject('ipAddress', i, ' L3 Service SID 需要 IP Address');
                if (wrongDomain(value.includes(':') ? 'ip:128' : 'ip:32'))
                    reject('ipAddress', i, ' IP 地址族与 L3 Service SID 的 Endpoint Behavior 不匹配');
            });
        }
    }
    if (type !== EVPN.AUTO_DISCOVERY || ethernetTagId.high < BigInt(UINT32)) return;
    const label = config.encapsulationType === 'vxlan' ? fields.vni : fields.label;
    const validRd =
        rd && rd.low > 0n && [...rd.domains].every(domain => domain.startsWith('rd:') && domain.includes('.'));
    const service = config.encapsulationType === 'srv6' && rulesOf(config).find(rule => rule.type === 'srv6L2');
    // The rule validator covers a group whose Tag is always per-ES. Here
    // check any rows that cross into per-ES while the rest use per-EVI rules.
    const changesService = service && ethernetTagId.low !== BigInt(UINT32);
    const serviceBehavior =
        service &&
        Number(service.endpointBehavior ?? (evpn.isEvpnPerEsTemplate(config) ? BEHAVIOR.DT2M : BEHAVIOR.DT2U));
    if (changesService && serviceBehavior === BEHAVIOR.DT2M) {
        visitFieldChanges([ethernetTagId], 0, count, i => {
            if (ethernetTagId.at(i) !== UINT32)
                reject('ethernetTagId', i, ' per-EVI 路由不能使用 per-ES 的 End.DT2M Service SID');
        });
    }
    if (validRd && esi.low > 0n && (!label || label.high === 0n) && !changesService) return;
    let start = 0;
    if (ethernetTagId.step > 0n) {
        const delta = BigInt(UINT32) - ethernetTagId.start;
        if (delta % ethernetTagId.step) return;
        start = Number(delta / ethernetTagId.step) * ethernetTagId.repeat;
    }
    const relevant = [ethernetTagId, rd, esi, label].filter(Boolean);
    if (changesService && service.mode && service.mode !== 'fixed')
        relevant.push({ repeat: 1, cycle: service.mode === 'list' ? service.values?.length : 0 });
    visitFieldChanges(relevant, start, count, i => {
        if (ethernetTagId.at(i) !== UINT32) return;
        const parsed = rd && rdCodec.parseRouteDistinguisher(rd.at(i));
        if (!parsed || parsed.type !== rdCodec.RD_TYPE.IPV4 || !parsed.assigned)
            reject('rd', i, ' per-ES RD 必须使用 IPv4 管理员和非零数值');
        if (isZero(esi, i)) reject('esi', i, ' per-ES ESI 必须为非零值');
        if (label && !isZero(label, i)) reject(label.key, i, ' per-ES NLRI Label必须为0');
        if (changesService) {
            const perEs = { ...config, nlriPatterns: undefined, ethernetTagId: UINT32 };
            try {
                const parameters = evpn.normalizeEvpnSrv6Parameters(
                    { ...service, endpointBehavior: serviceBehavior },
                    perEs
                );
                const sid =
                    service.mode === 'list'
                        ? service.values[i % service.values.length]
                        : service.mode === 'increment'
                          ? compileField(
                                field('sid', 'ip', { bits: IPV6_BITS }),
                                { mode: 'increment', step: service.step ?? 1 },
                                service.start,
                                perEs,
                                count
                            ).at(i)
                          : service.value;
                evpn.validateEvpnSrv6Sid(sid, parameters, perEs);
            } catch (error) {
                reject('ethernetTagId', i, ' per-ES Service SID 配置无效。' + error.message);
            }
        }
    });
}

function buildNlriSequence(config) {
    const af = family(config);
    if (isSrPolicy(af)) return srPolicy.buildSrPolicySequence(config);
    if (isUnreachability(af)) unreachability.assertNoAddPath(config);
    const count = bounded(config.count ?? 1, 1, Number.MAX_SAFE_INTEGER, 'count', 'Count');
    if (af === AF.EVPN || isMvpn(af))
        bounded(
            config.routeType,
            1,
            af === AF.EVPN ? EVPN.IP_PREFIX : MVPN.SOURCE_TREE_JOIN,
            'routeType',
            'Route Type'
        );
    const fields = getNlriFields(config);
    const rules = rulesOf(config);
    const defaults = {
        prefix: config.ip ?? config.ipPrefix,
        mask: config.prefixLength,
        esi: '00:00:00:00:00:00:00:00:00:00',
        ethernetTagId: config.ethernetTag ?? 0,
        macAddress: config.mac,
        ipAddress: config.ip,
        rd: '0:0'
    };
    const axes = fields.map(f => {
        if (f.ruleType)
            return compileNlriRule(
                rules.find(r => r.type === f.ruleType),
                config,
                count
            );
        const value = config[f.key] ?? defaults[f.key];
        return compileField(f, getNlriPattern(config, f.key), value, config, count);
    });
    if (af === AF.MDT4) {
        const pe = axes.find(axis => axis.key === 'originatingRouterIp');
        const group = axes.find(axis => axis.key === 'groupIp');
        if (pe.low < IPV4_UNICAST_START || pe.high >= IPV4_MULTICAST_START)
            invalid('originatingRouterIp', 'PE Address 必须为 IPv4 单播地址');
        if (group.low < IPV4_MULTICAST_START || group.high >= IPV4_MULTICAST_END)
            invalid('groupIp', 'MDT Group 必须为 IPv4 组播地址（224.0.0.0–239.255.255.255）');
    }
    if (af === AF.MVPN6 && Number(config.routeType) === MVPN.LEAF_AD) validateMvpnLeafSize(axes, count);
    if (af === AF.EVPN) validateEvpnRows(config, axes, count);
    const hasPrefix = fields.some(f => f.key === 'prefix');
    const mask = axes.find(f => f.key === 'mask');
    const prefix = axes.find(f => f.key === 'prefix');
    const align = hasPrefix && (mask.step !== 0n || prefix.mode === 'list' || prefix.mode === 'random');
    const fixed = {};
    if (config.routeType !== undefined) fixed.routeType = Number(config.routeType);
    if (present(config.rd) && !isUnreachability(af) && !(isMvpn(af) && Number(config.routeType) === MVPN.LEAF_AD))
        fixed.rd = config.rd;
    if (present(config.pathId) && !isUnreachability(af)) fixed.pathId = Number(config.pathId);
    const at = index => {
        if (!Number.isSafeInteger(index) || index < 0 || index >= count) throw new RangeError('NLRI 索引超出范围');
        const row = { ...fixed };
        for (const f of axes) row[f.key] = f.at(index);
        if (hasPrefix) {
            if (align) {
                const address = ipaddr.parse(row.prefix);
                row.prefix = (address.kind() === 'ipv4' ? ipaddr.IPv4 : ipaddr.IPv6)
                    .networkAddressFromCIDR(row.prefix + '/' + row.mask)
                    .toString();
            }
            row.ip = row.prefix;
        }
        return row;
    };
    const identity = axes.filter(f => f.identity);
    const key = i => {
        const row = at(i);
        return JSON.stringify(identity.map(f => row[f.key]));
    };
    validateDistinct(
        identity.filter(f => !align || f.key !== 'prefix'),
        count,
        key
    );
    const comparable = identity.filter(f => f.key !== 'pathId');
    // Route groups own prefixes irrespective of Path ID. Consecutive identical
    // prefixes due to a hold can be collapsed into one element of an arithmetic progression.
    const linearRepeat = comparable.find(axis => axis.step)?.repeat ?? 1;
    const linearCount = Math.ceil(count / linearRepeat);
    const linear =
        !align &&
        comparable.every(
            axis =>
                axis.step !== undefined &&
                (axis.step === 0n || (axis.repeat === linearRepeat && (!axis.cycle || axis.cycle >= linearCount)))
        )
            ? {
                  signature: JSON.stringify([
                      af,
                      Number(config.routeType) || 0,
                      comparable.map(f => [f.key, f.domain]),
                      comparable.some(f => f.key === 'rd') ? '' : identityRd(config, fixed)
                  ]),
                  count: BigInt(linearCount),
                  start: comparable.map(f => f.start),
                  step: comparable.map(f => f.step)
              }
            : null;
    function vector(row) {
        try {
            if (
                Number(row.routeType || 0) !== Number(config.routeType || 0) ||
                (isQp(af) && present(row.dqpn) !== comparable.some(f => f.key === 'dqpn')) ||
                (!comparable.some(f => f.key === 'rd') && identityRd(config, row) !== identityRd(config, fixed))
            )
                return null;
            const parsed = comparable.map(f =>
                valueCodec(f, row[f.key] ?? (f.key === 'prefix' ? row.ip : undefined), config)
            );
            if (parsed.some((v, i) => v.domain !== comparable[i].domain)) return null;
            return parsed.map(v => v.number);
        } catch {
            return null;
        }
    }
    return { count, fields, axes, linear, linearRepeat, vector, at };
}

module.exports = {
    isNlriSequenceRule,
    getNlriFields,
    getNlriPattern,
    getNlriRouteKey,
    compileNlriRule,
    buildNlriSequence
};
