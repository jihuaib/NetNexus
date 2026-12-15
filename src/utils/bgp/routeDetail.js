import registry from '../../../shared/bgpAttributes.json';
import extendedCommunity from '../../../shared/bgpExtendedCommunities.js';
import { BGP_ADDR_FAMILY } from '../../const/bgpConst';
import {
    addDetailItem,
    createDetailCard,
    formatReadableNextHop,
    getRouteSupplementalCards,
    readableAttributeCards
} from '../bmp/routeDetail';

const definitions = new Map(registry.attributes.map(entry => [entry.type, entry]));
const codes = {
    origin: 1,
    asPath: 2,
    nextHop: 3,
    med: 4,
    localPref: 5,
    atomicAggregate: 6,
    aggregator: 7,
    communities: 8,
    originatorId: 9,
    clusterList: 10,
    extendedCommunities: 16
};

const present = value => value !== undefined && value !== null && value !== '';
const words = value =>
    Array.isArray(value)
        ? value
        : String(value ?? '')
              .trim()
              .split(/\s+/u)
              .filter(Boolean);
const isQp = route => [BGP_ADDR_FAMILY.IPV4_QP, BGP_ADDR_FAMILY.IPV6_QP].includes(Number(route.addressFamily));

function legacyEntries(route) {
    const entries = Object.keys(codes)
        .filter(type => {
            const value = route[type];
            if (type === 'asPath') return typeof value === 'string';
            if (type === 'nextHop' && isQp(route)) return false;
            if (Array.isArray(value)) return value.length > 0;
            return present(value) && value !== false;
        })
        .map(type => ({ type, value: route[type] }));
    if (route.rt) entries.push({ type: 'rt', value: route.rt });
    if (route.customAttr) entries.push({ type: 'custom', value: route.customAttr });
    if (route.srv6Sid)
        entries.push({
            type: 'srv6',
            value: route.srv6Sid,
            srv6EndpointBehavior: route.srv6EndpointBehavior,
            srv6SidStructure: route.srv6SidStructure
        });
    for (const service of route.srv6Services || []) {
        entries.push({
            type: service.serviceType === 'l2' ? 'srv6L2' : 'srv6L3',
            value: service.sid,
            srv6EndpointBehavior: service.endpointBehavior,
            srv6SidStructure: service.sidStructure
        });
    }
    if (route.segments?.length) entries.push({ type: 'srPolicy', value: route });
    return entries;
}

function customCards(entry, index, route) {
    const decoded = route.decodedCustomAttributes?.[entry.value];
    if (!Array.isArray(decoded) || !decoded.length) {
        const group = createDetailCard(`custom-${index}`, definitions.get('custom').label);
        group.raw = entry.value;
        return [group];
    }
    return decoded.flatMap((attribute, offset) => {
        const key = `custom-${index}-${offset}`;
        const groups =
            attribute.valid === false
                ? [
                      createDetailCard(
                          key,
                          attribute.typeCode === undefined
                              ? '自定义属性片段'
                              : `自定义属性（类型 ${attribute.typeCode}）`
                      )
                  ]
                : readableAttributeCards(attribute, key);
        const group = groups[0];
        addDetailItem(group, '类型码', attribute.typeCode);
        if (attribute.flags !== undefined)
            addDetailItem(group, 'Flags', `0x${attribute.flags.toString(16).padStart(2, '0')}`, 'code');
        addDetailItem(group, '解析说明', attribute.errors);
        group.raw = attribute.encodedHex;
        return groups;
    });
}

function attributeCards(entry, index, route) {
    const { type, value } = entry;
    if (type === 'custom') return customCards(entry, index, route);
    if (type === 'bgpLs') {
        const group = createDetailCard(`bgp-ls-${index}`, 'BGP-LS Attribute (29)');
        for (const tlv of route.bgpLs || value || []) {
            const label = tlv.typeName ? `${tlv.typeName} (${tlv.type})` : `TLV ${tlv.type}`;
            const msds = tlv.msds?.map(msd => `${msd.typeName} (${msd.type}) · ${msd.value}`);
            addDetailItem(group, label, msds ?? tlv.display ?? `0x${tlv.value}`, 'code');
            addDetailItem(group, '解析说明', tlv.error || tlv.warning);
        }
        return [group];
    }
    if (type === 'srPolicy') {
        const group = createDetailCard(`sr-policy-${index}`, 'SR Policy 候选路径');
        const sidFormat = sid => (/^\d+$/.test(String(sid)) ? 'MPLS Label' : 'SRv6 SID');
        addDetailItem(group, 'Preference', value.preference);
        addDetailItem(group, `Binding SID（${sidFormat(value.bindingSid)}）`, value.bindingSid, 'code');
        addDetailItem(group, 'Weight', value.weight);
        addDetailItem(group, `Segment List（${sidFormat(value.segments?.[0])}）`, value.segments);
        return [group];
    }
    let descriptor;
    if (type === 'rt' || type === 'extendedCommunities') {
        const extCommunities = words(value).map(token => {
            if (typeof token !== 'string') return token;
            if (type === 'rt') return `RT ${token}`;
            try {
                return extendedCommunity.extendedCommunityHex(token);
            } catch (_error) {
                return token;
            }
        });
        return readableAttributeCards({ typeCode: 16, extCommunities }, index);
    }
    if (['srv6', 'srv6L2', 'srv6L3'].includes(type)) {
        const behavior = entry.srv6EndpointBehavior;
        const options = definitions.get(type).fields.common.find(field => field.key === 'endpointBehavior').options;
        const name = options.find(option => option.value === Number(behavior))?.label;
        const sidInfo = {
            sid: value,
            endpointBehaviorName: present(behavior) ? (name ? `${name} (${behavior})` : String(behavior)) : '',
            sidStructure: entry.srv6SidStructure
        };
        const service = { serviceType: type === 'srv6L2' ? 'l2' : 'l3', sidInfos: [sidInfo] };
        descriptor = { typeCode: 40, prefixSid: { srv6Services: [service] } };
    } else if (type === 'asPath' && Array.isArray(entry.segments)) {
        descriptor = { typeCode: codes.asPath, asPath: entry.segments };
    } else if (type === 'asPath' && entry.segmentType !== undefined && present(value)) {
        descriptor = { typeCode: codes.asPath, asPath: [{ type: entry.segmentType, asNumbers: words(value) }] };
    } else {
        descriptor = { typeCode: codes[type], [type]: value };
        if (type === 'nextHop' && value === '') descriptor.nextHop = '自动（连接本地地址）';
    }
    const groups = readableAttributeCards(descriptor, index);
    if (definitions.has(type)) groups[0].title = definitions.get(type).label;
    if (type === 'asPath') {
        const definition = definitions.get(type);
        const field = definition.fields.common.find(item => item.key === 'segmentType');
        const typeName = type => field.options.find(option => option.value === Number(type))?.label ?? type;
        if (Array.isArray(entry.segments)) {
            entry.segments.forEach((segment, index) => {
                addDetailItem(
                    groups[0],
                    `第 ${index + 1} 段 · ${typeName(segment.type)}`,
                    segment.asNumbers.join(' '),
                    'code'
                );
            });
        } else addDetailItem(groups[0], field.label, typeName(entry.segmentType ?? definition.default.segmentType));
        if (entry.prependLocalAs === false) addDetailItem(groups[0], 'eBGP 追加本地 AS', false);
    }
    return groups;
}

export function getBgpRouteAttributeCards(route) {
    if (!route) return [];
    // An empty configured list intentionally omits all path attributes. Older records
    // expose scalar fields and have no ordered list.
    const configured = Array.isArray(route.pathAttributes);
    const entries = configured ? route.pathAttributes : legacyEntries(route);
    const groups = entries.flatMap((entry, index) => attributeCards(entry, index, route));
    if (route.bgpLs?.length && !entries.some(entry => entry.type === 'bgpLs'))
        groups.push(...attributeCards({ type: 'bgpLs' }, entries.length, route));
    const qp = isQp(route);
    const mpNextHop = route.mpNextHop ?? (qp && !configured ? route.bsid || route.nextHop : undefined);
    if (present(mpNextHop) || mpNextHop === '') {
        const group = createDetailCard('mp-next-hop', qp ? 'MP Next Hop（BSID）' : 'MP Next Hop');
        addDetailItem(group, '下一跳', formatReadableNextHop(mpNextHop) || '自动（连接本地地址）', 'code');
        groups.push(group);
    }
    return [...groups, ...getRouteSupplementalCards(route)];
}
