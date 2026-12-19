import ipaddr from 'ipaddr.js';
import registry from '../../../shared/bgpAttributes.json';
import asPath from '../../../shared/bgpAsPath.js';
import nlriSequence from '../../../shared/bgpNlriSequence.js';
import extendedCommunity from '../../../shared/bgpExtendedCommunities.js';
import communityParser from '../../../shared/bgpCommunityParser.js';
import communityRules from '../../../shared/bgpCommunityRules.js';
import routeDistinguisher from '../../../shared/bgpRouteDistinguisher.js';
import routerIdentifiers from '../../../shared/bgpRouterIdentifiers.js';
import attributeConditions from '../../../shared/bgpAttributeConditions.js';
import evpnSrv6 from '../../../shared/bgpEvpnSrv6.js';
import srPolicy from '../../../shared/bgpSrPolicy.js';
import { normalizeSrPolicyEditorConfig } from './bgpSrPolicyTree';
import { BGP_ADDR_FAMILY, isUnreachabilityFamily } from '../../const/bgpConst';

const { normalizeExtendedCommunities } = extendedCommunity;
const { normalizeStandardCommunities, getCommunityGenerator, formatGeneratedCommunity, communityInput } =
    communityRules;
const { normalizeRouterId, normalizeClusterList, normalizeAggregator } = routerIdentifiers;
const { normalizeRouteDistinguisher, parseRouteDistinguisher } = routeDistinguisher;
const { matchesCondition, isAttributeApplicable, isAttributeRequired } = attributeConditions;
const { isEvpnPerEsTemplate: isEvpnPerEs, normalizeEvpnSrv6Parameters, validateEvpnSrv6Sid } = evpnSrv6;

const communityPriority = { NO_EXPORT: 1, NO_ADVERTISE: 2, NO_EXPORT_SUBCONFED: 3, BLACKHOLE: 4, GRACEFUL_SHUTDOWN: 5 };
const wellKnown = communityParser
    .getWellKnownCommunities()
    .sort((a, b) => (communityPriority[a.name] ?? 6) - (communityPriority[b.name] ?? 6));
const communityNames = new Map(wellKnown.map(({ formatted, name }) => [formatted, name]));
export const WELL_KNOWN_COMMUNITY_OPTIONS = wellKnown.map(({ name, formatted }) => ({
    label: `${name} · ${formatted}`,
    value: name
}));
const communityFormats = wellKnown.map(({ name, description, formatted }) => ({
    label: '公认团体',
    syntax: name,
    help: description,
    examples: [formatted]
}));
export const ATTRIBUTE_CATALOG = registry.attributes.map(entry =>
    entry.type === 'communities' ? { ...entry, entryFormats: [...entry.entryFormats, ...communityFormats] } : entry
);
export const ATTRIBUTE_MODES = registry.modes;
const clone = value => JSON.parse(JSON.stringify(value));
const definitionFor = type => ATTRIBUTE_CATALOG.find(entry => entry.type === type);
const asPathDefinition = definitionFor('asPath');
const segmentTypes = asPathDefinition.fields.common.find(field => field.key === 'segmentType').options;
const hasPathSegments = rule => rule?.type === 'asPath' && rule.segments !== undefined;
function asPathSegmentType({ segmentType = asPathDefinition.default.segmentType }) {
    const type = typeof segmentType === 'string' ? Number(segmentType) : segmentType;
    return segmentTypes.find(option => option.value === type);
}
function describeAsPath(rule, value) {
    const type = asPathSegmentType(rule);
    return type && type.value !== asPathDefinition.default.segmentType ? `${type.label} · ${value}` : value;
}
const typedRouteTargets = value =>
    String(value ?? '')
        .trim()
        .split(/\s+/)
        .filter(Boolean)
        .map(value => `rt:${value}`)
        .join(' ');
let sequence = 0;

export function createAttributeRule(type, addressFamily, config = {}) {
    const definition = definitionFor(type);
    if (!definition) throw new Error(`不支持的属性：${type}`);
    return {
        id: `attr-${Date.now().toString(36)}-${++sequence}`,
        type,
        ...clone(definition.default),
        ...clone(definition.familyDefaults?.[Number(addressFamily)] || {}),
        ...Object.assign(
            {},
            ...(definition.contextDefaults || [])
                .filter(entry => matchesCondition(entry.when, { ...config, addressFamily }))
                .map(entry => clone(entry.value))
        )
    };
}
export function isAttributeRuleApplicable(rule, config) {
    return isAttributeApplicable(definitionFor(rule.type) || {}, config);
}
export const isAttributeRuleRequired = (rule, config) => isAttributeRequired(definitionFor(rule.type) || {}, config);
export function isMpNlriEncoding(config) {
    return Number(config.addressFamily) !== BGP_ADDR_FAMILY.IPV4_UNC || config.nlriEncoding === 'mpReach';
}
export function isRouteRuleVisible(rule, config) {
    const definition = definitionFor(rule.type) || {};
    if (
        rule.type === 'srPolicy' &&
        [BGP_ADDR_FAMILY.LINK_STATE, BGP_ADDR_FAMILY.LINK_STATE_VPN].includes(Number(config.addressFamily)) &&
        Number(config.routeType) === 5
    )
        return false;
    return isAttributeApplicable(definition, config) && (!definition.requiresMpReach || isMpNlriEncoding(config));
}
export const getRuleSection = rule => definitionFor(rule?.type)?.section || 'attributes';
export function getRuleEditorSection(rule, config) {
    const definition = definitionFor(rule.type);
    if (definition?.editorSection) return definition.editorSection;
    // EVPN service SIDs use Prefix-SID. IMET puts its label/VNI in PMSI Tunnel.
    if (['srv6L2', 'srv6L3'].includes(rule.type)) return 'attributes';
    if (
        Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
        Number(config.routeType) === 3 &&
        ['label', 'vni'].includes(rule.type)
    )
        return 'attributes';
    return definition?.section || 'attributes';
}
export const getRouteTreeRules = config => [...(config.nlriRules || []), ...(config.attributeRules || [])];
function getDefaultRules(addressFamily, section) {
    return ATTRIBUTE_CATALOG.filter(
        entry =>
            getRuleSection(entry) === section &&
            entry.defaultNode &&
            (section === 'nlri' || isAttributeRuleApplicable(entry, { addressFamily }))
    ).map(entry => createAttributeRule(entry.type, addressFamily));
}
export const getDefaultAttributeRules = addressFamily => getDefaultRules(addressFamily, 'attributes');
export const getDefaultNlriRules = addressFamily => getDefaultRules(addressFamily, 'nlri');
export function normalizeAttributeRules(rules) {
    const ids = new Set();
    return (Array.isArray(rules) ? rules : [])
        .filter(rule => rule && typeof rule === 'object' && rule.enabled !== false)
        .map(rule => {
            const result = { ...rule };
            delete result.enabled;
            if (result.type === 'rt') {
                result.type = 'extendedCommunities';
                result.subtype = 'rt';
                if (result.mode === 'fixed' || !result.mode) result.value = typedRouteTargets(result.value);
                if (result.mode === 'list') result.values = (result.values || []).map(typedRouteTargets);
            }
            const definition = definitionFor(result.type);
            if (result.type === 'srPolicy') result.value = normalizeSrPolicyEditorConfig(result.value);
            if (result.type === 'asPath') {
                result.prependLocalAs = result.prependLocalAs !== false;
                if (Array.isArray(result.segments)) {
                    result.segments = result.segments.map(segment =>
                        segment && typeof segment === 'object' && !Array.isArray(segment)
                            ? {
                                  ...segment,
                                  mode: segment.mode || 'fixed',
                                  segmentType: asPathSegmentType(segment)?.value ?? segment.segmentType
                              }
                            : segment
                    );
                } else result.segmentType = asPathSegmentType(result)?.value ?? result.segmentType;
            }
            if (definition?.valueCountValidation && result.valueCount === undefined)
                result.valueCount = definition.default.valueCount;
            if (!result.id || ids.has(result.id)) result.id = `attr-${Date.now().toString(36)}-${++sequence}`;
            ids.add(result.id);
            return result;
        });
}
export function normalizeRouteRuleSections(config) {
    const attributeRules = (config.attributeRules || []).filter(rule => getRuleSection(rule) === 'attributes');
    const nlriRules = (config.nlriRules || []).filter(rule => getRuleSection(rule) === 'nlri');
    return normalizeAddPathConfig({ ...config, attributeRules, nlriRules });
}
export function normalizeAddPathConfig(config) {
    const old = config.nlriRules?.find(
        rule =>
            rule.type === 'addPath' && rule.count !== undefined && rule.start === undefined && rule.value === undefined
    );
    if (!old) return config;
    const { count, ...rule } = old;
    const pathId = { ...definitionFor('addPath').default, ...rule, mode: 'increment', start: 0, step: 1, cycle: count };
    return {
        ...config,
        nlriPatterns: { ...config.nlriPatterns, prefix: { repeat: count, ...config.nlriPatterns?.prefix } },
        nlriRules: config.nlriRules.map(entry => (entry === old ? pathId : entry))
    };
}
export function getAttributeRuleFields(rule, config = {}) {
    const fields = definitionFor(rule?.type)?.fields;
    if (!fields) return [];
    return [...(fields[rule.mode] || []), ...(fields.common || [])].map(field => {
        const result = { ...field };
        if (['srv6L2', 'srv6L3'].includes(rule.type) && field.key === 'endpointBehavior')
            result.options = field.options.filter(option => {
                try {
                    normalizeEvpnSrv6Parameters(
                        { type: rule.type, ...definitionFor(rule.type).default, endpointBehavior: option.value },
                        config
                    );
                    return true;
                } catch (_error) {
                    return false;
                }
            });
        return result;
    });
}
export function getRuleModeLabel(rule) {
    if (hasPathSegments(rule)) return `${rule.segments?.length || 0} 段`;
    return ATTRIBUTE_MODES.find(mode => mode.value === rule?.mode)?.label || definitionFor(rule?.type)?.label || '';
}
const pathValue = (object, path) => path.split('.').reduce((value, key) => value?.[key], object);
export function getRuleModeHelp(rule, config = {}) {
    const definition = definitionFor(rule?.type);
    const template =
        definition?.modeHelp?.[rule?.mode] ||
        ATTRIBUTE_MODES.find(mode => mode.value === rule?.mode)?.help ||
        definition?.description ||
        '';
    return template.replace(/\{([\w.]+)\}/g, (_match, path) =>
        String(
            pathValue(config, path) ??
                pathValue(rule, path) ??
                pathValue(definition?.default || {}, path) ??
                definition?.default?.value ??
                ''
        )
    );
}
export function describeAttributeRule(rule) {
    if (hasPathSegments(rule)) return previewAttributeRule(rule);
    const definition = definitionFor(rule.type);
    if (definition?.valueCountValidation) rule = communityEditorValues(rule);
    const template =
        definition?.summary?.[rule.mode] || definition?.summary?.default || registry.summary[rule.mode] || '';
    const summary = template.replace(/\{([\w.]+)\}/g, (_match, path) => String(pathValue(rule, path) ?? ''));
    if (rule.type === 'asPath') return describeAsPath(rule, summary);
    return definition?.valueCountValidation && ['increment', 'random'].includes(rule.mode)
        ? `${summary} · 每路由 ${rule.valueCount ?? definition.default.valueCount} 个值`
        : summary;
}

export function communityEditorValues(rule) {
    const defaults = definitionFor(rule.type).default;
    return {
        ...rule,
        startEntry: communityInput(rule, 'start', defaults),
        minEntry: communityInput(rule, 'min', defaults),
        maxEntry: communityInput(rule, 'max', defaults)
    };
}
export function previewColorFlags(value) {
    const labels = new Set();
    for (const entry of value.split(/\s+/u)) {
        if (!entry.startsWith('color:') && !entry.startsWith('hex:030b')) continue;
        const { flags, colorOnly } = communityParser.parseExtendedCommunity(
            extendedCommunity.extendedCommunityHex(entry)
        ).fields;
        labels.add(`CO Flag = ${colorOnly} · Flags = 0x${flags.toString(16).padStart(4, '0')}`);
    }
    return [...labels];
}
export function previewCommunityLabels(type, value) {
    if (type === 'extendedCommunities') return previewColorFlags(value);
    if (type !== 'communities') return [];
    const names = new Set(
        value
            .split(/\s+/u)
            .map(entry => communityNames.get(entry))
            .filter(Boolean)
    );
    return names.size ? [[...names].join(' · ')] : [];
}
export function getGeneratedRouteCount(config) {
    const count = Number(config.count);
    return Number.isSafeInteger(count) && count >= 0 ? count : 0;
}
function formatAttributeValue(type, value) {
    if (type === 'srPolicy') return value?.segments?.join(' → ') || '—';
    if (type === 'aggregator' && value) return `AS ${value.as} · ${value.ip}`;
    if (type === 'atomicAggregate' && value === true) return '已携带';
    return Array.isArray(value) ? value.join(' ') : value;
}
export function getAttributeResultColumns(
    config,
    rules = getRouteTreeRules(config).filter(rule => isRouteRuleVisible(rule, config))
) {
    const entries = rules
        .map(rule => ({ rule, column: definitionFor(rule.type)?.resultColumn }))
        .filter(entry => entry.column);
    const seenTypes = new Map();
    return entries.map(({ rule, column }) => {
        const ordinal = seenTypes.get(rule.type) || 0;
        seenTypes.set(rule.type, ordinal + 1);
        const repeated = entries.filter(entry => entry.rule.type === rule.type).length > 1;
        return {
            ...column,
            title: repeated ? `${column.title} #${ordinal + 1}` : column.title,
            key: repeated ? `${column.key}:${ordinal}` : column.key,
            dataIndex: column.key,
            ellipsis: true,
            customRender: ({ text, record }) => {
                if (['srv6L2', 'srv6L3'].includes(rule.type))
                    text = record?.srv6Services?.find(
                        entry => entry.serviceType === (rule.type === 'srv6L2' ? 'l2' : 'l3')
                    )?.sid;
                if (getRuleSection(rule) === 'attributes' && Array.isArray(record?.pathAttributes)) {
                    const instances = record.pathAttributes.filter(
                        item => item.type === rule.type || (rule.type === 'extendedCommunities' && item.type === 'rt')
                    );
                    const instance = (rule.id && instances.find(item => item.ruleId === rule.id)) || instances[ordinal];
                    text = instance?.type === 'rt' ? typedRouteTargets(instance.value) : instance?.value;
                    if (hasPathSegments(instance))
                        return text || asPath.formatAsPath(instance.segments) || '空 AS 路径';
                    if (instance?.type === 'asPath' && text) return describeAsPath(instance, text);
                }
                if (rule.type === 'extendedCommunities' && (text === undefined || text?.length === 0) && record?.rt) {
                    text = typedRouteTargets(record.rt);
                }
                if (text === null || text === undefined || text === '') return '—';
                const option = column.options?.find(item => String(item.value) === String(text));
                const value = formatAttributeValue(rule.type, text);
                return option?.label ?? (value === '' ? '—' : value);
            }
        };
    });
}
export function compileRouteRulePayload(config, group = {}) {
    const withoutToggle = rule => {
        const result = { ...rule };
        delete result.enabled;
        return result;
    };
    return clone({
        ...Object.fromEntries(Object.keys(registry.route.defaults).map(key => [key, config[key]])),
        ...(group.id ? { groupId: group.id, groupName: group.name } : {}),
        ...(config.nlriPatterns ? { nlriPatterns: config.nlriPatterns } : {}),
        ...(config.nlriSeed !== undefined ? { nlriSeed: config.nlriSeed } : {}),
        ...(config.rd !== undefined ? { rd: config.rd } : {}),
        nlriRules: (config.nlriRules || []).filter(rule => isRouteRuleVisible(rule, config)).map(withoutToggle),
        attributeRules: (config.attributeRules || [])
            .filter(rule => isRouteRuleVisible(rule, config))
            .map(withoutToggle)
    });
}

function integer(value, min, max) {
    const number = Number(value);
    if (
        value === '' ||
        value === undefined ||
        value === null ||
        !Number.isSafeInteger(number) ||
        number < min ||
        number > max
    )
        throw new Error(`数值范围为 ${min}–${max}`);
    return number;
}
function ipv4Number(value) {
    const parts = String(value).split('.');
    if (parts.length !== 4 || parts.some(part => !/^\d+$/.test(part) || Number(part) > 255))
        throw new Error('IPv4 地址无效');
    return parts.reduce((number, part) => number * 256 + Number(part), 0);
}
function ipv4String(value) {
    integer(value, 0, 0xffffffff);
    return [24, 16, 8, 0].map(shift => Math.floor(value / 2 ** shift) % 256).join('.');
}
function ipv6Number(value) {
    const address = ipaddr.parse(String(value));
    if (address.kind() !== 'ipv6') throw new Error('SID 必须是 IPv6 地址');
    return address.toByteArray().reduce((number, byte) => (number << 8n) + BigInt(byte), 0n);
}
function ipv6String(value) {
    if (value < 0n || value >= 1n << 128n) throw new Error('SID 超出 IPv6 地址范围');
    return ipaddr
        .fromByteArray(Array.from({ length: 16 }, (_, index) => Number((value >> BigInt((15 - index) * 8)) & 255n)))
        .toString();
}
function ipNumber(value) {
    return String(value).includes(':')
        ? { bits: 128, number: ipv6Number(value) }
        : { bits: 32, number: BigInt(ipv4Number(value)) };
}
function ipString(number, bits) {
    if (number < 0n || number >= 1n << BigInt(bits)) throw new Error('下一跳超出地址范围');
    return bits === 128 ? ipv6String(number) : ipv4String(Number(number));
}
function boundsFor(rule, definition) {
    return [definition.validation?.min ?? 0, definition.validation?.max ?? 0xffffffff];
}
function checkValue(rule, value, definition, config = {}) {
    const kind = definition.valueType;
    if (kind === 'atomicAggregate') return true;
    if (kind === 'aggregator') return normalizeAggregator(rule);
    if (kind === 'originatorId') return normalizeRouterId(value);
    if (kind === 'clusterList') return normalizeClusterList(value);
    if (kind === 'srPolicy') return srPolicy.normalizeSrPolicyPath(value || {});
    if (kind === 'rd') {
        const rd = normalizeRouteDistinguisher(value);
        if (
            Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
            (Number(config.routeType) === 4 || isEvpnPerEs(config)) &&
            parseRouteDistinguisher(rd).type !== 1
        )
            throw new Error('当前 EVPN 路由的 RD 必须使用 IPv4 管理员');
        if (
            Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
            isEvpnPerEs(config) &&
            parseRouteDistinguisher(rd).assigned === 0
        )
            throw new Error('EVPN per-ES 路由的 RD 数值必须为非零值');
        return rd;
    }
    if (kind === 'extendedCommunity') return normalizeExtendedCommunities(value);
    if (kind === 'ipv4') return ipv4String(ipv4Number(value));
    if (kind === 'ipAddress') {
        const address = ipNumber(value);
        if (rule.type === 'mpNextHop' && isUnreachabilityFamily(config.addressFamily)) {
            const ipv6 = Number(config.addressFamily) === BGP_ADDR_FAMILY.IPV6_UNREACHABILITY;
            if (address.bits !== (ipv6 ? 128 : 32)) throw new Error(`不可达路由需要 IPv${ipv6 ? 6 : 4} MP Next Hop`);
        }
        if (
            rule.type === 'mpNextHop' &&
            [BGP_ADDR_FAMILY.IPV4_MULTICAST, BGP_ADDR_FAMILY.IPV4_MDT].includes(Number(config.addressFamily)) &&
            address.bits !== 32
        )
            throw new Error('IPv4 组播路由需要 IPv4 MP Next Hop');
        if (
            rule.type === 'mpNextHop' &&
            config.encapsulationType === 'srv6' &&
            Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
            address.bits !== 128
        )
            throw new Error('EVPN SRv6 的 MP Next Hop 必须为 IPv6 地址');
        return ipString(address.number, address.bits);
    }
    if (kind === 'srv6' || kind === 'ipv6') {
        const sid = ipv6String(ipv6Number(value));
        if (['srv6L2', 'srv6L3'].includes(rule.type))
            validateEvpnSrv6Sid(sid, normalizeEvpnSrv6Parameters(rule, config), config);
        return sid;
    }
    if (kind === 'asPath') {
        if (!asPathSegmentType(rule)) throw new Error('AS Path 段类型必须为 1–4');
        const parts = String(value ?? '')
            .trim()
            .split(/\s+/)
            .filter(Boolean);
        if (parts.length > definition.validation.maxLength) throw new Error('路径长度范围为 1–255');
        parts.forEach(part => integer(part, ...boundsFor(rule, definition)));
        return parts.join(' ');
    }
    if (kind === 'community') return normalizeStandardCommunities(value);
    if (kind === 'raw') {
        const hex = String(value ?? '');
        if (/[^\da-f\s]/i.test(hex) || hex.replace(/\s/g, '').length % 2) throw new Error('请输入完整的十六进制字节');
        if (rule.typeCode !== '' && rule.typeCode !== undefined && rule.typeCode !== null) {
            integer(rule.typeCode, 1, 255);
            integer(rule.flags, 0, 255);
        }
        return value;
    }
    if (
        Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
        isEvpnPerEs(config) &&
        ['label', 'vni'].includes(rule.type) &&
        Number(value) !== 0
    )
        throw new Error('EVPN per-ES 的 Label / VNI 必须为 0');
    return integer(value, ...boundsFor(rule, definition));
}

function previewAsPathSegment(rule, index) {
    const definition = asPathDefinition;
    const bounds = boundsFor(rule, definition);
    let value;
    if (rule.mode === 'fixed') value = rule.value;
    else if (rule.mode === 'list') {
        if (!Array.isArray(rule.values) || !rule.values.length) throw new Error('值列表为空');
        value = rule.values[index % rule.values.length];
    } else if (rule.mode === 'increment') {
        value =
            integer(rule.start, ...bounds) +
            index * integer(rule.step ?? definition.default.step, -0xffffffff, 0xffffffff);
    } else if (rule.mode === 'random') {
        const sample = [0.15, 0.52, 0.91][index % 3];
        const min = integer(rule.min, ...bounds);
        const max = integer(rule.max, min, bounds[1]);
        const minLength = integer(rule.minLength ?? definition.default.minLength, 1, definition.validation.maxLength);
        const maxLength = integer(rule.maxLength ?? minLength, minLength, definition.validation.maxLength);
        const length = minLength + Math.floor(sample * (maxLength - minLength + 1));
        value = Array.from(
            { length },
            (_, offset) => min + Math.floor(((sample + offset * 0.31) % 1) * (max - min + 1))
        ).join(' ');
    } else throw new Error('不支持的节点生成方式');
    return checkValue(rule, value, definition);
}

// Stable preview samples. The worker independently generates the actual route values.
export function previewAttributeRule(rule, index = 0, config = {}, throwErrors = false) {
    try {
        const definition = definitionFor(rule.type);
        if (!definition) throw new Error('不支持的属性类型');
        if (hasPathSegments(rule)) {
            const segments = asPath.mapAsPathSegments(rule.segments, segment => {
                const value = previewAsPathSegment(segment, index);
                if (!value) return null;
                return { type: asPathSegmentType(segment).value, asNumbers: value.split(' ').map(Number) };
            });
            return asPath.formatAsPath(segments.filter(Boolean)) || '空 AS 路径';
        }
        if (rule.type === 'asPath') {
            const value = previewAsPathSegment(rule, index);
            return value ? describeAsPath(rule, value) : '空值';
        }
        if (nlriSequence.isNlriSequenceRule(rule.type)) {
            const count = Math.max(index + 1, getGeneratedRouteCount(config));
            const field = nlriSequence.compileNlriRule(rule, config, count);
            return String(checkValue(rule, field.at(index), definition, config));
        }
        if (rule.mode === 'auto') {
            if (definition.autoValueKey)
                return String(
                    checkValue(
                        rule,
                        config[definition.autoValueKey] ?? rule.value ?? definition.default.value,
                        definition
                    )
                );
            return getRuleModeHelp(rule, config);
        }
        const sample = [0.15, 0.52, 0.91][index % 3];
        const random = (min, max) => {
            min = integer(min, ...boundsFor(rule, definition));
            max = integer(max, min, boundsFor(rule, definition)[1]);
            return min + Math.floor(sample * (max - min + 1));
        };
        let value;
        if (rule.mode === 'list') {
            if (!rule.values?.length) throw new Error('值列表为空');
            value = rule.values[index % rule.values.length];
        } else if (rule.mode === 'fixed') value = rule.value;
        else if (definition.valueCountValidation) {
            const valueCount = integer(
                rule.valueCount === undefined ? definition.default.valueCount : rule.valueCount,
                definition.valueCountValidation.min,
                definition.valueCountValidation.max
            );
            if (!Number.isSafeInteger(getGeneratedRouteCount(config) * valueCount))
                throw new Error('生成属性值总数超出安全整数范围');
            const generator = getCommunityGenerator(rule, definition.default);
            const bounds = [0, generator.max];
            const start = rule.mode === 'increment' ? BigInt(integer(generator.start, ...bounds)) : null;
            const step = rule.mode === 'increment' ? BigInt(integer(rule.step, -0xffffffff, 0xffffffff)) : null;
            const min = rule.mode === 'random' ? integer(generator.start, ...bounds) : null;
            const max = rule.mode === 'random' ? integer(generator.end, min, bounds[1]) : null;
            value = Array.from({ length: valueCount }, (_, offset) => {
                const valueIndex = index * valueCount + offset;
                if (!Number.isSafeInteger(valueIndex)) throw new Error('生成属性值索引超出安全整数范围');
                const number =
                    rule.mode === 'increment'
                        ? Number(start + BigInt(valueIndex) * step)
                        : min + Math.floor([0.15, 0.52, 0.91][valueIndex % 3] * (max - min + 1));
                integer(number, ...bounds);
                return formatGeneratedCommunity(generator.prefix, number);
            });
        } else if (definition.valueType === 'ipAddress' || definition.valueType === 'ipv6') {
            const start = ipNumber(rule.mode === 'increment' ? rule.start : rule.min);
            let number;
            if (rule.mode === 'increment') {
                const step = BigInt(integer(rule.step, -Number.MAX_SAFE_INTEGER, Number.MAX_SAFE_INTEGER));
                number = start.number + BigInt(index) * step;
            } else {
                const end = ipNumber(rule.max);
                if (start.bits !== end.bits) throw new Error('随机范围的两个地址必须属于同一地址族');
                if (end.number < start.number) throw new Error('随机最大地址不能小于最小地址');
                number = start.number + ((end.number - start.number + 1n) * BigInt([15, 52, 91][index % 3])) / 100n;
            }
            value = ipString(number, start.bits);
        } else if (definition.valueType === 'srv6') {
            const step = BigInt(rule.step);
            if (step < 0n || (step === 0n && !['srv6L2', 'srv6L3'].includes(rule.type)))
                throw new Error('SID 步长必须为正整数；EVPN 允许 0 表示固定 SID');
            value = ipv6String(ipv6Number(rule.start) + BigInt(index) * step);
        } else {
            const ip = definition.valueType === 'ipv4';
            const number =
                rule.mode === 'increment'
                    ? (ip ? ipv4Number(rule.start) : integer(rule.start, ...boundsFor(rule, definition))) +
                      index * integer(rule.step, -0xffffffff, 0xffffffff)
                    : random(ip ? ipv4Number(rule.min) : rule.min, ip ? ipv4Number(rule.max) : rule.max);
            value = ip ? ipv4String(number) : number;
        }
        value = checkValue(rule, value, definition, config);
        const option = definition.fields?.fixed
            ?.find(field => field.key === 'value')
            ?.options?.find(item => String(item.value) === String(value));
        return option?.label ?? (String(formatAttributeValue(rule.type, value) ?? '') || '空值');
    } catch (error) {
        if (throwErrors) throw error;
        return error.message;
    }
}

export function getAttributeRuleError(rule, config = {}) {
    try {
        if (hasPathSegments(rule)) {
            asPath.mapAsPathSegments(rule.segments, segment => {
                const error = getAttributeRuleError(segment, config);
                if (error) throw error;
            });
            return null;
        }
        const definition = definitionFor(rule.type);
        const oldPathCount = rule.type === 'addPath' && rule.count !== undefined && rule.value === undefined;
        if (!definition || (!oldPathCount && definition.modes.length && !definition.modes.includes(rule.mode)))
            throw new Error('不支持的节点生成方式');
        if (
            rule.type === 'rd' &&
            Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
            isEvpnPerEs(config) &&
            rule.mode === 'random' &&
            Number(rule.min) < 1
        )
            throw new Error('EVPN per-ES 路由的 RD 随机范围不能包含 0');
        if (
            Number(config.addressFamily) === BGP_ADDR_FAMILY.L2VPN_EVPN &&
            isEvpnPerEs(config) &&
            ['label', 'vni'].includes(rule.type) &&
            rule.mode === 'random' &&
            (Number(rule.min) !== 0 || Number(rule.max) !== 0)
        )
            throw new Error('EVPN per-ES 的 Label / VNI 随机范围必须为 0–0');
        if (rule.mode === 'list') (rule.values || []).forEach(value => checkValue(rule, value, definition, config));
        if (['srv6L2', 'srv6L3'].includes(rule.type) && rule.mode === 'increment') {
            const parameters = normalizeEvpnSrv6Parameters(rule, config);
            const structure = parameters.srv6SidStructure;
            const tail = 128 - structure.locatorBlockLength - structure.locatorNodeLength - structure.functionLength;
            if (BigInt(rule.step) % (1n << BigInt(tail)))
                throw new Error('SID 步长必须保持 Locator 和 Function 之后的位为 0');
        }
        previewAttributeRule(rule, 0, config, true);
        const last = Math.max(0, getGeneratedRouteCount(config) - 1);
        previewAttributeRule(rule, last, config, true);
        return null;
    } catch (error) {
        return error;
    }
}

export function validateAttributeRule(rule, config = {}) {
    return getAttributeRuleError(rule, config)?.message || '';
}
