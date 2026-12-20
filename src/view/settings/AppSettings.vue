<template>
    <div class="nn-main-container">
        <div class="content-container">
            <GeneralSettings />
            <ToolsSettings />
            <FtpSettings />
            <ApiSettings />
            <DataSettings />
            <RuntimeSettings />
            <nn-card v-if="status.mode === 'desktop' || status.tcpAuthentication" title="BMP 与 RPKI 的 TCP 认证">
                <nn-space>
                    <nn-button @click="emit('open-settings', 'tcp-ao')">TCP-AO 设置</nn-button>
                    <nn-button @click="emit('open-settings', 'tcp-md5')">TCP MD5 设置</nn-button>
                </nn-space>
            </nn-card>
        </div>
    </div>
</template>

<script setup>
    import { inject } from 'vue';
    import GeneralSettings from './GeneralSettings.vue';
    import ToolsSettings from './ToolsSettings.vue';
    import FtpSettings from './FtpSettings.vue';
    import ApiSettings from './ApiSettings.vue';
    import DataSettings from './DataSettings.vue';
    import RuntimeSettings from './RuntimeSettings.vue';

    const emit = defineEmits(['open-settings']);
    const { status } = inject('rustSession');
</script>
