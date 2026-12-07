<template>
    <div ref="panel" class="sr-tunnel-editor">
        <nn-form layout="vertical">
            <RouteSchemaForm
                :model-value="config"
                :sections="pathSections"
                :errors="errors"
                :disabled="disabled"
                @update:model-value="value => $emit('update:config', value)"
            />
            <section class="segment-list" aria-label="Segment List">
                <div class="segment-heading">
                    <h3>Segment List</h3>
                    <nn-button
                        size="small"
                        :disabled="disabled"
                        data-field="segments"
                        :data-testid="`${testPrefix}-add-sid`"
                        @click="addSid"
                    >
                        <template #icon><PlusOutlined /></template>
                        {{ config.segmentType === 'mpls' ? '添加标签' : '添加 SID' }}
                    </nn-button>
                </div>
                <RouteSchemaForm
                    :model-value="config"
                    :sections="segmentListSections"
                    :errors="errors"
                    :disabled="disabled"
                    @update:model-value="updateSegmentList"
                />
                <p v-if="errors.segments" class="sid-error" role="alert">{{ errors.segments }}</p>
                <ol class="sid-list" aria-label="段转发顺序">
                    <li v-for="(sid, index) in config.segments" :key="rowIds[index]">
                        <span class="sid-order" aria-hidden="true">{{ index + 1 }}</span>
                        <nn-input
                            :value="String(sid ?? '')"
                            :placeholder="config.segmentType === 'mpls' ? '0–1048575' : '2001:db8::1'"
                            :disabled="disabled"
                            :aria-label="`段 ${index + 1}`"
                            :aria-invalid="errors[`segments.${index}`] ? 'true' : undefined"
                            :aria-describedby="errors[`segments.${index}`] ? `${panelId}-error-${index}` : undefined"
                            :status="errors[`segments.${index}`] ? 'error' : ''"
                            :data-field="`segments.${index}`"
                            :data-testid="`${testPrefix}-route-sid-${index}-input`"
                            @update:value="value => updateSid(index, value)"
                        />
                        <div class="sid-actions">
                            <nn-button
                                size="small"
                                type="text"
                                :disabled="disabled || index === 0"
                                :aria-label="`上移段 ${index + 1}`"
                                title="上移"
                                :data-testid="`${testPrefix}-move-sid-up-${index}`"
                                @click="moveSid(index, index - 1)"
                            >
                                ↑
                            </nn-button>
                            <nn-button
                                size="small"
                                type="text"
                                :disabled="disabled || index === config.segments.length - 1"
                                :aria-label="`下移段 ${index + 1}`"
                                title="下移"
                                :data-testid="`${testPrefix}-move-sid-down-${index}`"
                                @click="moveSid(index, index + 1)"
                            >
                                ↓
                            </nn-button>
                            <nn-button
                                size="small"
                                type="text"
                                danger
                                :disabled="disabled"
                                :aria-label="`删除段 ${index + 1}`"
                                title="删除段"
                                :data-testid="`${testPrefix}-remove-sid-${index}`"
                                @click="removeSid(index)"
                            >
                                <template #icon><DeleteOutlined /></template>
                            </nn-button>
                        </div>
                        <p
                            v-if="errors[`segments.${index}`]"
                            :id="`${panelId}-error-${index}`"
                            class="sid-error"
                            role="alert"
                        >
                            {{ errors[`segments.${index}`] }}
                        </p>
                    </li>
                </ol>
            </section>
        </nn-form>
    </div>
</template>

<script setup>
    import { computed, nextTick, ref, useId, watch } from 'vue';
    import { DeleteOutlined, PlusOutlined } from 'netnexus-ui/icons';
    import RouteSchemaForm from './RouteSchemaForm.vue';
    import { getSrPolicyField } from '../view/bgp/bgpSrPolicyTree';

    const props = defineProps({
        config: { type: Object, required: true },
        errors: { type: Object, required: true },
        profile: { type: Object, required: true },
        disabled: Boolean
    });
    const emit = defineEmits(['update:config']);
    const testPrefix = computed(() => props.profile.testPrefix);
    const panel = ref(null);
    const panelId = useId();
    const rowIds = ref([]);
    let nextRowId = 0;
    watch(
        () => props.config.segments.length,
        length => {
            while (rowIds.value.length < length) rowIds.value.push(nextRowId++);
            rowIds.value.length = length;
        },
        { immediate: true }
    );
    const field = key => getSrPolicyField(key, props.profile);
    const pathSections = [{ id: 'tunnel', fields: ['preference', 'bindingSid'].map(field) }];
    const segmentListSections = [
        {
            id: 'segmentList',
            fields: [
                {
                    key: 'segmentType',
                    type: 'select',
                    label: '段类型',
                    help: '同一 Segment List 中的段按顺序转发，且使用同一种类型。MPLS 标签范围为 0–1048575。',
                    options: [
                        { value: 'mpls', label: 'MPLS Label（Type A）' },
                        { value: 'srv6', label: 'SRv6 SID（Type B）' }
                    ],
                    testId: `${props.profile.testPrefix}-route-segmentType-select`
                },
                field('weight')
            ]
        }
    ];
    const segmentDrafts = new Map();
    function updateSegmentList(value) {
        if (value.segmentType !== props.config.segmentType) {
            segmentDrafts.set(props.config.segmentType, props.config.segments);
            value.segments =
                segmentDrafts.get(value.segmentType) ?? (value.segmentType === 'mpls' ? [16000] : ['2001:db8:1::1']);
        }
        emit('update:config', value);
    }

    async function focus(field) {
        await nextTick();
        const selector =
            field === 'segments' || /^segments\.\d+$/.test(field)
                ? `[data-field="${field}"]`
                : field === 'segmentType'
                  ? '[aria-label="段类型"]'
                  : `input[aria-label="${getSrPolicyField(field, props.profile).label}"]`;
        panel.value?.querySelector(selector)?.focus();
    }
    function updateSid(index, value) {
        const segments = props.config.segments.slice();
        segments[index] = value;
        emit('update:config', { ...props.config, segments });
    }
    function addSid() {
        const segments = [...props.config.segments, ''];
        emit('update:config', { ...props.config, segments });
        focus(`segments.${segments.length - 1}`);
    }
    function removeSid(index) {
        const segments = props.config.segments.slice();
        segments.splice(index, 1);
        rowIds.value.splice(index, 1);
        emit('update:config', { ...props.config, segments });
        focus(segments.length ? `segments.${Math.min(index, segments.length - 1)}` : 'segments');
    }
    function moveSid(index, to) {
        const segments = props.config.segments.slice();
        [segments[index], segments[to]] = [segments[to], segments[index]];
        [rowIds.value[index], rowIds.value[to]] = [rowIds.value[to], rowIds.value[index]];
        emit('update:config', { ...props.config, segments });
        focus(`segments.${to}`);
    }
    defineExpose({ focus });
</script>

<style scoped>
    .segment-list {
        border-top: 1px solid var(--nn-color-border-light);
        margin-top: 4px;
        padding-top: 12px;
    }
    .segment-heading,
    .sid-actions {
        display: flex;
        align-items: center;
    }
    .segment-heading {
        justify-content: space-between;
        margin-bottom: 8px;
    }
    .segment-heading h3 {
        margin: 0;
        font-size: 13px;
        color: var(--nn-color-text-strong);
    }
    .sid-list {
        display: grid;
        gap: 6px;
        padding: 0;
        margin: 0;
        list-style: none;
    }
    .sid-list li {
        display: grid;
        grid-template-columns: auto minmax(0, 1fr) auto;
        align-items: center;
        gap: 2px 5px;
    }
    .sid-order {
        min-width: 2ch;
        font-variant-numeric: tabular-nums;
        font-size: 12px;
        color: var(--nn-color-text-secondary);
    }
    .sid-actions :deep(.nn-button) {
        width: 24px;
        min-width: 0;
        padding: 0;
    }
    .sid-error {
        margin: 2px 0;
        grid-column: 2 / -1;
        font-size: 12px;
        color: var(--nn-color-error);
    }
</style>
