<template>
    <nn-card v-if="route.path === '/about'" title="NetNexus">
        <nn-descriptions :column="1" bordered>
            <nn-descriptions-item label="运行模式">{{ desktop ? 'Tauri 2 桌面版' : '浏览器' }}</nn-descriptions-item>
            <nn-descriptions-item label="服务版本">{{ status.version }}</nn-descriptions-item>
            <nn-descriptions-item label="服务地址">{{ origin }}</nn-descriptions-item>
            <nn-descriptions-item label="实例 ID">{{ status.instanceId }}</nn-descriptions-item>
        </nn-descriptions>
    </nn-card>
    <nn-card v-else title="界面主题">
        <nn-radio-group
            :value="themePreset"
            aria-label="界面主题"
            :disabled="saving"
            @change="saveTheme($event.target.value)"
        >
            <nn-radio-button v-for="preset in APP_THEME_PRESET_OPTIONS" :key="preset.value" :value="preset.value">
                {{ preset.label }}
            </nn-radio-button>
        </nn-radio-group>
        <p class="nn-helper-text">主题自动保存到当前服务实例。</p>
        <p v-if="desktop" class="nn-helper-text">窗口管理和本地文件操作可通过桌面菜单使用。</p>
    </nn-card>
</template>

<script setup>
    import { inject, ref } from 'vue';
    import { useRoute } from 'vue-router';
    import { APP_THEME_PRESET_OPTIONS, getThemeState, setThemePreset } from 'netnexus-ui/theme';
    import { notify } from '../utils/notify';

    const { status, request } = inject('rustSession');
    const { themePreset } = getThemeState();
    const route = useRoute();
    const saving = ref(false);
    const desktop = status.value.mode === 'desktop';
    const origin = location.origin;

    async function saveTheme(theme) {
        saving.value = true;
        try {
            await request('/preferences', 'PUT', { theme });
            setThemePreset(theme);
            notify.success('主题已保存');
        } catch (error) {
            notify.error(error.message);
        } finally {
            saving.value = false;
        }
    }
</script>

<style scoped>
    p {
        margin-top: 12px;
    }
</style>
