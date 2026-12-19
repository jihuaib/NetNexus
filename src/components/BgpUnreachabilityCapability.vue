<template>
    <nn-form-item label="不可达能力" :validate-status="error ? 'error' : ''" :help="error || undefined">
        <nn-form-item-rest>
            <nn-space size="middle">
                <nn-checkbox
                    :checked="modelValue.enabled"
                    :data-testid="`${testPrefix}-enabled`"
                    @update:checked="update('enabled', $event)"
                >
                    OPEN 通告
                </nn-checkbox>
                <nn-space>
                    <label :for="`${testPrefix}-code`">Code</label>
                    <nn-input
                        :id="`${testPrefix}-code`"
                        :data-testid="`${testPrefix}-code`"
                        :value="modelValue.code"
                        :status="error ? 'error' : ''"
                        :disabled="!modelValue.enabled"
                        style="width: 82px"
                        inputmode="numeric"
                        placeholder="1–255"
                        @update:value="update('code', $event)"
                    />
                </nn-space>
                <nn-checkbox
                    :checked="modelValue.aggregation"
                    :data-testid="`${testPrefix}-aggregation`"
                    :disabled="!modelValue.enabled"
                    @update:checked="update('aggregation', $event)"
                >
                    A 位设为 1
                </nn-checkbox>
                <span class="hint">仅影响 OPEN 报文，路由按配置发送全部 Reporter。</span>
            </nn-space>
        </nn-form-item-rest>
    </nn-form-item>
</template>

<script setup>
    const props = defineProps({
        modelValue: { type: Object, required: true },
        testPrefix: { type: String, required: true },
        error: { type: String, default: '' }
    });
    const emit = defineEmits(['update:modelValue']);
    const update = (key, value) => emit('update:modelValue', { ...props.modelValue, [key]: value });
</script>

<style scoped>
    .hint {
        color: var(--nn-color-text-secondary);
        font-size: 12px;
    }
</style>
