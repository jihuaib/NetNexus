<template>
    <nn-form
        layout="vertical"
        class="nlri-field-form"
        :data-nlri-field="field.key"
        :aria-label="`${field.label} 取值规则`"
    >
        <div v-if="field.rule" class="rule-heading">
            <strong>{{ field.label }}</strong>
            <nn-button
                v-if="field.removable"
                type="text"
                size="small"
                :disabled="readOnly"
                :aria-label="`移除 ${field.label}`"
                :data-testid="fieldId('remove')"
                @click="$emit('remove')"
            >
                <template #icon><DeleteOutlined /></template>
            </nn-button>
        </div>
        <RouteSchemaForm
            :model-value="model"
            :sections="[{ id: field.key, fields: baseFields }]"
            :errors="fieldErrors"
            :disabled="readOnly"
            @update:model-value="update"
        />
        <template v-if="pattern.mode !== 'fixed'">
            <button
                type="button"
                class="advanced-toggle"
                :aria-expanded="advancedOpen"
                :aria-controls="fieldId('details')"
                :data-testid="fieldId('advanced')"
                @click="$emit('update:expanded', !advancedOpen)"
            >
                {{ advancedLabel }}
            </button>
            <div v-if="advancedOpen" :id="fieldId('details')" class="advanced-fields">
                <RouteSchemaForm
                    :model-value="model"
                    :sections="[{ id: 'repeat', fields: advancedFields }]"
                    :errors="fieldErrors"
                    :disabled="readOnly"
                    @update:model-value="update"
                />
            </div>
        </template>
    </nn-form>
</template>

<script setup>
    import { computed, ref } from 'vue';
    import { DeleteOutlined } from 'netnexus-ui/icons';
    import nlriSequence from '../../shared/bgpNlriSequence.js';
    import { getAttributeRuleFields } from '../view/bgp/bgpAttributeRules';
    import { isSchemaFieldDisabled } from '../utils/schemaForm';
    import { BGP_ADDR_FAMILY } from '../const/bgpConst';
    import RouteSchemaForm from './RouteSchemaForm.vue';

    const props = defineProps({
        config: { type: Object, required: true },
        field: { type: Object, required: true },
        srPolicy: Boolean,
        expanded: Boolean,
        errors: { type: Object, required: true },
        disabled: Boolean,
        testPrefix: { type: String, required: true }
    });
    const emit = defineEmits(['update:config', 'update:expanded', 'remove']);
    const modeLabels = { fixed: '固定', increment: '递增', list: '值列表', random: '随机', rangeIncrement: '区间递增' };
    const fieldId = key => `${props.testPrefix}-route-${props.field.key}-${key}`;
    const readOnly = computed(() => props.disabled || isSchemaFieldDisabled(props.field, props.config));
    const patternKey = computed(() => (props.srPolicy ? 'srPolicyPatterns' : 'nlriPatterns'));
    const pattern = computed(() => nlriSequence.getNlriPattern(props.config, props.field.key));
    // Keep the final newline while editing, without introducing empty entries in the saved list.
    const listDraft = ref(null);
    const savedList = computed(() =>
        Array.isArray(pattern.value.values) ? pattern.value.values.join('\n') : String(pattern.value.values ?? '')
    );
    const model = computed(() => ({
        ...props.config,
        ...pattern.value,
        values: listDraft.value?.saved === savedList.value ? listDraft.value.text : savedList.value
    }));
    const fieldErrors = computed(() => {
        const prefix = `${patternKey.value}.${props.field.key}`;
        const rule = props.field.rule;
        const ruleError = rule && (props.errors[`rule:${rule.id}`] || props.errors[`nlriRules.${rule.id}`]);
        const { mode } = pattern.value;
        const visibleKey =
            mode === 'list'
                ? 'values'
                : mode === 'random'
                  ? 'min'
                  : rule
                    ? mode === 'fixed'
                        ? 'value'
                        : 'start'
                    : props.field.key;
        return Object.fromEntries(
            [props.field.key, 'mode', 'start', 'value', 'base', 'min', 'max', 'values', 'step', 'repeat', 'cycle'].map(
                key => [
                    key,
                    props.errors[`${prefix}.${key}`] ||
                        (rule && props.errors[`nlriRules.${rule.id}.${key}`]) ||
                        (key === 'mode' ? ruleError : '') ||
                        (key === visibleKey ? props.errors[props.field.key] : '')
                ]
            )
        );
    });
    const advancedOpen = computed(() => Boolean(props.expanded || fieldErrors.value.repeat || fieldErrors.value.cycle));
    const advancedLabel = computed(() => {
        const parts = [];
        if (Number(pattern.value.repeat) > 1) parts.push(`每个值用 ${pattern.value.repeat} 条`);
        if (Number(pattern.value.cycle) > 0) parts.push(`每 ${pattern.value.cycle} 个值循环`);
        return parts.join(' · ') || '重复与循环';
    });
    const input = (key, label, options = {}) => ({ key, label, type: 'input', testId: fieldId(key), ...options });
    const baseFields = computed(() => {
        const { field, config } = props;
        const { mode } = pattern.value;
        const modeField = input('mode', '取值方式', {
            type: 'select',
            help: field.rule ? field.help : '',
            options: field.modes.map(value => ({ value, label: modeLabels[value] || value }))
        });
        if (field.rule) {
            const fields = getAttributeRuleFields({ ...field.rule, mode }, config).map(item => ({
                ...item,
                testId: fieldId(item.key)
            }));
            return [modeField, ...fields];
        }
        // Show the field name on every row, including when a list or range supplies the values.
        const modeAsTitle = { ...modeField, label: field.label };
        if (mode === 'list')
            return [modeAsTitle, input('values', '值列表', { type: 'textarea', help: '每行一个值，按顺序取值。' })];
        if (mode === 'random') return [modeAsTitle, input('min', '最小值'), input('max', '最大值')];
        return [
            field,
            modeField,
            ...(mode === 'increment' || mode === 'rangeIncrement'
                ? [input('step', '步长', { help: field.key === 'prefix' ? '每次递增的子网数。' : '每次递增的数值。' })]
                : [])
        ];
    });
    const advancedFields = computed(() => [
        input('repeat', '每个值使用条数', { help: '连续多少条路由使用同一个值。' }),
        input('cycle', '循环取值数', { help: '取多少个值后从头开始。0 表示使用当前方式的完整序列。' })
    ]);
    const update = values => {
        if (readOnly.value) return;
        const key = Object.keys(values).find(key => values[key] !== model.value[key]);
        if (!key) return;
        const { field, config } = props;
        let value = values[key];
        const seed =
            key === 'mode' && value === 'random' && config.nlriSeed === undefined
                ? { nlriSeed: crypto.getRandomValues(new Uint32Array(1))[0] }
                : {};
        if (key === 'values') {
            const text = value;
            value = value
                .split(/\r?\n/)
                .map(item => item.trim())
                .filter(Boolean);
            listDraft.value = { text, saved: value.join('\n') };
        }
        if (field.rule) {
            emit('update:config', {
                ...config,
                ...seed,
                nlriRules: config.nlriRules.map(rule =>
                    rule.id === field.rule.id ? { ...pattern.value, [key]: value } : rule
                )
            });
            return;
        }
        if (key === field.key) {
            emit('update:config', { ...config, [key]: value });
            return;
        }
        const nextPattern = { ...config[patternKey.value]?.[field.key], [key]: value };
        if (key === 'mode' && value === 'random') {
            nextPattern.min ??= config[field.key];
            nextPattern.max ??= config[field.key];
        }
        if (key === 'mode' && value === 'list')
            nextPattern.values ??= [String(config[field.key] ?? '')].filter(Boolean);
        const nextConfig = {
            ...config,
            ...seed,
            [patternKey.value]: { ...config[patternKey.value], [field.key]: nextPattern }
        };
        if (
            field.key === 'prefix' &&
            [BGP_ADDR_FAMILY.IPV4_QP, BGP_ADDR_FAMILY.IPV6_QP].includes(Number(config.addressFamily))
        ) {
            if (key === 'mode')
                nextConfig.ipGenerationMode =
                    value === 'rangeIncrement' ? value : value === 'increment' ? 'increment' : 'fixed';
            if (key === 'mode' && value === 'rangeIncrement') {
                nextConfig.mask = '128';
                nextConfig.nlriPatterns.mask = { ...nextConfig.nlriPatterns.mask, mode: 'fixed' };
            }
            if (key === 'step') nextConfig.ipStep = value;
        }
        emit('update:config', nextConfig);
    };
</script>
<style scoped>
    .nlri-field-form {
        min-width: 0;
        padding: 8px 0;
        border-top: 1px solid var(--nn-color-border-light);
    }
    .nlri-field-form :deep(.route-schema-fields) {
        display: flex;
        flex-wrap: wrap;
        gap: 4px 10px;
    }
    .nlri-field-form :deep(.route-schema-field) {
        flex: 1 1 68px;
        margin-bottom: 0;
    }
    .nlri-field-form :deep(.route-schema-field:first-child) {
        flex: 2 1 130px;
    }
    .nlri-field-form :deep(.route-schema-field.wide-field) {
        flex-basis: 100%;
    }
    .rule-heading {
        display: flex;
        align-items: center;
        justify-content: space-between;
        font-size: 13px;
        margin-bottom: 4px;
    }
    .advanced-toggle {
        display: inline-flex;
        align-items: center;
        gap: 5px;
        padding: 4px 0;
        border: none;
        background: none;
        color: var(--nn-color-text-info);
        font: inherit;
        font-size: 12px;
        cursor: pointer;
    }
    .advanced-toggle::before {
        content: '▸';
    }
    .advanced-toggle[aria-expanded='true']::before {
        content: '▾';
    }
    .advanced-fields {
        margin-top: 4px;
        padding: 6px 8px;
        border-radius: 4px;
        background: var(--nn-color-bg-muted);
    }
</style>
