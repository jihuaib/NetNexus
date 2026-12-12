import { BGP_ADDR_FAMILY } from '../../const/bgpConst';

const fields = {
    distinguisher: { label: 'Distinguisher', help: '范围为 0–4294967295，用于区分同一 Color 和 Endpoint 的候选路径。' },
    color: { label: 'Color', help: '策略颜色，范围为 1–4294967295。' },
    endpoint: { label: 'Endpoint', help: 'IPv6 单播地址，或使用 :: 表示空端点。' },
    preference: { label: 'Preference', help: '候选路径优先级，范围为 0–4294967295。留空可省略此属性。' },
    bindingSid: { label: 'Binding SID', help: '填写 MPLS 标签（16–1048575）或 SRv6 单播地址。留空可省略此属性。' },
    weight: { label: 'Weight', help: '段列表权重，范围为 1–4294967295。留空可省略此属性。' }
};

export function getSrPolicyField(key, profile) {
    const field = { key, ...fields[key], type: 'input', testId: `${profile.testPrefix}-route-${key}-input` };
    if (key === 'endpoint' && profile.addressFamily === BGP_ADDR_FAMILY.IPV4_SR_POLICY)
        field.help = 'IPv4 单播地址，或使用 0.0.0.0 表示空端点。';
    return field;
}

export function normalizeSrPolicyEditorConfig(config, fallbackSegment = 16000) {
    const segments = Array.isArray(config?.segments) ? config.segments : [];
    const first = segments.find(value => String(value ?? '').trim()) ?? fallbackSegment;
    const segmentType = config?.segmentType || (/^\d+$/.test(String(first).trim()) ? 'mpls' : 'srv6');
    return { ...config, segments, segmentType };
}

export function getSrPolicyTree(group, testPrefix) {
    return {
        attributes: [
            {
                key: `${group.id}:srPolicy:tunnel`,
                groupId: group.id,
                kind: 'srPolicy',
                policyKey: 'tunnel',
                editor: 'srPolicyTunnel',
                ruleSection: 'attributes',
                title: 'Tunnel Encapsulation',
                summary: 'Type 23 · SR Policy',
                testId: `${testPrefix}-tree-tunnel`
            }
        ]
    };
}
