<template>
    <div ref="panel" class="nlri-editor">
        <nn-form
            layout="vertical"
            :class="{
                'evpn-controls': controls.some(field => field.key === 'encapsulationType'),
                'ls-policy-controls': controls.some(field => field.key === 'headend')
            }"
        >
            <RouteSchemaForm
                :model-value="config"
                :sections="[{ id: 'nlri-controls', fields: controls }]"
                :errors="errors"
                :disabled="disabled"
                @update:model-value="value => $emit('update:config', value)"
            />
        </nn-form>
        <BgpNlriFieldEditor
            v-for="field in scalarFields"
            :key="field.key"
            v-model:expanded="expanded[field.key]"
            :config="config"
            :field="field"
            :sr-policy="srPolicy"
            :errors="errors"
            :disabled="disabled"
            :test-prefix="testPrefix"
            @update:config="value => $emit('update:config', value)"
        />
        <BgpReporterEditor
            v-if="isUnreachabilityFamily(config.addressFamily)"
            :reporters="config.reporters"
            :test-prefix="testPrefix"
            :disabled="disabled"
            :error="errors.reporters"
            @update:reporters="reporters => $emit('update:config', { ...config, reporters })"
        />
        <BgpNlriFieldEditor
            v-for="field in ruleFields"
            :key="field.rule.id"
            v-model:expanded="expanded[field.key]"
            :config="config"
            :field="field"
            :errors="errors"
            :disabled="disabled"
            :test-prefix="testPrefix"
            @update:config="value => $emit('update:config', value)"
            @remove="$emit('remove-rule', field.rule.id)"
        />
        <div v-if="available.length" class="nlri-add-fields">
            <nn-button
                v-for="entry in available"
                :key="entry.type"
                size="small"
                :disabled="disabled"
                :data-testid="`${testPrefix}-nlri-add-${entry.type}`"
                @click="$emit('add-rule', entry.type)"
            >
                <template #icon><PlusOutlined /></template>
                {{ entry.label }}
            </nn-button>
        </div>
    </div>
</template>

<script setup>
    import { computed, nextTick, reactive, ref } from 'vue';
    import { PlusOutlined } from 'netnexus-ui/icons';
    import nlri from '../../shared/bgpNlriSequence.js';
    import { isUnreachabilityFamily } from '../const/bgpConst';
    import { isLinkStateRoute } from '../view/bgp/bgpLinkStateSchema';
    import { ATTRIBUTE_CATALOG, isAttributeRuleRequired } from '../view/bgp/bgpAttributeRules';
    import RouteSchemaForm from './RouteSchemaForm.vue';
    import BgpNlriFieldEditor from './BgpNlriFieldEditor.vue';
    import BgpReporterEditor from './BgpReporterEditor.vue';

    const props = defineProps({
        config: { type: Object, required: true },
        fields: { type: Array, required: true },
        rules: { type: Array, required: true },
        available: { type: Array, required: true },
        errors: { type: Object, required: true },
        disabled: Boolean,
        srPolicy: Boolean,
        testPrefix: { type: String, required: true }
    });
    defineEmits(['update:config', 'add-rule', 'remove-rule']);
    const panel = ref(null);
    const expanded = reactive({});
    const definitions = computed(() => (isLinkStateRoute(props.config) ? [] : nlri.getNlriFields(props.config)));
    const scalarFields = computed(() =>
        props.fields.flatMap(field => {
            const definition = definitions.value.find(entry => !entry.ruleType && entry.key === field.key);
            return definition ? [{ ...field, modes: definition.modes }] : [];
        })
    );
    const controls = computed(() => {
        const plain = props.fields.filter(
            field => field.type !== 'reporters' && !scalarFields.value.some(entry => entry.key === field.key)
        );
        return [...plain.filter(field => field.key === 'count'), ...plain.filter(field => field.key !== 'count')];
    });
    const ruleFields = computed(() =>
        props.rules.map(rule => {
            const definition = definitions.value.find(entry => entry.ruleType === rule.type);
            const catalog = ATTRIBUTE_CATALOG.find(entry => entry.type === rule.type);
            return {
                key: definition?.key || rule.type,
                label: definition?.label || catalog.label,
                help: catalog.description,
                modes: definition?.modes || catalog.modes,
                removable: !isAttributeRuleRequired(rule, props.config),
                rule
            };
        })
    );
    async function focus(path) {
        const parts = path.split('.');
        const [fieldKey, option] = ['srPolicyPatterns', 'nlriPatterns'].includes(parts[0]) ? parts.slice(1) : parts;
        if (option === 'repeat' || option === 'cycle') expanded[fieldKey] = true;
        await nextTick();
        const field = [...props.fields, ...ruleFields.value].find(item => item.key === fieldKey);
        const testId = option ? `${props.testPrefix}-route-${fieldKey}-${option}` : field?.testId;
        const target =
            (testId && panel.value?.querySelector(`[data-testid="${CSS.escape(testId)}"]`)) ||
            panel.value?.querySelector(
                `[data-nlri-field="${CSS.escape(fieldKey)}"] input, [data-nlri-field="${CSS.escape(fieldKey)}"] button`
            );
        target?.focus();
    }
    defineExpose({ focus });
</script>

<style scoped>
    .nlri-editor {
        min-width: 0;
    }
    .nlri-editor > .nn-form :deep(.route-schema-fields) {
        grid-template-columns: repeat(auto-fit, minmax(min(135px, 100%), 1fr));
    }
    .nlri-editor > .evpn-controls :deep(.route-schema-fields),
    .nlri-editor > .ls-policy-controls :deep(.route-schema-fields) {
        display: flex;
        flex-wrap: wrap;
        column-gap: 10px;
    }
    .evpn-controls :deep(.route-schema-field),
    .ls-policy-controls :deep(.route-schema-field) {
        flex: 1 1 90px;
        min-width: 0;
    }
    .ls-policy-controls :deep(.route-schema-field:nth-child(n + 3)) {
        flex-basis: 145px;
    }
    .evpn-controls :deep(.route-schema-field:nth-child(2)),
    .ls-policy-controls :deep(.route-schema-field:nth-child(2)) {
        flex: 2 1 236px;
    }
    .nlri-editor > .nn-form :deep(.route-schema-field:only-child) {
        max-width: 145px;
    }
    .nlri-add-fields {
        display: flex;
        flex-wrap: wrap;
        gap: 6px;
        margin-top: 10px;
    }
</style>
