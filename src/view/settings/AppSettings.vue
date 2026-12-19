<template>
    <div class="nn-main-container">
        <div class="content-container">
            <nn-card v-if="route.path === '/about'" title="NetNexus">
                <nn-descriptions :column="1" bordered>
                    <nn-descriptions-item label="运行模式">
                        {{ desktop ? 'Tauri 2 桌面版' : '浏览器' }}
                    </nn-descriptions-item>
                    <nn-descriptions-item label="服务版本">{{ status.version }}</nn-descriptions-item>
                    <nn-descriptions-item label="服务地址">{{ origin }}</nn-descriptions-item>
                    <nn-descriptions-item label="实例 ID">{{ status.instanceId }}</nn-descriptions-item>
                </nn-descriptions>
            </nn-card>
            <template v-else>
                <GeneralSettings />
                <ToolsSettings />
                <FtpSettings />
                <ApiSettings />
                <DataSettings />
            </template>
        </div>
    </div>
</template>

<script setup>
    import { inject } from 'vue';
    import { useRoute } from 'vue-router';
    import GeneralSettings from './GeneralSettings.vue';
    import ToolsSettings from './ToolsSettings.vue';
    import FtpSettings from './FtpSettings.vue';
    import ApiSettings from './ApiSettings.vue';
    import DataSettings from './DataSettings.vue';

    const { status } = inject('rustSession');
    const route = useRoute();
    const desktop = status.value.mode === 'desktop';
    const origin = location.origin;
</script>
