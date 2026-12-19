import ipaddr from 'ipaddr.js';
import {
    BGP_ADDR_FAMILY as AF,
    isSrPolicyFamily,
    isUnreachabilityFamily,
    formatUnreachabilityReason
} from '../../const/bgpConst';
import registry from '../../../shared/bgpAttributes.json';
import unreachability from '../../../shared/bgpUnreachability.js';
import srPolicy from '../../../shared/bgpSrPolicy.js';
import nlriSequence from '../../../shared/bgpNlriSequence.js';
import bgpLs from '../../../shared/bgpLs.js';
import { isSchemaFieldVisible } from '../../utils/schemaForm';
import { isValidIpv4 } from '../../utils/validationCommon';
import { formatBgpRoutePrefix } from '../../utils/bgp/routePrefix';
import { intersectRouteSequences } from './bgpRouteRange';
import { intersectSrPolicySequences } from './bgpSrPolicyOverlap';
import { IPV4_ROUTE_SECTIONS } from './ipv4RouteSchema';
import { getSrPolicyField, normalizeSrPolicyEditorConfig } from './bgpSrPolicyTree';
export { getSrPolicyTree } from './bgpSrPolicyTree';
import {
    createAttributeRule,
    normalizeAttributeRules,
    normalizeAddPathConfig,
    getDefaultAttributeRules,
    compileRouteRulePayload,
    getAttributeResultColumns,
    getRouteTreeRules,
    isRouteRuleVisible,
    getGeneratedRouteCount,
    getAttributeRuleError
} from './bgpAttributeRules';
import {
    createIpv4RouteGroup,
    restoreIpv4RouteWorkspace,
    serializeIpv4RouteWorkspace,
    describeIpv4RouteRange,
    findIpv4RouteGroupOverlap
} from './ipv4RouteWorkspace';
import {
    VPN_EVPN_ROUTE_PROFILES,
    getEvpnRouteTypeDefaults,
    isVpnRoute,
    isEvpnRoute,
    normalizeEvpnRouteConfig,
    isVpnEvpnRoute,
    getVpnEvpnRouteSections,
    validateVpnEvpnRouteConfig,
    getVpnEvpnRouteSequences,
    getVpnEvpnPrefixSequence,
    describeVpnEvpnRouteNlri,
    getVpnEvpnRouteResultColumns
} from './bgpVpnEvpnSchema';
import {
    LINK_STATE_ROUTE_PROFILES,
    isLinkStateRoute,
    getLinkStateDefaults,
    getLinkStateRouteSections,
    getLinkStatePreview,
    formatLinkStateSummary,
    describeLinkStateNlri
} from './bgpLinkStateSchema';

const clone = value => JSON.parse(JSON.stringify(value));
const srPolicyDefaults = { distinguisher: '1', color: '100', preference: '', weight: '', bindingSid: '', count: '1' };
const mvpnDefaults = {
    rd: '100:1',
    routeType: 1,
    sourceAs: '65535',
    leafRouteKey: '020c00000064000000010000ffff',
    count: '1'
};
const families = {
    ipv4: {
        title: 'IPv4-UNC',
        addressFamily: AF.IPV4_UNC,
        defaults: registry.route.defaults
    },
    'ipv4-label': {
        title: 'IPv4 Label',
        addressFamily: AF.IPV4_LABEL_UNICAST,
        defaults: registry.route.defaults
    },
    ipv6: {
        title: 'IPv6-UNC',
        addressFamily: AF.IPV6_UNC,
        defaults: { prefix: '2001:db8::', mask: '64', count: '10', ipStep: '1' }
    },
    'ipv4-sr-policy': {
        title: 'IPv4 SR Policy',
        addressFamily: AF.IPV4_SR_POLICY,
        defaults: { ...srPolicyDefaults, endpoint: '192.0.2.1', segments: [16000] }
    },
    'ipv6-sr-policy': {
        title: 'IPv6 SR Policy',
        addressFamily: AF.IPV6_SR_POLICY,
        defaults: { ...srPolicyDefaults, endpoint: '2001:db8::1', segments: ['2001:db8:1::1'] }
    },
    'ipv4-qp': {
        title: 'IPv4-QP',
        addressFamily: AF.IPV4_QP,
        defaults: { prefix: '1.1.1.1', mask: '32', count: '10', ipStep: '1' }
    },
    'ipv6-qp': {
        title: 'IPv6-QP',
        addressFamily: AF.IPV6_QP,
        defaults: {
            prefix: '2001:db8::1',
            mask: '128',
            count: '10',
            ipStep: '1',
            ipRangeStartBit: '112'
        }
    },
    'ipv4-multicast': {
        title: 'IPv4 Multicast',
        addressFamily: AF.IPV4_MULTICAST,
        defaults: { prefix: '192.0.2.1', mask: '32', count: '10', ipStep: '1' }
    },
    'ipv6-multicast': {
        title: 'IPv6 Multicast',
        addressFamily: AF.IPV6_MULTICAST,
        defaults: { prefix: '2001:db8::', mask: '64', count: '10', ipStep: '1' }
    },
    'ipv4-unreachability': {
        title: 'IPv4 Unreachability',
        addressFamily: AF.IPV4_UNREACHABILITY,
        defaults: { prefix: '192.0.2.1', mask: '32', count: '1', ipStep: '1', reporters: [{ reason: 9 }] }
    },
    'ipv6-unreachability': {
        title: 'IPv6 Unreachability',
        addressFamily: AF.IPV6_UNREACHABILITY,
        defaults: { prefix: '2001:db8::1', mask: '128', count: '1', ipStep: '1', reporters: [{ reason: 9 }] }
    },
    'ipv4-mdt': {
        title: 'IPv4 MDT',
        addressFamily: AF.IPV4_MDT,
        defaults: { rd: '65000:100', originatingRouterIp: '192.0.2.1', groupIp: '232.1.1.1', count: '1' }
    },
    'ipv4-mvpn': {
        title: 'IPv4-MVPN',
        addressFamily: AF.IPV4_MVPN,
        defaults: {
            ...mvpnDefaults,
            sourceIp: '1.1.1.1',
            groupIp: '239.1.1.1',
            originatingRouterIp: '192.168.56.1'
        }
    },
    'ipv6-mvpn': {
        title: 'IPv6-MVPN',
        addressFamily: AF.IPV6_MVPN,
        defaults: {
            ...mvpnDefaults,
            sourceIp: '2001:db8::1',
            groupIp: 'ff3e::1',
            originatingRouterIp: '2001:db8::2'
        }
    },
    ...VPN_EVPN_ROUTE_PROFILES,
    ...LINK_STATE_ROUTE_PROFILES
};
export const ROUTE_PROFILES = Object.fromEntries(
    Object.entries(families).map(([key, value]) => [
        key,
        {
            ...value,
            key,
            testPrefix: `bgp-${key}`,
            addressFamilies: value.addressFamilies || [value.addressFamily],
            defaults: {
                ...value.defaults,
                addressFamily: value.addressFamily,
                nlriEncoding: key === 'ipv4' ? 'auto' : 'mpReach'
            }
        }
    ])
);
export function getRouteProfile(profile) {
    const key = typeof profile === 'string' ? profile : profile?.key;
    if (!ROUTE_PROFILES[key]) throw new Error(`不支持的路由页面：${key}`);
    return typeof profile === 'object' ? { ...ROUTE_PROFILES[key], ...profile } : ROUTE_PROFILES[key];
}
const profileFor = config =>
    Object.values(ROUTE_PROFILES).find(profile => profile.addressFamilies.includes(Number(config.addressFamily))) ||
    ROUTE_PROFILES.ipv4;
const isQp = config => [AF.IPV4_QP, AF.IPV6_QP].includes(Number(config.addressFamily));
const isIpv6Qp = config => Number(config.addressFamily) === AF.IPV6_QP;
const isRangeIncrementIp = config =>
    (config.nlriPatterns?.prefix?.mode ?? config.ipGenerationMode) === 'rangeIncrement';
const IPV6_IP_START_BITS = [64, 80, 92, 96, 112];
const isSrPolicy = config => isSrPolicyFamily(config.addressFamily);
const isMdt = config => Number(config.addressFamily) === AF.IPV4_MDT;
const isMvpn = config => [AF.IPV4_MVPN, AF.IPV6_MVPN].includes(Number(config.addressFamily));
const isIpv6 = config =>
    [AF.IPV6_UNC, AF.IPV6_QP, AF.IPV6_MULTICAST, AF.IPV6_UNREACHABILITY].includes(Number(config.addressFamily));
const isIpv4Route = config => [AF.IPV4_UNC, AF.IPV4_LABEL_UNICAST].includes(Number(config.addressFamily));
const isIpv4Profile = profile => ['ipv4', 'ipv4-label'].includes(profile.key);
let sequence = 0;

export function createRouteGroup(profile, name = '路由组 1', config = {}) {
    profile = getRouteProfile(profile);
    if (isIpv4Profile(profile)) {
        const group = createIpv4RouteGroup(name, {
            ...clone(profile.defaults),
            ...config,
            addressFamily: profile.addressFamily
        });
        if (profile.key === 'ipv4-label') {
            if (!Array.isArray(config.attributeRules))
                group.config.attributeRules = group.config.attributeRules.filter(rule => rule.type !== 'nextHop');
            if (!Array.isArray(config.nlriRules))
                group.config.nlriRules.unshift(createAttributeRule('mpNextHop', profile.addressFamily));
        }
        return group;
    }
    let normalized = {
        ...clone(profile.defaults),
        ...(isLinkStateRoute(profile) ? getLinkStateDefaults(config) : {}),
        ...(profile.key === 'evpn' ? getEvpnRouteTypeDefaults(config) : {}),
        ...clone(config)
    };
    delete normalized.routeWorkspace;
    if (!profile.addressFamilies.includes(Number(normalized.addressFamily)))
        normalized.addressFamily = profile.addressFamily;
    normalized.addressFamily = Number(normalized.addressFamily);
    if (isLinkStateRoute(profile)) normalized.vpn = profile.defaults.vpn;
    if (isSrPolicy(normalized)) {
        normalized = normalizeSrPolicyEditorConfig(normalized, profile.defaults.segments[0]);
        normalized.srPolicyPatterns = Object.fromEntries(
            ['distinguisher', 'color', 'endpoint'].map(key => [key, srPolicy.getSrPolicyPattern(normalized, key)])
        );
    }
    if (isQp(normalized)) {
        if (normalized.routeGrowthMode === 'dqpn' && !isRangeIncrementIp(normalized)) normalized.ipStep = 0;
        delete normalized.routeGrowthMode;
    }
    normalized.nlriEncoding = 'mpReach';
    normalized.attributeRules = normalizeAttributeRules(
        Array.isArray(config.attributeRules)
            ? config.attributeRules
            : getDefaultAttributeRules(normalized.addressFamily).filter(rule => rule.type !== 'nextHop')
    );
    if ((isMvpn(normalized) || isVpnEvpnRoute(normalized)) && !Array.isArray(config.attributeRules)) {
        const rt = normalized.attributeRules.find(rule => rule.type === 'extendedCommunities');
        if (rt) rt.value = isMvpn(normalized) ? 'rt:1:1' : 'rt:65000:1';
    }
    normalized.nlriRules = normalizeAttributeRules(
        Array.isArray(config.nlriRules)
            ? config.nlriRules
            : isQp(normalized)
              ? [createAttributeRule('dqpn'), createAttributeRule('bsid')]
              : isVpnRoute(normalized)
                ? ['rd', 'label', 'mpNextHop'].map(type => createAttributeRule(type, normalized.addressFamily))
                : [createAttributeRule('mpNextHop', normalized.addressFamily, normalized)]
    );
    if (isUnreachabilityFamily(normalized.addressFamily)) {
        normalized.nlriRules = normalized.nlriRules.filter(rule => rule.type !== 'addPath');
        delete normalized.pathId;
        delete normalized.addPathEnabled;
        delete normalized.addPathCount;
    }
    if (
        (isLinkStateRoute(normalized) ||
            isUnreachabilityFamily(normalized.addressFamily) ||
            [AF.IPV4_MULTICAST, AF.IPV6_MULTICAST, AF.IPV4_MDT].includes(normalized.addressFamily)) &&
        !normalized.nlriRules.some(rule => rule.type === 'mpNextHop')
    )
        normalized.nlriRules.push(createAttributeRule('mpNextHop', normalized.addressFamily));
    if (isVpnRoute(normalized)) {
        for (const type of ['rd', 'label'])
            if (!normalized.nlriRules.some(rule => rule.type === type))
                normalized.nlriRules.push(createAttributeRule(type, normalized.addressFamily));
        for (const field of ['rd', 'labelMode', 'labelStart', 'labelStep']) delete normalized[field];
    }
    if (isEvpnRoute(normalized)) normalized = normalizeEvpnRouteConfig(normalized);
    return {
        id: `${profile.key}-group-${Date.now().toString(36)}-${++sequence}`,
        name,
        config: normalizeAddPathConfig(normalized)
    };
}
export function restoreRouteWorkspace(profile, saved) {
    profile = getRouteProfile(profile);
    if (isIpv4Profile(profile)) {
        const restored = restoreIpv4RouteWorkspace(saved);
        const groups = restored.groups.filter(group => group.config.addressFamily === profile.addressFamily);
        if (!groups.length) groups.push(createRouteGroup(profile));
        return {
            groups,
            activeGroupId: groups.some(group => group.id === restored.activeGroupId)
                ? restored.activeGroupId
                : groups[0].id
        };
    }
    const workspace = saved?.routeWorkspace;
    const savedProfile = workspace?.profile === 'mvpn' ? 'ipv4-mvpn' : workspace?.profile;
    const used = new Set();
    const groups =
        workspace?.version === 1 && savedProfile === profile.key && Array.isArray(workspace.groups)
            ? workspace.groups
                  .filter(group => group?.config && typeof group.config === 'object')
                  .map((group, index) => {
                      const result = createRouteGroup(profile, group.name || `路由组 ${index + 1}`, group.config);
                      if (typeof group.id === 'string' && group.id && !used.has(group.id)) result.id = group.id;
                      used.add(result.id);
                      return result;
                  })
            : [];
    if (!groups.length) groups.push(createRouteGroup(profile));
    return {
        groups,
        activeGroupId: groups.some(group => group.id === workspace?.activeGroupId)
            ? workspace.activeGroupId
            : groups[0].id
    };
}
export function serializeRouteWorkspace(profile, groups, activeGroupId) {
    profile = getRouteProfile(profile);
    if (isIpv4Profile(profile)) {
        const familyGroups = groups.filter(group => Number(group.config.addressFamily) === profile.addressFamily);
        if (!familyGroups.length) familyGroups.push(createRouteGroup(profile));
        return serializeIpv4RouteWorkspace(familyGroups, activeGroupId);
    }
    const active = groups.find(group => group.id === activeGroupId) || groups[0];
    return clone({
        ...active.config,
        routeWorkspace: { version: 1, profile: profile.key, groups, activeGroupId: active.id }
    });
}

const types = [
    'Intra-AS I-PMSI A-D',
    'Inter-AS I-PMSI A-D',
    'S-PMSI A-D',
    'Leaf A-D',
    'Source Active A-D',
    'Shared Tree Join',
    'Source Tree Join'
].map((label, index) => ({ label: `Type ${index + 1} · ${label}`, value: index + 1 }));
export const MVPN_ROUTE_TYPES = types;
const condition = routeTypes => ({ any: routeTypes.map(equals => ({ field: 'routeType', equals })) });
export function getRouteEditorConfig(config) {
    if (!isQp(config)) return config;
    const mode = config.nlriPatterns?.prefix?.mode;
    return {
        ...config,
        ipGenerationMode:
            mode === 'rangeIncrement'
                ? mode
                : (config.ipGenerationMode ?? (integer(config.ipStep, 0, 0) ? 'fixed' : 'increment'))
    };
}
export function normalizeQpRouteIpChange(previous, next) {
    if (!isQp(next)) return next;
    const { ipGenerationMode, ...config } = next;
    const pattern = config.nlriPatterns?.prefix;
    if (ipGenerationMode === 'rangeIncrement' && isIpv6Qp(config)) {
        config.ipGenerationMode = ipGenerationMode;
        const modeChanged = getRouteEditorConfig(previous).ipGenerationMode !== ipGenerationMode;
        if (modeChanged) config.mask = '128';
        if (config.ipRangeStartBit === undefined) config.ipRangeStartBit = '112';
        if (modeChanged && !integer(config.ipStep, 1, Number.MAX_SAFE_INTEGER)) config.ipStep = '1';
        if (pattern?.step !== undefined) config.ipStep = pattern.step;
        return config;
    }
    if (ipGenerationMode && ipGenerationMode !== getRouteEditorConfig(previous).ipGenerationMode)
        config.ipStep = ipGenerationMode === 'fixed' ? '0' : (pattern?.step ?? '1');
    return config;
}
export function getRouteSections(config, profileKey) {
    const profile = profileKey ? getRouteProfile(profileKey) : profileFor(config);
    if (isLinkStateRoute(config)) return getLinkStateRouteSections(config, profile);
    if (isVpnEvpnRoute(config)) return getVpnEvpnRouteSections(config, profile);
    const field = (key, label, options = {}) => ({
        key,
        label,
        type: 'input',
        testId: `${profile.testPrefix}-route-${key}-${options.type === 'select' ? 'select' : 'input'}`,
        ...options
    });
    if (isIpv4Profile(profile))
        return IPV4_ROUTE_SECTIONS.map(section => ({
            ...section,
            fields: section.fields
                .filter(field => field.key !== 'addressFamily')
                .map(field => ({
                    ...field,
                    testId: field.testId?.replace('bgp-ipv4-', `${profile.testPrefix}-`)
                }))
        }));
    if (isSrPolicy(config))
        return [
            {
                id: 'nlri',
                fields: [
                    field('count', 'Count', {
                        help: '本组生成的不同 NLRI 条数。每一条由 Distinguisher、Color 和 Endpoint 共同区分。'
                    }),
                    ...['distinguisher', 'color', 'endpoint'].map(key => getSrPolicyField(key, profile))
                ]
            }
        ];
    const count = field('count', 'Count', { help: '本组生成的路由总条数。各字段按同一行号取值。' });
    let fields;
    if (isMdt(config)) {
        fields = [
            field('rd', 'RD', { help: 'ASN:数值或 IPv4:数值。' }),
            field('originatingRouterIp', 'PE Address', { help: '发送 MDT 报文的 PE 的 IPv4 单播地址。' }),
            field('groupIp', 'MDT Group', { help: '默认 MDT 的公网组播地址，范围为 224.0.0.0–239.255.255.255。' }),
            count
        ];
    } else if (isMvpn(config)) {
        fields = [
            field('routeType', 'Route Type', { type: 'select', options: types }),
            field('rd', 'RD', { visibleWhen: condition([1, 2, 3, 5, 6, 7]), help: 'ASN:数值或 IPv4:数值。' }),
            field('leafRouteKey', 'Leaf Route Key', {
                type: 'textarea',
                visibleWhen: condition([4]),
                help: '被引用路由的完整 MCAST-VPN NLRI，十六进制字节，包含 Route Type 和 Length。'
            }),
            field('originatingRouterIp', 'Orig Router', { visibleWhen: condition([1, 3, 4]) }),
            field('sourceAs', 'Source AS', { visibleWhen: condition([2, 6, 7]) }),
            field('sourceIp', Number(config.routeType) === 6 ? 'Source IP (C-RP)' : 'Source IP', {
                visibleWhen: condition([3, 5, 6, 7])
            }),
            field('groupIp', 'Group IP', { visibleWhen: condition([3, 5, 6, 7]) }),
            count
        ];
    } else {
        fields = [
            field('prefix', 'Prefix', {
                help: isRangeIncrementIp(config)
                    ? '从此完整 IPv6 地址开始，只递增选定位段；起始位之前的高位保持不变。'
                    : '起始前缀；按掩码对齐网络地址。'
            }),
            field('mask', 'Mask', {
                ...(isIpv6Qp(config)
                    ? {
                          disabledWhen: { field: 'ipGenerationMode', equals: 'rangeIncrement' }
                      }
                    : {}),
                help: isRangeIncrementIp(config)
                    ? '区间递增生成 /128 主机路由。'
                    : isIpv6(config)
                      ? '前缀长度，0–128。'
                      : '前缀长度，0–32。'
            }),
            count
        ];
        if (isQp(config))
            fields.push(
                field('ipGenerationMode', 'IP 生成方式', {
                    type: 'select',
                    editorOnly: !isRangeIncrementIp(config),
                    options: [
                        { label: '递增 IP', value: 'increment' },
                        { label: '固定 IP', value: 'fixed' },
                        ...(isIpv6Qp(config) ? [{ label: '区间递增', value: 'rangeIncrement' }] : [])
                    ],
                    help: isIpv6Qp(config)
                        ? '区间递增只改变选定低位段，高位保持固定。DQPN 可独立设置。'
                        : '固定 IP 时每条路由使用相同前缀，可让 DQPN 递增。'
                })
            );
        if (isIpv6Qp(config))
            fields.push(
                field('ipRangeStartBit', '递增起始位', {
                    type: 'select',
                    visibleWhen: { field: 'ipGenerationMode', equals: 'rangeIncrement' },
                    options: IPV6_IP_START_BITS.map(bit => ({
                        label: `bit ${bit}–127（低 ${128 - bit} 位）`,
                        value: String(bit)
                    })),
                    help: '从最高位 bit 0 开始计数。只在起始位至 bit 127 内按步长递增，超出区间时拒绝生成，不向高位进位。'
                })
            );
        if (isUnreachabilityFamily(config.addressFamily))
            fields.push(field('reporters', 'Reporter TLV', { type: 'reporters' }));
        if (isQp(config) || profile.key === 'ipv6' || isUnreachabilityFamily(config.addressFamily))
            fields.push(
                field('ipStep', 'IP 步长', {
                    ...(isQp(config) ? { disabledWhen: { field: 'ipGenerationMode', equals: 'fixed' } } : {}),
                    help: isRangeIncrementIp(config)
                        ? '低位段每次增加的数值，必须为正整数；不会进位改变高位。'
                        : isQp(config)
                          ? '以子网为单位递增，0 表示固定 IP。DQPN 可单独设置生成规则。'
                          : '以子网为单位递增，默认为 1。例如 /64、步长 2 时，每次跳过一个 /64 子网。'
                })
            );
    }
    return [{ id: 'nlri', fields }];
}
export function compileRouteTreePayload(config, group) {
    if (isIpv4Route(config)) return compileRouteRulePayload(config, group);
    const model = getRouteEditorConfig(config);
    const schemaFields = getRouteSections(config).flatMap(section => section.fields);
    const fields = schemaFields.filter(field => !field.editorOnly && isSchemaFieldVisible(field, model));
    const routeFields = isSrPolicy(config)
        ? {
              ...srPolicy.normalizeSrPolicyRoute(config),
              segmentType: config.segmentType,
              srPolicyPatterns: config.srPolicyPatterns
          }
        : Object.fromEntries(fields.map(field => [field.key, model[field.key]]));
    const payload = { ...routeFields, ...compileRouteRulePayload(config, group) };
    if (isUnreachabilityFamily(config.addressFamily))
        payload.reporters = unreachability.normalizeReporters(config.reporters, { allowLocal: true });
    if (isLinkStateRoute(config)) payload.vpn = Number(config.addressFamily) === AF.LINK_STATE_VPN;
    for (const field of schemaFields) if (!isSchemaFieldVisible(field, model)) delete payload[field.key];
    for (const key of ['prefix', 'mask', 'rd']) if (!fields.some(field => field.key === key)) delete payload[key];
    return clone(payload);
}
export function getRouteEditorSections(config, profileKey) {
    const nlri = { id: 'nlri', title: 'NLRI', fields: [], childFields: [] };
    if (isSrPolicy(config)) nlri.editor = 'srPolicyNlri';
    const attributes = { id: 'attributes', title: 'Path Attributes', fields: [], childFields: [] };
    const model = getRouteEditorConfig(config);
    for (const section of getRouteSections(config, profileKey)) {
        for (const field of section.fields) {
            if (!isSchemaFieldVisible(field, model)) continue;
            if (['ipStep', 'macStep', 'ethernetTagStep', 'ipGenerationMode'].includes(field.key)) continue;
            if (section.id === 'attributes' || field.key === 'esImportRt') attributes.childFields.push(field);
            else nlri.fields.push(field);
        }
    }
    return [nlri, attributes];
}
const integer = (value, min, max) =>
    value !== '' &&
    value !== null &&
    value !== undefined &&
    Number.isSafeInteger(Number(value)) &&
    Number(value) >= min &&
    Number(value) <= max;
const decimalInteger = (value, min, max) => /^\d+$/.test(String(value)) && integer(value, min, max);
function ipNumber(value, bits) {
    const address = ipaddr.parse(String(value));
    if (address.kind() !== (bits === 32 ? 'ipv4' : 'ipv6')) throw new Error('地址族不匹配');
    return address.toByteArray().reduce((result, byte) => result * 256n + BigInt(byte), 0n);
}
function ipString(value, bits) {
    return ipaddr
        .fromByteArray(
            Array.from({ length: bits / 8 }, (_, index) => Number((value >> BigInt(bits - 8 - index * 8)) & 255n))
        )
        .toString();
}
function canonicalRd(value) {
    const [admin, assigned, extra] = String(value ?? '')
        .trim()
        .split(':');
    if (extra !== undefined || !/^\d+$/.test(assigned || '')) throw new Error('RD 格式无效');
    const numeric = /^\d+$/.test(admin);
    const maxAssigned = numeric && Number(admin) <= 65535 ? 0xffffffff : 65535;
    if (
        !integer(assigned, 0, maxAssigned) ||
        (numeric ? !integer(admin, 0, 0xffffffff) : ipaddr.parse(admin).kind() !== 'ipv4')
    )
        throw new Error('RD 范围无效');
    return `${numeric ? Number(admin) : ipaddr.parse(admin).toString()}:${Number(assigned)}`;
}
function leafHex(value) {
    const text = String(value || '')
        .replace(/\s/g, '')
        .toLowerCase();
    if (!text || !/^(?:[\da-f]{2})+$/.test(text) || text.length / 2 > 251)
        throw new Error('请输入 1–251 字节的十六进制 Route Key');
    return text;
}
export function validateRouteConfig(config) {
    const errors = {};
    let generationError;
    if (!isSrPolicy(config) && !isLinkStateRoute(config)) {
        try {
            const sequence = nlriSequence.buildNlriSequence(config);
            // List and random modes replace the scalar input. Validate the value used by the generator.
            const first = sequence.at(0);
            config = { ...config };
            for (const [key, pattern] of Object.entries(config.nlriPatterns || {}))
                if (['list', 'random'].includes(pattern.mode) && Object.hasOwn(first, key)) config[key] = first[key];
        } catch (error) {
            generationError = error;
        }
    }
    const check = (key, test, message) => {
        try {
            if (!test()) errors[key] = message;
        } catch (_error) {
            errors[key] = message;
        }
    };
    check(
        'count',
        () => (isIpv4Route(config) ? decimalInteger : integer)(config.count, 1, Number.MAX_SAFE_INTEGER),
        '数量必须为正整数'
    );
    if (!errors.count && !getGeneratedRouteCount(config)) errors.count = '生成路由总数超出安全整数范围';
    if (isQp(config))
        check(
            'ipGenerationMode',
            () =>
                config.ipGenerationMode === undefined ||
                ['fixed', 'increment', 'rangeIncrement'].includes(config.ipGenerationMode),
            'IP 生成方式不支持，请选择递增 IP、固定 IP 或区间递增'
        );
    if (isRangeIncrementIp(config)) {
        check('ipGenerationMode', () => isIpv6Qp(config), '区间递增仅支持 IPv6 QP 路由');
        check(
            'ipRangeStartBit',
            () =>
                integer(config.ipRangeStartBit, 0, 127) && IPV6_IP_START_BITS.includes(Number(config.ipRangeStartBit)),
            '递增起始位请选择 64、80、92、96 或 112'
        );
    }
    if (isSrPolicy(config)) {
        try {
            srPolicy.normalizeSrPolicyRoute(config);
            srPolicy.buildSrPolicySequence(config);
        } catch (error) {
            errors[error.field || 'count'] = error.message;
        }
    } else if (isLinkStateRoute(config)) {
        if ((config.nlriRules || []).filter(rule => rule.type === 'mpNextHop').length !== 1)
            errors['rule:mpNextHop'] = '请配置一个 MP Next Hop 节点';
        try {
            bgpLs.validateBgpLsConfig(config);
        } catch (error) {
            errors[error.field || 'count'] = error.message;
        }
    } else if (isVpnEvpnRoute(config)) {
        Object.assign(errors, validateVpnEvpnRouteConfig(config));
    } else if (isMdt(config)) {
        if (generationError) errors[generationError.field || 'count'] = generationError.message;
    } else if (isMvpn(config)) {
        check('routeType', () => integer(config.routeType, 1, 7), '请选择路由类型');
        for (const field of getRouteSections(config)
            .flatMap(section => section.fields)
            .filter(field => isSchemaFieldVisible(field, config))) {
            if (['sourceIp', 'groupIp', 'originatingRouterIp'].includes(field.key)) {
                const ipv6Mvpn = Number(config.addressFamily) === AF.IPV6_MVPN;
                if (ipv6Mvpn && field.key === 'originatingRouterIp')
                    check(field.key, () => ipaddr.isValid(config[field.key]), '请输入有效的 IPv4 或 IPv6 地址');
                else
                    check(
                        field.key,
                        () => ipNumber(config[field.key], ipv6Mvpn ? 128 : 32) >= 0n,
                        `请输入有效的 IPv${ipv6Mvpn ? 6 : 4} 地址`
                    );
            }
            if (field.key === 'rd') check('rd', () => Boolean(canonicalRd(config.rd)), '请输入有效的 RD');
            if (field.key === 'sourceAs')
                check('sourceAs', () => integer(config.sourceAs, 0, 0xffffffff), 'AS 范围为 0–4294967295');
            if (field.key === 'leafRouteKey')
                check(
                    'leafRouteKey',
                    () => Boolean(leafHex(config.leafRouteKey)),
                    '请输入有效的十六进制 Route Key（1–251 字节）'
                );
        }
    } else {
        const bits = isIpv6(config) ? 128 : 32;
        check(
            'prefix',
            () => (!isIpv4Route(config) || isValidIpv4(config.prefix)) && ipNumber(config.prefix, bits) >= 0n,
            `请输入有效的 IPv${bits === 128 ? 6 : 4} 地址`
        );
        check(
            'mask',
            () =>
                isRangeIncrementIp(config)
                    ? integer(config.mask, 128, 128)
                    : (isIpv4Route(config) ? decimalInteger : integer)(config.mask, 0, bits),
            isRangeIncrementIp(config) ? '区间递增的路由掩码必须为 128' : `前缀长度范围为 0–${bits}`
        );
        if (!config.nlriPatterns?.prefix)
            check(
                'ipStep',
                () =>
                    (isIpv4Route(config) ? decimalInteger : integer)(
                        config.ipStep === undefined ? 1 : config.ipStep,
                        isQp(config) && !isRangeIncrementIp(config) ? 0 : 1,
                        Number.MAX_SAFE_INTEGER
                    ),
                isQp(config) && !isRangeIncrementIp(config)
                    ? 'IP 步长必须为非负整数，0 表示固定 IP'
                    : 'IP 步长必须为正整数'
            );
    }
    if (isUnreachabilityFamily(config.addressFamily)) {
        try {
            unreachability.normalizeReporters(config.reporters, { allowLocal: true });
        } catch (error) {
            errors.reporters = error.message;
        }
    }
    for (const rule of getRouteTreeRules(config).filter(rule => isRouteRuleVisible(rule, config))) {
        const error = getAttributeRuleError(rule, config);
        if (error)
            errors[`rule:${rule.id}`] =
                rule.type === 'srPolicy' ? { [error.field || 'segments']: error.message } : error.message;
    }
    if (generationError && !Object.keys(errors).length)
        errors[generationError.field || 'count'] = generationError.message;
    return errors;
}

// Each sequence represents complete NLRI keys, so masks, DQPN and MVPN fields
// stay independent. Path ID and path attributes never enter the signature.
function routeSequences(config) {
    const count = BigInt(config.count);
    if (count < 1n) throw new Error('数量必须为正整数');
    const af = Number(config.addressFamily);
    if (isSrPolicy(config)) return [{ srPolicy: srPolicy.buildSrPolicySequence(config), format: describeSrPolicyNlri }];
    if (isLinkStateRoute(config)) return [bgpLs.getBgpLsRange(config)];
    if (isVpnEvpnRoute(config)) return getVpnEvpnRouteSequences(config);
    const bits = isIpv6(config) ? 128 : 32;
    const mask = Number(config.mask);
    const ipStep = config.ipStep === undefined ? 1 : config.ipStep;
    if (!integer(ipStep, isQp(config) && !isRangeIncrementIp(config) ? 0 : 1, Number.MAX_SAFE_INTEGER))
        throw new Error(
            isQp(config) && !isRangeIncrementIp(config) ? 'IP 步长必须为非负整数，0 表示固定 IP' : 'IP 步长必须为正整数'
        );
    const subnet = 1n << BigInt(bits - mask);
    const start = (ipNumber(config.prefix, bits) / subnet) * subnet;
    const step = subnet * BigInt(ipStep);
    if (isRangeIncrementIp(config)) {
        if (!isIpv6Qp(config) || mask !== 128) throw new Error('区间递增仅支持 IPv6 QP /128 主机路由');
        if (!integer(config.ipRangeStartBit, 0, 127) || !IPV6_IP_START_BITS.includes(Number(config.ipRangeStartBit)))
            throw new Error('递增起始位请选择 64、80、92、96 或 112');
        const lowMask = (1n << BigInt(128 - Number(config.ipRangeStartBit))) - 1n;
        const remaining = (lowMask - (start & lowMask)) / step + 1n;
        if (count > remaining)
            throw new Error(
                `递增范围超出 bit ${Number(config.ipRangeStartBit)}–127；当前起始地址和步长最多生成 ${remaining} 条路由`
            );
    }
    if (start + step * (count - 1n) >= 1n << BigInt(bits)) throw new Error('生成范围超出 IP 地址空间');
    const rd = isQp(config)
        ? ''
        : isIpv4Route(config)
          ? String(config.rd ?? '') || '0:0'
          : canonicalRd(config.rd || '0:0');
    const signature = JSON.stringify([af, mask, rd]);
    const format = value => `${ipString(value[0], bits)}/${mask}${value.length > 1 ? ` · DQPN ${value[1]}` : ''}`;
    if (!isQp(config)) return [{ signature, start: [start], step: [step], count, format }];
    const rule = (config.nlriRules || []).find(rule => rule.type === 'dqpn');
    if (!rule) {
        if (count > 1n && step === 0n) throw new Error('未添加 DQPN 节点时，请让 IP 递增或将 Count 设为 1');
        return [{ signature: `${signature}:dqpn-absent`, start: [start], step: [step], count, format }];
    }
    if (rule.mode === 'random') return []; // Actual generated keys are checked transactionally by the worker.
    if (rule.mode === 'list') {
        if (
            step === 0n &&
            new Set(rule.values.slice(0, Math.min(Number(count), rule.values.length)).map(Number)).size <
                Math.min(Number(count), rule.values.length)
        )
            throw new Error('DQPN 值列表生成重复 NLRI；请调整值列表或让 IP 递增');
        return rule.values.map((value, offset) => {
            const length = BigInt(rule.values.length);
            const remaining = count > BigInt(offset) ? (count - 1n - BigInt(offset)) / length + 1n : 0n;
            if (remaining > 1n && step === 0n)
                throw new Error('DQPN 值列表循环会生成重复 NLRI；请减少 Count 或让 IP 递增');
            return {
                signature,
                start: [start + step * BigInt(offset), BigInt(value)],
                step: [step * length, 0n],
                count: remaining,
                format
            };
        });
    }
    const dqpn = BigInt(
        rule.mode === 'increment'
            ? rule.start
            : rule.mode === 'list'
              ? rule.values[0]
              : rule.mode === 'random'
                ? rule.min
                : rule.value
    );
    const dqpnStep = rule.mode === 'increment' ? BigInt(rule.step) : 0n;
    const last = dqpn + dqpnStep * (count - 1n);
    if (last < 0n || last > 0xffffffn) throw new Error('DQPN 生成范围超出 0–16777215');
    if (count > 1n && step === 0n && dqpnStep === 0n) throw new Error('当前规则生成重复 NLRI；请让 IP 或 DQPN 递增');
    return [{ signature, start: [start, dqpn], step: [step, dqpnStep], count, format }];
}
const hasNlriPatterns = config =>
    Object.keys(config.nlriPatterns || {}).length > 0 ||
    (config.nlriRules || []).some(rule => rule.type === 'addPath' || rule.repeat > 1 || rule.cycle > 0);
export function findRouteGroupOverlap(groups, groupId) {
    const active = groups.find(group => group.id === groupId);
    if (!active) return null;
    const peers = groups.filter(
        group =>
            group.id !== groupId &&
            Number(group.config.addressFamily) === Number(active.config.addressFamily) &&
            Number(group.config.routeType || 0) === Number(active.config.routeType || 0)
    );
    const usesFieldRules = config =>
        isMdt(config) ||
        isMvpn(config) ||
        hasNlriPatterns(config) ||
        (config.nlriRules || []).some(rule => ['rd', 'dqpn'].includes(rule.type) && rule.mode === 'random');
    const custom = peers.filter(group => usesFieldRules(active.config) || usesFieldRules(group.config));
    for (const group of custom) {
        try {
            const match = intersectNlriGroups(active.config, group.config);
            if (match)
                return {
                    groupId: group.id,
                    groupName: group.name,
                    prefix: match.prefix,
                    mask: match.mask,
                    nlri: formatBgpRoutePrefix(match, active.config.addressFamily),
                    addressFamily: Number(active.config.addressFamily)
                };
        } catch (_error) {
            // A draft with invalid fields has no generated route keys.
        }
    }
    const plain = peers.filter(group => !custom.includes(group));
    if (!plain.length) return null;
    if (isIpv4Route(active.config)) return findIpv4RouteGroupOverlap([active, ...plain], groupId);
    let ranges;
    try {
        ranges = routeSequences(active.config);
    } catch (_error) {
        return null;
    }
    for (const group of plain) {
        let others;
        try {
            others = routeSequences(group.config);
        } catch (_error) {
            continue;
        }
        for (const range of ranges)
            for (const other of others) {
                let match;
                if (range.srPolicy || other.srPolicy) {
                    if (range.srPolicy && other.srPolicy)
                        match = intersectSrPolicySequences(range.srPolicy, other.srPolicy);
                } else match = intersectRouteSequences(range, other);
                if (match)
                    return {
                        groupId: group.id,
                        groupName: group.name,
                        prefix: range.format(match),
                        nlri: range.format(match),
                        mask: active.config.mask,
                        addressFamily: Number(active.config.addressFamily)
                    };
            }
    }
    return null;
}

function intersectNlriGroups(leftConfig, rightConfig) {
    const left = nlriSequence.buildNlriSequence(leftConfig);
    const right = nlriSequence.buildNlriSequence(rightConfig);
    if (left.linear && right.linear) {
        const match = intersectRouteSequences(left.linear, right.linear);
        if (!match) return null;
        const dim = left.linear.step.findIndex(step => step !== 0n);
        const index = dim < 0 ? 0 : Number((match[dim] - left.linear.start[dim]) / left.linear.step[dim]);
        return left.at(index * (left.linearRepeat || 1));
    }
    // Held and cycling counters describe long blocks without enumerating every key.
    const counters = sequence => {
        const fields = sequence.axes.filter(field => field.identity && field.key !== 'pathId');
        if (
            fields.some(
                field =>
                    typeof field.step !== 'bigint' || field.step < 0n || (field.key === 'mask' && field.step !== 0n)
            )
        )
            return null;
        const implicitRd = fields.some(field => field.key === 'rd') ? '' : sequence.at(0).rd || '0:0';
        return {
            count: sequence.count,
            at: sequence.at,
            fields,
            signature: JSON.stringify([implicitRd, fields.map(field => [field.key, field.domain])])
        };
    };
    const a = counters(left);
    const b = counters(right);
    if (a && b) return a.signature === b.signature ? intersectSrPolicySequences(a, b) : null;
    if (left.linear || right.linear) {
        const [linear, other] = left.linear ? [left, right] : [right, left];
        for (let i = 0; i < other.count; i++) {
            const row = other.at(i);
            const vector = linear.vector(row);
            if (
                vector &&
                intersectRouteSequences(linear.linear, {
                    signature: linear.linear.signature,
                    start: vector,
                    step: vector.map(() => 0n),
                    count: 1n
                })
            )
                return row;
        }
        return null;
    }
    const [small, big, smallConfig, bigConfig] =
        left.count <= right.count ? [left, right, leftConfig, rightConfig] : [right, left, rightConfig, leftConfig];
    const key = (config, row) => nlriSequence.getNlriRouteKey(config, row, { includePathId: false });
    const keys = new Set();
    for (let i = 0; i < small.count; i++) keys.add(key(smallConfig, small.at(i)));
    for (let i = 0; i < big.count; i++) {
        const row = big.at(i);
        if (keys.has(key(bigConfig, row))) return row;
    }
    return null;
}
function describeSrPolicyNlri({ distinguisher, color, endpoint }) {
    return `Distinguisher ${distinguisher} · Color ${color} · ${endpoint}`;
}
export function getRouteNlriPreview(config) {
    try {
        if (isLinkStateRoute(config)) return getLinkStatePreview(config, profileFor(config));
        const sequence = nlriSequence.buildNlriSequence(config);
        const columns = nlriSequence.getNlriFields(config).map(({ key, label }) => ({ key, label }));
        const rows = Array.from({ length: Math.min(6, sequence.count) }, (_, index) => sequence.at(index));
        const format = isSrPolicy(config)
            ? describeSrPolicyNlri
            : row => formatBgpRoutePrefix(row, config.addressFamily);
        const last = sequence.count <= rows.length ? rows[rows.length - 1] : sequence.at(sequence.count - 1);
        let range = `${format(rows[0])} → ${format(last)}`;
        if (isRangeIncrementIp(config)) range = `bit ${config.ipRangeStartBit ?? 112}–127 区间递增 · ${range}`;
        return { count: sequence.count, columns, rows, range };
    } catch (error) {
        return {
            count: 0,
            columns: [],
            rows: [],
            range: error.message,
            error: { field: error.field || 'count', message: error.message }
        };
    }
}
export function describeRouteRange(config) {
    if (isMdt(config) || isMvpn(config) || (!isSrPolicy(config) && hasNlriPatterns(config))) {
        try {
            const sequence = nlriSequence.buildNlriSequence(config);
            const prefixAt = index => formatBgpRoutePrefix(sequence.at(index), config.addressFamily);
            return `${prefixAt(0)} → ${prefixAt(sequence.count - 1)}`;
        } catch (error) {
            return error.message;
        }
    }
    if (isIpv4Route(config)) return describeIpv4RouteRange(config);
    try {
        if (isSrPolicy(config)) {
            const sequence = srPolicy.buildSrPolicySequence(config);
            return `${describeSrPolicyNlri(sequence.at(0))} → ${describeSrPolicyNlri(sequence.at(sequence.count - 1))}`;
        }
        const vpn = isVpnEvpnRoute(config);
        const range = vpn ? getVpnEvpnPrefixSequence(config) : routeSequences(config)[0];
        if (!range) return `${config.prefix}/${config.mask} · DQPN 按随机规则生成`;
        const span = `${range.format(range.start)} → ${range.format(range.start.map((value, index) => value + range.step[index] * (range.count - 1n)))}`;
        if (vpn && config.nlriRules?.some(rule => rule.type === 'rd' && rule.mode === 'random'))
            return `${span} · RD 按随机规则生成`;
        if (isRangeIncrementIp(config)) return `bit ${Number(config.ipRangeStartBit)}–127 区间递增 · ${span}`;
        return !isQp(config) && Number(config.ipStep ?? 1) > 1 ? `${span} · 步长 ${config.ipStep}` : span;
    } catch (error) {
        return error.message;
    }
}
export function describeRouteNlri(config) {
    if (isMdt(config) && !hasNlriPatterns(config)) return formatBgpRoutePrefix(config, config.addressFamily);
    if (isLinkStateRoute(config)) return describeLinkStateNlri(config);
    if (Object.keys(config.nlriPatterns || {}).length) {
        try {
            const first = nlriSequence.buildNlriSequence({ ...config, count: 1 }).at(0);
            return formatBgpRoutePrefix(first, config.addressFamily);
        } catch {
            return '';
        }
    }
    return isSrPolicy(config)
        ? `${config.distinguisher} · Color ${config.color} · ${config.endpoint}`
        : isVpnEvpnRoute(config)
          ? describeVpnEvpnRouteNlri(config)
          : isMvpn(config)
            ? `Type ${config.routeType}`
            : `${config.prefix}/${config.mask}`;
}
export function getRouteResultColumns(config, rules) {
    const column = (key, title, width = 140) => ({ key, dataIndex: key, title, width, ellipsis: true });
    const prefixColumn = {
        ...column('nlri', '前缀', isEvpnRoute(config) || isMvpn(config) ? 480 : 280),
        customRender: ({ record }) => formatBgpRoutePrefix(record, record.addressFamily ?? config.addressFamily)
    };
    if (isUnreachabilityFamily(config.addressFamily))
        return [
            { ...prefixColumn, width: isIpv6(config) ? 240 : 190 },
            {
                ...column('reporters', 'Reporter', 470),
                customRender: ({ record }) =>
                    record.reporters?.map(({ routerId, asn }) => `${routerId} · AS ${asn}`).join(' / ') || '—'
            },
            {
                ...column('reason', '不可达原因', 350),
                customRender: ({ record }) =>
                    record.reporters?.map(({ reason }) => formatUnreachabilityReason(reason)).join(' / ') || '—'
            },
            ...getAttributeResultColumns(
                config,
                rules?.filter(rule => rule.type !== 'addPath')
            )
        ];
    if (isLinkStateRoute(config))
        return [
            { ...column('nlri', 'NLRI', 480), customRender: ({ record }) => formatLinkStateSummary(record) },
            ...(Number(config.addressFamily) === AF.LINK_STATE_VPN ? [column('rd', 'RD')] : []),
            column('protocol', 'Protocol-ID'),
            column('identifier', 'Identifier', 190),
            {
                ...column('bgpLs', 'BGP-LS Attribute', 215),
                customRender: ({ record }) =>
                    record.bgpLs?.map(tlv => `${tlv.typeName || tlv.type} · ${tlv.display ?? tlv.value}`).join(' / ') ||
                    '—'
            },
            ...getAttributeResultColumns(config, rules)
        ];
    if (isVpnEvpnRoute(config)) {
        const primary = getVpnEvpnRouteResultColumns(config, prefixColumn);
        return [
            ...primary,
            ...getAttributeResultColumns(config, rules).filter(
                column =>
                    !primary.some(item => item.key === column.key) &&
                    !(isEvpnRoute(config) && ['label', 'label2', 'vni', 'vni2'].includes(column.key))
            )
        ];
    }
    if (isSrPolicy(config))
        return [
            prefixColumn,
            column('distinguisher', 'Distinguisher'),
            column('color', 'Color', 100),
            column('endpoint', 'Endpoint', 200),
            {
                ...column('segments', 'Segment List', 290),
                customRender: ({ record }) => record.segments?.join(' → ')
            },
            column('preference', 'Preference', 120),
            column('weight', 'Weight', 100),
            column('bindingSid', 'Binding SID', 200),
            ...getAttributeResultColumns(config, rules).filter(column => column.key !== 'srPolicy')
        ];
    if (isMdt(config))
        return [
            column('rd', 'RD'),
            column('originatingRouterIp', 'PE Address', 165),
            column('groupIp', 'MDT Group', 165),
            ...getAttributeResultColumns(config, rules)
        ];
    const primary = isMvpn(config)
        ? [
              ...(Number(config.routeType) === 4
                  ? [column('leafRouteKey', 'Leaf Route Key', 220)]
                  : [column('rd', 'RD')]),
              ...([1, 3, 4].includes(Number(config.routeType)) ? [column('originatingRouterIp', 'Orig Router')] : []),
              ...([2, 6, 7].includes(Number(config.routeType)) ? [column('sourceAs', 'Source AS')] : []),
              ...([3, 5, 6, 7].includes(Number(config.routeType))
                  ? [
                        column('sourceIp', Number(config.routeType) === 6 ? 'Source IP (C-RP)' : 'Source IP'),
                        column('groupIp', 'Group IP')
                    ]
                  : [])
          ]
        : [];
    return [prefixColumn, ...primary, ...getAttributeResultColumns(config, rules)];
}

// Older snapshots and imported routes may have no stored column layout.
function getStoredRowRuleTypes(record, defaults) {
    const nlriTypes = [];
    const hasValue = value => value !== null && value !== undefined;
    if (Number(record.pathId) > 0) nlriTypes.push('addPath');
    if (hasValue(record.dqpn)) nlriTypes.push('dqpn');
    if (hasValue(record.label)) nlriTypes.push('label');
    if (
        hasValue(record.mpNextHop) &&
        (Number(record.addressFamily) !== AF.IPV4_UNC || record.nlriEncoding === 'mpReach')
    )
        nlriTypes.push(isQp(record) ? 'bsid' : 'mpNextHop');
    const attributes = record.pathAttributes;
    if (Array.isArray(attributes))
        return [
            ...nlriTypes,
            ...attributes.map(attribute => (attribute.type === 'rt' ? 'extendedCommunities' : attribute.type))
        ];
    const extra = registry.attributes.filter(entry => {
        if (entry.section === 'nlri' || !entry.resultColumn || defaults.includes(entry.type)) return false;
        const value = record[entry.resultColumn.key];
        return Array.isArray(value) ? value.length > 0 : hasValue(value) && value !== '';
    });
    return [...defaults, ...nlriTypes.filter(type => !defaults.includes(type)), ...extra.map(entry => entry.type)];
}

export function getGeneratedRouteColumns({ addressFamily, routeType }, groups, rows, total) {
    const view = { addressFamily, routeType };
    const snapshots = groups.filter(
        group =>
            Number(group.addressFamily) === addressFamily &&
            group.routeCount > 0 &&
            group.resultColumns &&
            (!isMvpn(view) || Number(group.resultColumns.routeType) === routeType)
    );
    const layouts = snapshots.map(group => group.resultColumns.rules);
    if (!total || snapshots.reduce((count, group) => count + Number(group.routeCount), 0) < total) {
        const config = createRouteGroup(profileFor(view), '', routeType === undefined ? {} : { routeType }).config;
        if (!total) return getRouteResultColumns(config);
        const defaults = getRouteTreeRules(config)
            .filter(rule => isRouteRuleVisible(rule, config))
            .map(rule => rule.type);
        for (const row of rows) layouts.push(getStoredRowRuleTypes(row, defaults));
    }
    // Match repeated attributes by occurrence across groups, retaining their order within a group.
    const rules = [];
    const maximum = new Map();
    for (const layout of layouts) {
        const occurrences = new Map();
        for (const type of layout) {
            const count = (occurrences.get(type) || 0) + 1;
            occurrences.set(type, count);
            if (count <= (maximum.get(type) || 0)) continue;
            rules.push({ type });
            maximum.set(type, count);
        }
    }
    return getRouteResultColumns(view, rules);
}
