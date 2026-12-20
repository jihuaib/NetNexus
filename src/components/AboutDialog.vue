<template>
    <nn-modal
        open
        title="关于 NetNexus"
        class="about-dialog"
        width="min(560px, calc(100vw - 32px))"
        :z-index="1050"
        @cancel="emit('close')"
    >
        <nn-descriptions :column="1" bordered size="small">
            <nn-descriptions-item label="运行模式">{{ desktop ? 'Tauri 2 桌面版' : '浏览器' }}</nn-descriptions-item>
            <nn-descriptions-item label="服务版本">{{ status.version }}</nn-descriptions-item>
            <nn-descriptions-item label="作者">{{ author.name }}</nn-descriptions-item>
            <nn-descriptions-item label="邮箱">{{ author.email }}</nn-descriptions-item>
            <nn-descriptions-item label="许可证">{{ license }}</nn-descriptions-item>
            <template v-if="info">
                <nn-descriptions-item label="构建环境">{{ info.debug ? '开发环境' : '生产环境' }}</nn-descriptions-item>
                <nn-descriptions-item :label="desktop ? '操作系统' : '服务端操作系统'">
                    {{ platform }}
                </nn-descriptions-item>
                <nn-descriptions-item :label="desktop ? 'CPU 架构' : '服务端 CPU 架构'">
                    {{ info.arch }}
                </nn-descriptions-item>
                <nn-descriptions-item label="Rust 编译器">{{ info.rustc }}</nn-descriptions-item>
                <nn-descriptions-item v-if="info.webview" label="Tauri">{{ info.webview.tauri }}</nn-descriptions-item>
                <nn-descriptions-item v-if="info.webview" :label="info.webview.engine">
                    {{ info.webview.version || '版本未知' }}
                </nn-descriptions-item>
            </template>
            <nn-descriptions-item label="服务地址">{{ origin }}</nn-descriptions-item>
            <nn-descriptions-item label="实例 ID">{{ status.instanceId }}</nn-descriptions-item>
        </nn-descriptions>
        <nn-space v-if="error">
            <span>无法读取运行环境。{{ error }}</span>
            <nn-button @click="load">重试</nn-button>
        </nn-space>
        <template #footer>
            <nn-button @click="emit('open-changelog', status.version)">查看更新日志</nn-button>
            <nn-button type="primary" @click="emit('close')">确定</nn-button>
        </template>
    </nn-modal>
</template>

<script setup>
    import { computed, inject, onMounted, ref } from 'vue';
    import { author, license } from '../../package.json';

    const emit = defineEmits(['close', 'open-changelog']);
    const { status, settings } = inject('rustSession');
    const desktop = status.value.mode === 'desktop';
    const origin = location.origin;
    const info = ref(null);
    const error = ref('');
    const platforms = { macos: 'macOS', linux: 'Linux', windows: 'Windows' };
    const platform = computed(() => platforms[info.value.platform] || info.value.platform);

    const load = async () => {
        error.value = '';
        try {
            info.value = await settings.getAbout();
        } catch (cause) {
            error.value = cause.message;
        }
    };
    onMounted(load);
</script>

<style scoped>
    :global(.about-dialog .nn-modal-body) {
        max-height: calc(100vh - 150px);
        overflow-y: auto;
        overflow-wrap: anywhere;
    }
</style>
