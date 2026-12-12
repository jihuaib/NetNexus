import { BGP_ADDR_FAMILY as AF } from '../../const/bgpConst';
import bgpLs from '../../../shared/bgpLs.js';
import lsPrefix from '../../../shared/bgpLsPrefix.js';
import behaviorNames from '../../../shared/bgpSrv6EndpointBehaviors.json';
import { formatBgpRoutePrefix } from '../../utils/bgp/routePrefix';

const defaults = {
    count: '1',
    routeType: 1,
    protocolId: 3,
    identifier: '0',
    asn: '65000',
    bgpLsId: '0',
    areaId: '0.0.0.0',
    linkMode: 'id',
    localLinkId: '1',
    remoteLinkId: '2',
    ospfRouteType: 1,
    nodeName: '',
    igpMetric: '10',
    prefixMetric: '10',
    headend: '192.0.2.1',
    endpoint: '192.0.2.2',
    color: '100',
    protocolOrigin: 2,
    originatorAs: '65000',
    originatorAddress: '192.0.2.1',
    discriminator: '1',
    preference: '100',
    policyName: '',
    candidateName: '',
    bindingSid: '',
    segments: '',
    lsSid: '2001:db8:1::1',
    mtId: '',
    algorithm: '0',
    sidFlags: '0',
    sidStructure: '',
    peerAs: '65001',
    peerBgpId: '2.2.2.2',
    peerFlags: '0',
    weight: '0',
    capabilityFlags: '',
    endXSid: '',
    endXBehavior: 5,
    endXMode: 'p2p',
    msd: '',
    locatorMetric: '',
    locatorFlags: '0'
};
export const LINK_STATE_ROUTE_PROFILES = {
    'link-state': { title: 'Link-State', addressFamily: AF.LINK_STATE, defaults: { ...defaults, vpn: false } },
    'link-state-vpn': {
        title: 'Link-State VPN',
        addressFamily: AF.LINK_STATE_VPN,
        defaults: { ...defaults, vpn: true, rd: '65000:1' }
    }
};
export const isLinkStateRoute = config => [AF.LINK_STATE, AF.LINK_STATE_VPN].includes(Number(config.addressFamily));
const isIsis = config => [1, 2].includes(Number(config.protocolId));
const isOspf = config => [3, 6].includes(Number(config.protocolId));
const routeTypes = Object.entries(lsPrefix.routeTypes).map(([type, name]) => ({
    value: Number(type),
    label: `Type ${type} · ${name}`
}));
const options = labels => labels.map((label, index) => ({ label, value: index + 1 }));
const protocols = options(['IS-IS L1', 'IS-IS L2', 'OSPFv2', 'Direct', 'Static', 'OSPFv3', 'BGP EPE']);
const srProtocol = { label: 'Segment Routing', value: 9 };
const origins = options(['PCEP', 'BGP SR Policy', 'Configuration']);
const behaviors = Object.entries(behaviorNames)
    .filter(([, name]) => name !== 'Reserved')
    .map(([value, name]) => ({ label: `${value} · ${name}`, value: Number(value) }));
const endXBehaviors = behaviors.filter(({ value }) => bgpLs.isEndXBehavior(value));
const endXModes = [
    { label: 'Point-to-Point', value: 'p2p' },
    { label: 'LAN', value: 'lan' }
];
const ospfTypes = options(['Intra-Area', 'Inter-Area', 'External 1', 'External 2', 'NSSA 1', 'NSSA 2']);
const linkModes = [
    { value: 'id', label: 'Link ID' },
    { value: 'ipv4', label: 'IPv4' },
    { value: 'ipv6', label: 'IPv6' }
];

export function getLinkStateDefaults(config) {
    return {
        protocolId: Number(config.routeType) === 5 ? 9 : Number(config.routeType) === 6 ? 6 : 3,
        endpointBehavior: Number(config.protocolId) === 7 ? 5 : 1,
        ...(isIsis(config)
            ? { routerId: '0000.0000.0001', remoteRouterId: '0000.0000.0002' }
            : { routerId: '1.1.1.1', remoteRouterId: '2.2.2.2' }),
        ...(config.linkMode === 'ipv6'
            ? { interfaceAddress: '2001:db8::1', neighborAddress: '2001:db8::2' }
            : { interfaceAddress: '192.0.2.1', neighborAddress: '192.0.2.2' }),
        ...(Number(config.routeType) === 4 ? { prefix: '2001:db8::', mask: '64' } : { prefix: '10.0.0.0', mask: '24' })
    };
}
export function normalizeLinkStateChange(previous, next) {
    // Only replace example values. Preserve identifiers and addresses already supplied by the user.
    const before = getLinkStateDefaults(previous);
    const result = { ...next };
    const type = Number(result.routeType);
    const protocol = Number(result.protocolId);
    if (type === 5) result.protocolId = 9;
    else if (type === 6 && [3, 9].includes(protocol)) result.protocolId = 6;
    else if (type !== 6 && [7, 9].includes(protocol)) result.protocolId = 3;
    if (type === 6 && [4, 7].includes(Number(result.protocolId))) result.sidFlags = '0';
    if (type === 2 && !isIsis(result) && Number(result.protocolId) !== 6) result.endXMode = 'p2p';
    for (const [key, value] of Object.entries(getLinkStateDefaults(result))) {
        if (key !== 'protocolId' && next[key] === before[key]) result[key] = value;
    }
    if (type === 6 && protocol === 7 && !bgpLs.isEndXBehavior(result.endpointBehavior)) result.endpointBehavior = 5;
    return result;
}
export function getLinkStateRouteSections(config, profile) {
    const type = Number(config.routeType);
    const protocol = Number(config.protocolId);
    const policy = type === 5;
    const sid = type === 6;
    const epe = sid && protocol === 7;
    const srv6 = protocol !== 3;
    const prefix = [3, 4].includes(type);
    const external = prefix && [3, 4].includes(Number(config.ospfRouteType));
    const fields = [];
    const attributes = [];
    const field = (key, label, help, choices) => {
        const kind = choices ? 'select' : 'input';
        return { key, label, help, type: kind, options: choices, testId: `${profile.testPrefix}-route-${key}-${kind}` };
    };
    const add = (...args) => fields.push(field(...args));
    const attributeGroup = (treeTitle, first, ...others) => {
        attributes.push({ ...first, treeTitle }, ...others.map(item => ({ ...item, groupKey: first.key })));
    };
    const increments = {
        1: '每条路由的 Router ID 加 1。',
        2: '链路两端的 ID 或地址每次加 2。启用 End.X 后，SID 每次加 1。',
        5: '每条候选路径的 Discriminator 加 1。',
        6: '每条 SRv6 SID 地址加 1。'
    };
    add('count', 'Count', increments[type] || '按掩码对齐，每条路由递增一个子网。');
    add('routeType', 'Route Type', '', routeTypes);
    const protocolOptions = policy ? [srProtocol] : protocols.filter(item => item.value !== (sid ? 3 : 7));
    fields.push({
        ...field('protocolId', 'Protocol-ID', '产生链路状态信息的协议。', protocolOptions),
        disabledWhen: { field: 'routeType', equals: 5 }
    });
    add('identifier', 'Identifier', '64 位路由域标识，支持十进制或以 0x 开头的十六进制。');
    if (config.vpn) add('rd', 'RD', 'ASN:数值或 IPv4:数值。');
    add('asn', 'AS Number', policy || epe ? '本地 BGP 节点的 AS 号。' : '本地和远端节点的 AS 号，留空不携带。');
    if (!policy && !epe) add('bgpLsId', 'BGP-LS ID', '节点描述符中的 32 位 BGP-LS Identifier，留空不携带。');
    if (isOspf(config) && !external) add('areaId', 'OSPF Area ID', '点分十进制区域 ID。');
    const routerHelp = isIsis(config) ? 'IS-IS System ID，例如 0000.0000.0001。' : '点分十进制 Router ID。';
    add('routerId', policy || epe ? 'BGP Router ID' : 'Router ID', routerHelp);
    if (type === 2) {
        add('remoteRouterId', '远端 Router ID', routerHelp);
        add('linkMode', '链路标识', '无编号链路使用 Link ID，有编号链路使用两端的接口地址。', linkModes);
        if (config.linkMode === 'id') {
            add('localLinkId', '本地 Link ID', '32 位无符号整数。');
            add('remoteLinkId', '远端 Link ID', '32 位无符号整数。');
        } else {
            add('interfaceAddress', '本地接口地址');
            add('neighborAddress', '邻居接口地址');
        }
    }
    if (prefix) {
        if (isOspf(config)) add('ospfRouteType', 'OSPF Route Type', '', ospfTypes);
        add('prefix', 'Prefix', '起始前缀，按掩码对齐网络地址。');
        add('mask', 'Mask', `前缀长度，0–${type === 4 ? 128 : 32}。`);
    }
    if (policy) {
        add('headend', 'Headend', 'SR Policy 头端的 IPv4 或 IPv6 地址。');
        add('endpoint', 'Endpoint', 'SR Policy 终点的 IPv4 或 IPv6 地址。');
        add('color', 'Color', '范围为 1–4294967295。');
        add('protocolOrigin', 'Protocol Origin', '候选路径的来源。', origins);
        add('originatorAs', 'Originator AS', '候选路径的发布者 AS 号。');
        add('originatorAddress', 'Originator IP', '候选路径发布者的 IPv4 或 IPv6 地址。');
        add('discriminator', 'Discriminator', '用于区分同一发布者的候选路径。');
        attributeGroup(
            'SR Policy 候选路径',
            field('preference', 'Preference', '候选路径优先级。'),
            field('policyName', 'Policy Name', '可选，使用可打印 ASCII 字符。'),
            field('candidateName', 'Candidate Path Name', '可选，使用可打印 ASCII 字符。'),
            field('bindingSid', 'Binding SID', '可选，填写 IPv6 地址。使用 MPLS 标签列表时留空。'),
            {
                ...field('segments', 'Segment List', '用英文逗号分隔的 IPv6 SID 或 MPLS 标签，同一列表内不能混用。'),
                fullWidth: true
            }
        );
    }
    if (sid) {
        add('lsSid', 'SRv6 SID', '起始 IPv6 SID，按地址逐条递增。');
        add('mtId', 'MT-ID', '可选，多拓扑标识，范围为 0–4095。');
    }
    if (type === 1) attributes.push(field('nodeName', 'Node Name', '可选，最多 255 个可打印 ASCII 字符。'));
    if (type === 2)
        attributes.push(field('igpMetric', 'IGP Metric', `可选，范围为 0–${isOspf(config) ? 65535 : 16777215}。`));
    if (prefix) attributes.push(field('prefixMetric', 'Prefix Metric', '可选，范围为 0–4294967295。'));
    const algorithm = field('algorithm', 'Algorithm', 'SR 算法编号，范围为 0–255。');
    const weight = field('weight', 'Weight', '负载分担权重，范围为 0–255。');
    const sidFlags = field('sidFlags', 'SID Flags', '十进制标志位，范围为 0–255。');
    const structure = field(
        'sidStructure',
        'SID Structure',
        '依次填写 Locator Block、Node、Function 和 Argument 位数，例如 32/16/16/0。长度总和不超过 128，留空不携带。'
    );
    if (sid) {
        attributeGroup(
            'SRv6 SID 属性',
            {
                ...field(
                    'endpointBehavior',
                    'Endpoint Behavior',
                    'SRv6 端点行为编号及名称。',
                    epe ? endXBehaviors : behaviors
                ),
                fullWidth: true
            },
            algorithm,
            ...([4, 7].includes(protocol) ? [] : [sidFlags]),
            structure,
            ...(epe
                ? [
                      field('peerAs', 'Peer AS', 'BGP 对端的 AS 号。'),
                      field('peerBgpId', 'Peer BGP ID', 'BGP 对端的 Router ID。'),
                      field('peerFlags', 'Peer Flags', 'B、S、P 标志位的权值分别为 128、64、32，可相加。'),
                      weight
                  ]
                : [])
        );
    }
    if (srv6 && type === 1)
        attributes.push(
            field('capabilityFlags', 'SRv6 Capabilities', 'Flags 范围为 0–65535。留空不携带，填写 0 表示发送全零标志。')
        );
    if (srv6 && [1, 2].includes(type))
        attributes.push(
            field('msd', type === 1 ? 'Node MSD' : 'Link MSD', '可选，按类型和深度填写，例如 41:8,42:4,44:6,45:4。')
        );
    if (srv6 && type === 2)
        attributeGroup(
            'SRv6 End.X SID',
            field('endXSid', 'End.X SID', '可选，填写 IPv6 SID 后启用 End.X。'),
            ...(config.endXSid
                ? [
                      field('endXBehavior', 'Endpoint Behavior', '选择 End.X 端点行为。', endXBehaviors),
                      ...(isIsis(config) || protocol === 6
                          ? [field('endXMode', '链路模式', 'LAN 模式使用远端 Router ID 作为邻居标识。', endXModes)]
                          : []),
                      sidFlags,
                      algorithm,
                      weight,
                      structure
                  ]
                : [])
        );
    if (srv6 && type === 4)
        attributeGroup(
            'SRv6 Locator',
            field('locatorMetric', 'Locator Metric', '可选，填写 Metric 后将 IPv6 前缀作为 SRv6 Locator 发布。'),
            ...(String(config.locatorMetric ?? '')
                ? [field('locatorFlags', 'Locator Flags', '十进制标志位，范围为 0–255。'), algorithm]
                : [])
        );
    return [
        { id: 'nlri', fields },
        { id: 'attributes', fields: attributes }
    ];
}

export function describeLinkStateNlri(config) {
    const type = Number(config.routeType);
    const name = lsPrefix.routeTypes[type] || `Type ${type}`;
    if (type === 1) return `${name} · ${config.routerId}`;
    if (type === 2) return `${name} · ${config.routerId} → ${config.remoteRouterId}`;
    if (type === 5)
        return `SR Policy · ${config.endpoint} · Color ${config.color} · Discriminator ${config.discriminator}`;
    if (type === 6) return `${name} · ${config.lsSid}`;
    return `${name} · ${config.ip ?? config.prefix}/${config.mask}`;
}

// Keep the changing part of long NLRIs visible in the table. The detail view retains all descriptors.
export function formatLinkStateSummary(route) {
    const descriptors = route.descriptors || [];
    const descriptor = type => descriptors.find(tlv => tlv.type === type);
    const router = type => {
        const value = descriptor(type)?.children?.find(tlv => tlv.type === 515 || tlv.type === 516)?.value;
        return /^[0-9a-f]{12}$/i.test(value) ? value.match(/..../g).join('.') : value;
    };
    const name = lsPrefix.routeTypes[route.routeType];
    const local = router(256);
    if (!name || !local) return formatBgpRoutePrefix(route);
    const parts = [`${route.vpn ? 'bgp-ls-vpn' : 'bgp-ls'}:${name}`];
    const remote = router(257);
    const policy = descriptor(554);
    if (policy)
        parts.push(
            policy.endpoint
                ? `Color ${policy.color} · Discriminator ${policy.discriminator} · ${policy.endpoint}`
                : policy.value
        );
    if (route.lsSid || descriptor(518)) {
        parts.push(route.lsSid || descriptor(518).value);
        const mtId = route.mtId ?? descriptor(263)?.value;
        if (mtId !== undefined) parts.push(`MT-ID ${mtId}`);
    }
    if (descriptor(265)) parts.push(descriptor(265).value);
    parts.push(remote ? `${local} → ${remote}` : local);
    if (descriptor(258)) parts.push(descriptor(258).value);
    const addresses = descriptors.filter(tlv => [259, 260, 261, 262].includes(tlv.type));
    if (addresses.length) parts.push(addresses.map(tlv => tlv.value).join(' → '));
    return parts.join(' · ');
}

export function getLinkStatePreview(config, profile) {
    const { count, at, range } = bgpLs.validateBgpLsConfig(config);
    const rows = Array.from({ length: Math.min(6, count) }, (_, index) => {
        const row = at(index);
        return {
            ...row,
            prefix: row.ip,
            protocolId: row.protocolId === 9 ? srProtocol.label : protocols[row.protocolId - 1]?.label,
            protocolOrigin: origins[row.protocolOrigin - 1]?.label,
            endpointBehavior: behaviorNames[row.endpointBehavior] || row.endpointBehavior,
            routeType: lsPrefix.routeTypes[row.routeType],
            ospfRouteType: ospfTypes[row.ospfRouteType - 1]?.label
        };
    });
    const [nlri, attributes] = getLinkStateRouteSections(config, profile);
    const first = [
        'routeType',
        'lsSid',
        'mtId',
        'endpointBehavior',
        'discriminator',
        'color',
        'endpoint',
        'headend',
        'endXSid',
        'prefix',
        'mask',
        'localLinkId',
        'remoteLinkId',
        'interfaceAddress',
        'neighborAddress',
        'routerId',
        'remoteRouterId'
    ];
    const order = key => (first.includes(key) ? first.indexOf(key) : first.length);
    const columns = nlri.fields
        .concat(
            attributes.fields.filter(
                field => ['endXSid', 'endpointBehavior'].includes(field.key) && rows[0][field.key] !== undefined
            )
        )
        .filter(field => !['count', 'linkMode'].includes(field.key))
        .sort((a, b) => order(a.key) - order(b.key))
        .map(({ key, label }) => ({ key, label }));
    const last = range.start.map((value, i) => value + range.step[i] * (range.count - 1n));
    return { count, columns, rows, range: `${range.format(range.start)} → ${range.format(last)}` };
}
