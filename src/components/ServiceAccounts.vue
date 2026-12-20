<template>
    <div class="accounts">
        <input ref="picker" type="file" accept=".json,application/json" hidden @change="select" />
        <nn-button :disabled="disabled" @click="picker.click()">选择 JSON 文件</nn-button>
        <span v-if="file">{{ file.name }}</span>
        <nn-button v-if="file" type="link" @click="emit('update:file', null)">取消选择</nn-button>
        <span v-else class="nn-helper-text">
            {{ saved ? '已加密保存，选新文件可替换账号和客户端' : '未选择时使用示例账号，仅供隔离测试' }}
        </span>
    </div>
</template>

<script setup>
    import { ref } from 'vue';
    defineProps({ file: { type: Object, default: null }, saved: Boolean, disabled: Boolean });
    const emit = defineEmits(['update:file']);
    const picker = ref(null);
    function select(event) {
        const file = event.target.files[0];
        if (file) emit('update:file', file);
        event.target.value = '';
    }
</script>

<style scoped>
    .accounts {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 8px;
        overflow-wrap: anywhere;
    }
</style>
