<template>
    <div class="nn-container prefixes-page">
        <nn-card class="prefixes-card" :title="'不可达前缀（' + rows.length + '）'">
            <template #extra>
                <nn-space>
                    <nn-tag v-if="state.running && !state.neighbor" color="orange">邻居已离线</nn-tag>
                    <nn-tag v-else-if="state.running" color="green">监听中</nn-tag>
                    <nn-tag v-else-if="!state.running && (receiver?.lastUpdate || latestReset)">上次接收</nn-tag>
                    <nn-button size="small" :loading="busy" @click="reload">刷新</nn-button>
                    <nn-button size="small" :disabled="!results.length" @click="copyPrefixes(results)">
                        复制查询结果
                    </nn-button>
                </nn-space>
            </template>
            <div class="summary">
                <span>系统名称 {{ identity?.systemName || '—' }}</span>
                <span>机箱 ID {{ identity?.chassisId || '—' }}</span>
                <span>端口 ID {{ identity?.portId || '—' }}</span>
                <span v-if="receiver?.lastUpdate">最近完整更新 {{ updatedAt }}</span>
                <nn-tag v-if="receiver?.pendingFrames" color="orange">
                    已收 {{ receiver.pendingFrames }} 帧，重组完成后更新列表
                </nn-tag>
            </div>
            <nn-alert v-if="failure" type="error" :message="failure" show-icon />
            <nn-alert v-else-if="warning" type="warning" :message="warning" show-icon />
            <div class="filters">
                <nn-radio-group v-model:value="family" button-style="solid" aria-label="地址族">
                    <nn-radio-button value="all">全部（{{ rows.length }}）</nn-radio-button>
                    <nn-radio-button value="IPv4">IPv4（{{ v4Count }}）</nn-radio-button>
                    <nn-radio-button value="IPv6">IPv6（{{ rows.length - v4Count }}）</nn-radio-button>
                </nn-radio-group>
                <nn-input
                    v-model:value="query"
                    class="query"
                    aria-label="查询不可达前缀"
                    placeholder="查询前缀、掩码长度或 IP 地址"
                    allow-clear
                />
                <span class="nn-helper-text">匹配 {{ results.length }} 条</span>
            </div>
            <nn-table
                aria-label="不可达前缀列表"
                :columns="columns"
                :data-source="results"
                row-key="prefix"
                size="small"
                :scroll="{ x: 610, y: '100%' }"
                :pagination="results.length > pageSize ? pagination : false"
            >
                <template #bodyCell="{ column, record }">
                    <code v-if="column.key === 'prefix'">{{ record.prefix }}</code>
                    <nn-tag v-else-if="column.key === 'family'" :color="record.family === 'IPv4' ? 'green' : 'blue'">
                        {{ record.family }}
                    </nn-tag>
                    <nn-button v-else size="small" type="link" @click="copyPrefixes([record])">复制</nn-button>
                </template>
                <template #emptyText>
                    <template v-if="rows.length">没有匹配的前缀，请调整地址族或搜索内容。</template>
                    <template v-else-if="receiver?.lastUpdate">该邻居没有不可达前缀。</template>
                    <template v-else-if="latestReset">
                        <span v-if="latestReset.portId">端口 {{ latestReset.portId }} ·</span>
                        {{ latestReset.detail }}。该邻居没有不可达前缀。
                    </template>
                    <template v-else-if="busy">正在读取不可达前缀…</template>
                    <template v-else-if="!state.running">LLDP 监听已停止。</template>
                    <template v-else-if="!state.neighbor">等待该邻居重新通告…</template>
                    <template v-else>等待该邻居发送完整的 NVIDIA 前缀更新…</template>
                </template>
            </nn-table>
        </nn-card>
    </div>
</template>

<script setup>
    import { computed, inject, onBeforeUnmount, ref, shallowRef, watch } from 'vue';
    import ipaddr from 'ipaddr.js';
    import { notify } from '../../utils/notify';
    import { useLldpSession } from './useLldpSession';

    defineOptions({ name: 'LldpPrefixes' });

    const { state, failure, busy, reload } = useLldpSession({ monitor: true });
    const receiver = computed(() => state.value.receiver);
    // Keep the window identifiable after TTL expiry, while live data is cleared immediately.
    const identity = shallowRef(null);
    const windowTitle = inject('monitorWindowTitle', null);
    const titleOwner = Symbol('lldp-prefixes');
    watch(
        () => state.value.neighbor,
        peer => {
            const source = peer || identity.value || receiver.value?.history?.[0];
            if (!source) return;
            identity.value = source;
            const label = [source.systemName || source.chassisId, source.portId].filter(Boolean).join(' · ');
            windowTitle?.setTitle(titleOwner, 'LLDP 不可达前缀 · ' + label + ' - NetNexus');
        }
    );
    onBeforeUnmount(() => windowTitle?.clearTitle(titleOwner));
    const latestReset = computed(() => {
        if (state.value.running && state.value.neighbor) return null;
        const latest = receiver.value?.history?.[0];
        return latest?.outcome === 'reset' ? latest : null;
    });
    const warning = computed(() => (state.value.running && state.value.linkWarning) || receiver.value?.warning);
    const updatedAt = computed(() => new Date(receiver.value.lastUpdate.receivedAt).toLocaleString('zh-CN'));
    const columns = [
        { title: '不可达前缀（CIDR）', key: 'prefix' },
        { title: '地址族', key: 'family', width: 136 },
        { title: '操作', key: 'copy', width: 84, align: 'center' }
    ];

    // Use the full committed set, including entries older than the receive history.
    const rows = shallowRef([]);
    watch(
        () => receiver.value?.exceptions || [],
        (prefixes, previous) => {
            if (previous?.length === prefixes.length && prefixes.every((p, i) => p === previous[i])) return;
            rows.value = prefixes.map(prefix => {
                const [network, length] = ipaddr.parseCIDR(prefix);
                const family = network.kind() === 'ipv4' ? 'IPv4' : 'IPv6';
                return { prefix, family, network, length };
            });
        },
        { immediate: true }
    );
    const v4Count = computed(() => rows.value.filter(row => row.family === 'IPv4').length);
    const family = ref('all');
    const query = ref('');
    const results = computed(() => {
        const text = query.value.trim().toLowerCase();
        const mask = /^\/\d+$/u.test(text) ? Number(text.slice(1)) : null;
        const isIp = ipaddr.IPv4.isValidFourPartDecimal(text) || ipaddr.IPv6.isValid(text);
        const cidr = ipaddr.IPv4.isValidCIDR(text) || ipaddr.IPv6.isValidCIDR(text);
        const [ip, length] = cidr ? ipaddr.parseCIDR(text) : [isIp ? ipaddr.parse(text) : null];
        return rows.value.filter(row => {
            if (family.value !== 'all' && family.value !== row.family) return false;
            if (mask !== null) return row.length === mask;
            if (cidr && length !== row.length) return false;
            if (ip) return ip.kind() === row.network.kind() && ip.match(row.network, row.length);
            return row.prefix.includes(text);
        });
    });

    const pageSize = 20;
    const page = ref(1);
    const pagination = computed(() => ({
        current: page.value,
        pageSize,
        showSizeChanger: false,
        onChange: next => (page.value = next)
    }));
    watch([family, query], () => (page.value = 1));
    watch(results, list => {
        page.value = Math.min(page.value, Math.max(1, Math.ceil(list.length / pageSize)));
    });

    async function copyPrefixes(entries) {
        const prefixes = entries.map(row => row.prefix);
        try {
            await navigator.clipboard.writeText(prefixes.join('\n'));
            notify.success('已复制 ' + prefixes.length + ' 条不可达前缀');
        } catch {
            notify.warning('剪贴板不可用，请手动复制前缀');
        }
    }
</script>

<style scoped>
    .prefixes-page {
        height: 100%;
        overflow: auto;
    }

    .prefixes-card {
        height: 100%;
        min-height: 380px;
        display: flex;
        flex-direction: column;
    }

    .prefixes-card :deep(.nn-card-body),
    .prefixes-card :deep(.nn-table-wrapper),
    .prefixes-card :deep(.nn-spin-nested-loading),
    .prefixes-card :deep(.nn-spin-container),
    .prefixes-card :deep(.nn-table),
    .prefixes-card :deep(.nn-table-container) {
        flex: 1;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }

    .prefixes-card :deep(.nn-table-thead th) {
        position: sticky;
        top: 0;
        z-index: 1;
    }

    .summary,
    .filters {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 8px 18px;
        overflow-wrap: anywhere;
    }

    .filters,
    .nn-alert {
        margin: 12px 0;
    }

    .query {
        flex: 1 1 280px;
        max-width: 430px;
    }

    code {
        white-space: nowrap;
        user-select: text;
    }
</style>
