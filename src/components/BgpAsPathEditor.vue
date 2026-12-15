<template>
    <nn-form layout="vertical" class="as-path-editor">
        <div class="path-toolbar">
            <div class="prepend">
                <nn-switch
                    :checked="rule.prependLocalAs !== false"
                    size="small"
                    :disabled="disabled"
                    :aria-label="prependField.label"
                    :data-testid="`${testPrefix}-attribute-prependLocalAs-switch`"
                    @update:checked="value => emit('update:rule', { ...rule, prependLocalAs: value })"
                />
                {{ prependField.label }}
                <nn-tooltip :title="prependField.help">
                    <button type="button" class="prepend-help" :aria-label="`${prependField.label}说明`">
                        <InfoCircleOutlined />
                    </button>
                </nn-tooltip>
            </div>
            <nn-button
                size="small"
                :disabled="disabled"
                :data-testid="`${testPrefix}-as-path-add-segment`"
                @click="addSegment"
            >
                <template #icon><PlusOutlined /></template>
                添加路径段
            </nn-button>
        </div>
        <p v-if="error" role="alert" class="path-error">{{ error }}</p>
        <ol ref="list" class="segments" aria-label="AS 路径段">
            <li
                v-for="(segment, index) in segments"
                :key="rows[index].id"
                :data-testid="`${testPrefix}-as-path-segment-${index + 1}`"
                :aria-label="`路径段 ${index + 1}`"
            >
                <div v-if="segments.length > 1" class="segment-header">
                    <strong>路径段 {{ index + 1 }}</strong>
                    <nn-button
                        size="small"
                        type="text"
                        :disabled="disabled || index === 0"
                        :aria-label="`上移路径段 ${index + 1}`"
                        title="上移"
                        :data-testid="`${testPrefix}-as-path-segment-${index + 1}-up`"
                        @click="moveSegment(index, index - 1)"
                    >
                        ↑
                    </nn-button>
                    <nn-button
                        size="small"
                        type="text"
                        :disabled="disabled || index === segments.length - 1"
                        :aria-label="`下移路径段 ${index + 1}`"
                        title="下移"
                        :data-testid="`${testPrefix}-as-path-segment-${index + 1}-down`"
                        @click="moveSegment(index, index + 1)"
                    >
                        ↓
                    </nn-button>
                    <nn-button
                        size="small"
                        type="text"
                        danger
                        :disabled="disabled"
                        :aria-label="`删除路径段 ${index + 1}`"
                        title="删除路径段"
                        :data-testid="`${testPrefix}-as-path-segment-${index + 1}-remove`"
                        @click="removeSegment(index)"
                    >
                        <template #icon><DeleteOutlined /></template>
                    </nn-button>
                </div>
                <RouteSchemaForm
                    :model-value="editorValue(segment, index)"
                    :sections="sections(segment, index)"
                    :disabled="disabled"
                    @update:model-value="model => updateSegment(index, model)"
                />
            </li>
        </ol>
    </nn-form>
</template>

<script setup>
    import { computed, nextTick, ref, watch } from 'vue';
    import { DeleteOutlined, InfoCircleOutlined, PlusOutlined } from 'netnexus-ui/icons';
    import { ATTRIBUTE_CATALOG, ATTRIBUTE_MODES, getRuleModeHelp } from '../view/bgp/bgpAttributeRules';
    import RouteSchemaForm from './RouteSchemaForm.vue';

    const props = defineProps({
        rule: { type: Object, required: true },
        testPrefix: { type: String, required: true },
        disabled: Boolean,
        error: { type: String, default: '' }
    });
    const emit = defineEmits(['update:rule']);
    const definition = ATTRIBUTE_CATALOG.find(entry => entry.type === 'asPath');
    const prependField = definition.fields.common.find(field => field.key === 'prependLocalAs');
    const typeField = definition.fields.common.find(field => field.key === 'segmentType');
    const modes = ATTRIBUTE_MODES.filter(mode => definition.modes.includes(mode.value));
    const { prependLocalAs: _prepend, ...defaults } = definition.default;
    const segments = computed(() => {
        const rules =
            Array.isArray(props.rule.segments) && props.rule.segments.length ? props.rule.segments : [props.rule];
        return rules.map(rule =>
            Object.fromEntries(Object.keys(defaults).map(key => [key, rule?.[key] ?? defaults[key]]))
        );
    });
    // Keep the textarea draft and input identity with each segment when it moves.
    const list = ref(null);
    const rows = ref([]);
    let rowId = 0;
    watch(
        () => segments.value.length,
        count => {
            while (rows.value.length < count) rows.value.push({ id: ++rowId });
            rows.value.length = count;
        },
        { immediate: true }
    );

    function sections(segment, index) {
        const prefix = `${props.testPrefix}-attribute${index ? `-segment-${index + 1}` : ''}`;
        const mode = {
            key: 'mode',
            type: 'select',
            label: '生成方式',
            help: getRuleModeHelp({ type: 'asPath', ...segment }),
            options: modes
        };
        const fields = [typeField, mode, ...(definition.fields[segment.mode] || [])].map(field => ({
            ...field,
            fullWidth: field.key === 'value',
            testId: `${prefix}-${field.key}-${field.type === 'select' ? 'select' : 'input'}`
        }));
        return [{ id: 'attributeRule', fields }];
    }
    function editorValue(segment, index) {
        const values =
            rows.value[index].draft ??
            (Array.isArray(segment.values) ? segment.values.join('\n') : String(segment.values));
        return { ...segment, values };
    }
    function save(next) {
        // Preserve the original single-segment shape and keep the prepend switch on the whole path.
        const { id, type, prependLocalAs } = props.rule;
        emit('update:rule', { id, type, prependLocalAs, ...(next.length === 1 ? next[0] : { segments: next }) });
    }
    function updateSegment(index, model) {
        const next = segments.value.slice();
        rows.value[index].draft = model.values;
        const values = model.values
            .split(/\r?\n/)
            .map(item => item.trim())
            .filter(Boolean);
        next[index] = { ...model, values };
        save(next);
    }
    async function addSegment() {
        save([...segments.value, { ...defaults }]);
        await nextTick();
        list.value?.lastElementChild?.querySelector('input[aria-label="属性值"]')?.focus();
    }
    function removeSegment(index) {
        rows.value.splice(index, 1);
        save(segments.value.filter((_segment, position) => position !== index));
    }
    function moveSegment(index, to) {
        const next = segments.value.slice();
        [next[index], next[to]] = [next[to], next[index]];
        [rows.value[index], rows.value[to]] = [rows.value[to], rows.value[index]];
        save(next);
    }
</script>

<style scoped>
    .path-toolbar,
    .prepend,
    .segment-header {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 12px;
    }
    .path-toolbar {
        flex-wrap: wrap;
        justify-content: space-between;
        margin-bottom: 10px;
    }
    .prepend {
        color: var(--nn-color-text-secondary);
    }
    .prepend-help {
        display: inline-flex;
        padding: 2px;
        background: transparent;
        border: 0;
        color: inherit;
        cursor: help;
    }
    .segments {
        margin: 0;
        padding: 0;
        list-style: none;
    }
    .segment-header {
        margin-bottom: 4px;
        padding-top: 6px;
        border-top: 1px solid var(--nn-color-border-light);
    }
    .segment-header strong {
        margin-right: auto;
        color: var(--nn-color-text-strong);
    }
    .segment-header :deep(.nn-button) {
        width: 24px;
        min-width: 0;
        padding: 0;
    }
    .segments :deep(.route-schema-fields) {
        grid-template-columns: repeat(auto-fit, minmax(min(100%, 175px), 1fr));
        column-gap: 10px;
    }
    .path-error {
        font-size: 12px;
        margin: 6px 0;
        color: var(--nn-color-error);
    }
</style>
