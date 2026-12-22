<template>
    <nn-card class="neighbors" :title="'直连邻居（' + state.neighbors.length + '）'">
        <template #extra>
            <nn-space>
                <span class="counts">接收 {{ state.rxCount }} 帧 · 发送 {{ state.txCount }} 帧</span>
                <nn-button size="small" :disabled="busy || !state.neighbors.length" @click="$emit('clear')">
                    清空邻居
                </nn-button>
            </nn-space>
        </template>
        <nn-table
            :columns="columns"
            :data-source="state.neighbors"
            row-key="id"
            size="small"
            :scroll="{ x: 1090 }"
            :pagination="state.neighbors.length > 20 ? { pageSize: 20 } : false"
        >
            <template #bodyCell="{ column, record }">
                <template v-if="column.key === 'details'">
                    <nn-space size="small">
                        <nn-button
                            type="link"
                            size="small"
                            title="在独立窗口中查看该邻居的不可达前缀"
                            :loading="opening.has(record.id)"
                            @click="openPrefixes(record.id)"
                        >
                            不可达前缀（{{ record.prefixCount || 0 }}）
                        </nn-button>
                        <nn-button type="link" size="small" @click="selectedId = record.id">详情</nn-button>
                    </nn-space>
                </template>
                <template v-else-if="column.key === 'capabilities'">{{ capabilities(record) }}</template>
                <template v-else-if="column.key === 'remaining'">{{ record.remaining }} / {{ record.ttl }}</template>
                <template v-else-if="column.key === 'lastSeen'">{{ time(record.lastSeen) }}</template>
                <template v-else>{{ record[column.key] || '—' }}</template>
            </template>
            <template #emptyText>
                {{ state.running ? '等待直连设备发送 LLDP 通告…' : '开始发现或启动模拟后，可在此查看直连设备。' }}
            </template>
        </nn-table>
        <nn-modal :open="!!selected" title="LLDP 邻居详情" :footer="null" width="760px" @cancel="selectedId = null">
            <nn-descriptions v-if="selected" class="details" :column="2" bordered>
                <nn-descriptions-item label="系统名称">{{ selected.systemName || '—' }}</nn-descriptions-item>
                <nn-descriptions-item label="设备能力">{{ capabilities(selected) }}</nn-descriptions-item>
                <nn-descriptions-item label="机箱 ID">
                    {{ selected.chassisId }}（子类型 {{ selected.chassisSubtype }}）
                </nn-descriptions-item>
                <nn-descriptions-item label="端口 ID">
                    {{ selected.portId }}（子类型 {{ selected.portSubtype }}）
                </nn-descriptions-item>
                <nn-descriptions-item label="源 MAC">{{ selected.sourceMac }}</nn-descriptions-item>
                <nn-descriptions-item label="管理地址">{{ selected.managementAddress || '—' }}</nn-descriptions-item>
                <nn-descriptions-item label="最近接收">{{ time(selected.lastSeen) }}</nn-descriptions-item>
                <nn-descriptions-item label="剩余时间 / TTL">
                    {{ selected.remaining }} / {{ selected.ttl }} 秒
                </nn-descriptions-item>
                <nn-descriptions-item label="端口描述" :span="2">
                    {{ selected.portDescription || '—' }}
                </nn-descriptions-item>
                <nn-descriptions-item label="系统描述" :span="2">
                    {{ selected.systemDescription || '—' }}
                </nn-descriptions-item>
            </nn-descriptions>
        </nn-modal>
    </nn-card>
</template>

<script setup>
    import { computed, onDeactivated, reactive, ref, watch } from 'vue';
    import { notify } from '../../utils/notify';

    const props = defineProps({
        state: { type: Object, required: true },
        busy: Boolean
    });
    defineEmits(['clear']);

    const columns = [
        { title: '系统名称', key: 'systemName', ellipsis: true },
        { title: '机箱 ID', key: 'chassisId', width: 164, ellipsis: true },
        { title: '端口 ID', key: 'portId', ellipsis: true },
        { title: '管理地址', key: 'managementAddress', ellipsis: true },
        { title: '设备能力', key: 'capabilities', ellipsis: true },
        { title: '最近接收', key: 'lastSeen', width: 96, align: 'center' },
        { title: '剩余 / TTL（秒）', key: 'remaining', width: 130, align: 'center' },
        { title: '操作', key: 'details', width: 218, fixed: 'right', align: 'center' }
    ];
    const capabilities = neighbor => neighbor.capabilities.join('、') || '—';
    const time = timestamp => new Date(timestamp).toLocaleTimeString('zh-CN', { hour12: false });
    const opening = reactive(new Set());

    async function openPrefixes(neighborId) {
        if (opening.has(neighborId)) return;
        opening.add(neighborId);
        try {
            const response = await window.windowApi.openMonitor('lldp-prefixes', { neighborId });
            if (response?.status !== 'success') notify.error(response?.msg || '打开不可达前缀窗口失败');
        } catch (error) {
            notify.error('打开不可达前缀窗口失败，' + error.message);
        } finally {
            opening.delete(neighborId);
        }
    }

    const selectedId = ref(null);
    const selected = computed(() => props.state.neighbors.find(item => item.id === selectedId.value));
    watch(selected, neighbor => {
        if (!neighbor) selectedId.value = null;
    });
    onDeactivated(() => {
        selectedId.value = null;
    });
</script>

<style scoped>
    .neighbors {
        flex: 1 0 auto;
        min-height: 220px;
    }

    .counts {
        font-size: 13px;
        font-variant-numeric: tabular-nums;
        color: var(--nn-color-text-secondary);
    }

    .details {
        overflow-wrap: anywhere;
    }
</style>
