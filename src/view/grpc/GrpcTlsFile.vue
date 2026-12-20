<template>
    <nn-input v-if="!choose" :value="value" :placeholder="placeholder" @update:value="emit('update:value', $event)" />
    <div v-else class="tls-picker">
        <nn-input :value="value" readonly :placeholder="placeholder" :disabled="disabled" />
        <nn-button :disabled="disabled" @click="select">选择文件</nn-button>
        <nn-button v-if="value" :disabled="disabled" @click="emit('update:value', '')">清除</nn-button>
    </div>
</template>

<script setup>
    import { notify } from '../../utils/notify';

    const props = defineProps({
        value: { type: String, default: '' },
        placeholder: { type: String, default: '' },
        choose: { type: Function, default: null },
        disabled: Boolean
    });
    const emit = defineEmits(['update:value']);
    async function select() {
        try {
            const name = await props.choose();
            if (name) emit('update:value', name);
        } catch (error) {
            notify.error(error.message);
        }
    }
</script>

<style scoped>
    .tls-picker {
        display: flex;
        align-items: center;
        gap: 8px;
    }
</style>
