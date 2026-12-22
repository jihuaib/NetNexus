<template>
    <nn-card
        v-if="history.length || last || receiver.pendingFrames || receiver.exceptions.length || receiver.warning"
        :title="'NVIDIA 前缀例外（' + receiver.exceptions.length + '）'"
    >
        <template #extra>
            <nn-space>
                <nn-tag v-if="!running">上次接收</nn-tag>
                <nn-tag v-else-if="receiver.pendingFrames" color="orange">
                    重组中 · 已收 {{ receiver.pendingFrames }} 帧
                </nn-tag>
                <nn-button v-if="last" size="small" @click="details = last">完整更新</nn-button>
            </nn-space>
        </template>
        <div class="summary">
            <span v-if="last">
                最近完成 {{ time(last) }} · {{ kind(last) }} · {{ last.frames }} 帧 · {{ last.prefixes.length }} 个前缀
            </span>
            <span class="nn-helper-text">下方汇总所有邻居的前缀。在「直连邻居」中点击「不可达前缀」可单独查看。</span>
        </div>
        <nn-alert v-if="receiver.warning" type="warning" :message="receiver.warning" show-icon />
        <div v-if="receiver.exceptions.length" class="exceptions" aria-label="接收的不可达前缀">
            <div v-for="family in families" :key="family.name" class="family">
                <span>{{ family.name }}（{{ family.prefixes.length }}）</span>
                <div class="prefixes">
                    <code v-for="prefix in family.prefixes.slice(0, 2)" :key="prefix">{{ prefix }}</code>
                    <span v-if="family.prefixes.length > 2">…</span>
                    <span v-if="!family.prefixes.length" class="nn-helper-text">无例外</span>
                </div>
            </div>
        </div>
        <div v-else class="nn-helper-text">当前链路没有不可达前缀。</div>
        <nn-table
            v-if="history.length"
            class="history"
            aria-label="NVIDIA 接收记录"
            :columns="columns"
            :data-source="history"
            row-key="id"
            size="small"
            :scroll="{ x: 1080 }"
            :pagination="history.length > 5 ? { pageSize: 5 } : false"
        >
            <template #bodyCell="{ column, record }">
                <template v-if="column.key === 'time'">{{ time(record) }}</template>
                <template v-else-if="column.key === 'kind'">{{ kind(record) }}</template>
                <code v-else-if="column.key === 'flags'">{{ flags(record) }}</code>
                <template v-else-if="column.key === 'prefixes'">
                    {{ hasType(record) ? record.prefixes.length : '—' }}
                </template>
                <template v-else-if="column.key === 'first'">
                    <code v-if="record.prefixes.length">
                        W={{ Number(record.prefixes[0].withdraw) }} · {{ record.prefixes[0].prefix }}
                    </code>
                    <template v-else>—</template>
                </template>
                <template v-else-if="column.key === 'detail'">
                    <nn-tag :color="outcomes[record.outcome].color">{{ outcomes[record.outcome].name }}</nn-tag>
                    {{ record.detail }}
                </template>
                <nn-button v-else-if="column.key === 'view'" type="link" size="small" @click="details = record">
                    查看
                </nn-button>
                <template v-else>{{ record[column.key] || '—' }}</template>
            </template>
        </nn-table>

        <nn-modal
            :open="!!details"
            :title="details?.frames ? 'NVIDIA 完整更新' : 'NVIDIA 接收详情'"
            :footer="null"
            width="760px"
            @cancel="details = null"
        >
            <div v-if="details" class="details">
                <div class="summary">
                    <span>{{ time(details) }}</span>
                    <span v-if="hasType(details)">{{ kind(details) }}</span>
                    <span v-if="details.frames">共 {{ details.frames }} 帧</span>
                    <span v-else-if="hasType(details)">{{ flags(details) }}（S 表示起始帧，M 表示还有后续帧）</span>
                </div>
                <div class="summary">
                    <span>机箱 ID {{ details.chassisId || '—' }}</span>
                    <span v-if="details.portId">端口 ID {{ details.portId }}</span>
                    <span v-if="details.sourceMac">源 MAC {{ details.sourceMac }}</span>
                </div>
                <div v-if="details.detail" class="summary">{{ details.detail }}</div>
                <nn-table
                    v-if="details.prefixes.length"
                    :columns="prefixColumns"
                    :data-source="prefixRows"
                    row-key="index"
                    size="small"
                    :pagination="details.prefixes.length > 6 ? { pageSize: 6 } : false"
                >
                    <template #bodyCell="{ column, record }">
                        <code v-if="column.key === 'prefix'">{{ record.prefix }}</code>
                        <template v-else>{{ record.withdraw ? 'W=1 · 恢复可达' : 'W=0 · 不可达' }}</template>
                    </template>
                </nn-table>
                <div v-else-if="details.frames">此次完整更新没有前缀，已清空该端口的 IPv4 和 IPv6 例外。</div>
                <div v-else-if="hasType(details)">此帧没有前缀。</div>
                <div v-if="details.added?.length" class="changes">
                    <span>新增例外（{{ details.added.length }}）</span>
                    <code>{{ details.added.join('  ') }}</code>
                </div>
                <div v-if="details.removed?.length" class="changes">
                    <span>移除例外（{{ details.removed.length }}）</span>
                    <code>{{ details.removed.join('  ') }}</code>
                </div>
                <template v-if="details.rawHex">
                    <div class="hex-heading">
                        以太网帧（{{ details.rawHex.length / 2 }} 字节）
                        <nn-button size="small" @click="copyHex(details.rawHex)">复制 HEX</nn-button>
                    </div>
                    <code class="hex">{{ details.rawHex }}</code>
                </template>
            </div>
        </nn-modal>
    </nn-card>
</template>

<script setup>
    import { computed, onDeactivated, ref } from 'vue';
    import { notify } from '../../utils/notify';

    const props = defineProps({ receiver: { type: Object, required: true }, running: Boolean });
    const last = computed(() => props.receiver.lastUpdate);
    const history = computed(() => props.receiver.history || []);
    const families = computed(() => [
        { name: 'IPv4', prefixes: props.receiver.exceptions.filter(prefix => !prefix.includes(':')) },
        { name: 'IPv6', prefixes: props.receiver.exceptions.filter(prefix => prefix.includes(':')) }
    ]);
    const columns = [
        { title: '接收时间', key: 'time', width: 118 },
        { title: '机箱 ID', key: 'chassisId', width: 165, ellipsis: true },
        { title: '端口 ID', key: 'portId', width: 118, ellipsis: true },
        { title: '类型', key: 'kind', width: 86 },
        { title: '分片标志', key: 'flags', width: 94 },
        { title: '前缀数', key: 'prefixes', width: 80, align: 'center' },
        { title: '首个前缀', key: 'first', width: 200, ellipsis: true },
        { title: '处理结果', key: 'detail', ellipsis: true },
        { title: '操作', key: 'view', width: 64, fixed: 'right', align: 'center' }
    ];
    const prefixColumns = [
        { title: '通告前缀', key: 'prefix' },
        { title: '可达性标志', key: 'status', width: 170 }
    ];
    const outcomes = {
        pending: { name: '分片', color: 'orange' },
        applied: { name: '已应用', color: 'green' },
        discarded: { name: '已丢弃', color: 'red' },
        timeout: { name: '超时', color: 'red' },
        reset: { name: '已重置', color: 'default' }
    };
    const clock = new Intl.DateTimeFormat('zh-CN', {
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
        fractionalSecondDigits: 3,
        hour12: false
    });
    const time = update => clock.format(update.receivedAt);
    const hasType = update => typeof update.periodic === 'boolean';
    const flags = update => (hasType(update) ? `S=${Number(update.start)} M=${Number(update.more)}` : '—');
    const kind = update => {
        if (!hasType(update)) return '—';
        return update.periodic ? '周期更新' : '即时更新';
    };
    // Keep the selected snapshot readable as new frames arrive or age out of history.
    const details = ref(null);
    // A frame can contain the same prefix TLV more than once.
    const prefixRows = computed(() => details.value?.prefixes.map((entry, index) => ({ ...entry, index })));
    onDeactivated(() => {
        details.value = null;
    });

    async function copyHex(hex) {
        try {
            await navigator.clipboard.writeText(hex);
            notify.success('已复制以太网帧');
        } catch {
            notify.warning('剪贴板不可用，请手动复制十六进制报文');
        }
    }
</script>

<style scoped>
    .summary,
    .prefixes {
        display: flex;
        flex-wrap: wrap;
        gap: 4px 18px;
        overflow-wrap: anywhere;
    }

    .summary,
    .nn-alert {
        margin-bottom: 8px;
    }

    .exceptions {
        display: grid;
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: 8px 20px;
    }

    .family,
    .changes {
        display: flex;
        align-items: baseline;
        gap: 10px;
    }

    .family > span,
    .changes > span {
        flex-shrink: 0;
        color: var(--nn-color-text-secondary);
    }

    .prefixes,
    .changes code,
    .hex {
        max-height: 96px;
        overflow: auto;
    }

    .history,
    .changes,
    .hex-heading {
        margin-top: 10px;
    }

    .details {
        max-height: 72vh;
        overflow: auto;
        overflow-wrap: anywhere;
    }

    .hex-heading {
        display: flex;
        align-items: center;
        justify-content: space-between;
        margin-bottom: 4px;
    }

    .hex {
        display: block;
        user-select: text;
    }

    @media (max-width: 820px) {
        .exceptions {
            grid-template-columns: minmax(0, 1fr);
        }
    }
</style>
