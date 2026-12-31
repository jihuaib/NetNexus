<template>
    <section data-nlri-field="reporters" class="reporters" aria-label="不可达报告">
        <div class="reporter-heading">
            <strong>Reporter TLV · {{ reporters.length }}</strong>
            <nn-space size="small">
                <nn-button
                    v-if="reporters.length > 1"
                    type="text"
                    size="small"
                    danger
                    :disabled="disabled"
                    @click="emit('update:reporters', [])"
                >
                    清空 Reporter
                </nn-button>
                <nn-button
                    size="small"
                    :disabled="disabled"
                    :data-testid="`${testPrefix}-add-reporter`"
                    @click="emit('update:reporters', [...reporters, { reason: 9 }])"
                >
                    <template #icon><PlusOutlined /></template>
                    添加 Reporter
                </nn-button>
            </nn-space>
        </div>
        <p v-if="reporters.length">本组每个前缀都按下列顺序发送全部 Reporter，保留重复项。</p>
        <p v-else>本组每个前缀都不携带 Reporter TLV。</p>
        <p v-if="error" role="alert">{{ error }}</p>
        <nn-form v-for="(reporter, index) in reporters" :key="index" layout="vertical">
            <div class="reporter-heading">
                <span>Reporter {{ index + 1 }} · {{ formatUnreachabilityReason(reporter.reason) }}</span>
                <nn-button
                    type="text"
                    size="small"
                    danger
                    :disabled="disabled"
                    :aria-label="`删除 Reporter ${index + 1}`"
                    @click="updateReporter(index, null)"
                >
                    <template #icon><DeleteOutlined /></template>
                </nn-button>
            </div>
            <RouteSchemaForm
                :model-value="reporter"
                :sections="sections(index)"
                :disabled="disabled"
                @update:model-value="value => updateReporter(index, value)"
            >
                <template #label-timestamp>
                    <nn-button
                        type="link"
                        size="small"
                        :disabled="disabled"
                        :data-testid="`${testPrefix}-reporter-${index + 1}-timestamp-now`"
                        @click.stop.prevent="setCurrentTime(index)"
                    >
                        当前时间
                    </nn-button>
                </template>
            </RouteSchemaForm>
        </nn-form>
    </section>
</template>

<script setup>
    import { DeleteOutlined, PlusOutlined } from 'netnexus-ui/icons';
    import { reasons } from '../../shared/bgpUnreachability.json';
    import { formatUnreachabilityReason } from '../const/bgpConst';
    import RouteSchemaForm from './RouteSchemaForm.vue';

    const props = defineProps({
        reporters: { type: Array, required: true },
        testPrefix: { type: String, required: true },
        disabled: Boolean,
        error: { type: String, default: '' }
    });
    const emit = defineEmits(['update:reporters']);
    const updateReporter = (index, value) => {
        const reporters = props.reporters.slice();
        if (value) reporters[index] = value;
        else reporters.splice(index, 1);
        emit('update:reporters', reporters);
    };
    const setCurrentTime = index => {
        updateReporter(index, { ...props.reporters[index], timestamp: String(Math.floor(Date.now() / 1000)) });
    };
    const reasonHelp =
        Object.keys(reasons).map(formatUnreachabilityReason).join('，') +
        '。64536–65535 供私有使用。留空省略原因子 TLV。';
    const sections = index => [
        {
            id: 'reporter',
            fields: [
                { key: 'routerId', label: 'Router ID', placeholder: index ? 'IPv4 地址' : '本机 Router ID' },
                { key: 'asn', label: 'AS Number', placeholder: index ? '1–4294967295' : '本地 AS' },
                { key: 'reason', label: '原因码', placeholder: '0–65535', help: reasonHelp },
                {
                    key: 'timestamp',
                    label: '时间戳',
                    allowClear: true,
                    placeholder: '可选，Unix 秒',
                    help: '输入十进制 Unix 秒数，或点击“当前时间”填入此刻的秒数。留空省略时间戳子 TLV。'
                }
            ].map(field => ({
                ...field,
                type: 'input',
                testId: `${props.testPrefix}-reporter-${index + 1}-${field.key}`
            }))
        }
    ];
</script>

<style scoped>
    .reporters {
        padding: 8px 0;
        border-top: 1px solid var(--nn-color-border-light);
        font-size: 13px;
    }
    .reporter-heading {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
    }
    .reporters p {
        margin: 4px 0 8px;
        font-size: 12px;
        color: var(--nn-color-text-secondary);
    }
    .reporters [role='alert'] {
        color: var(--nn-color-error);
    }
    .reporters :deep(.route-schema-fields) {
        grid-template-columns: repeat(auto-fit, minmax(min(120px, 100%), 1fr));
        gap: 4px 10px;
    }
    .reporters :deep(.route-schema-field) {
        margin-bottom: 8px;
    }
    .reporters :deep(.route-schema-label) {
        gap: 3px;
    }
</style>
