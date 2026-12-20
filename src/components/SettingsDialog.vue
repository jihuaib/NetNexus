<template>
    <nn-navigation-modal
        v-model:open="isOpen"
        v-model:active-key="activeKey"
        class="settings-dialog-modal"
        title="设置"
        :items="settingsNavigationItems"
        width="min(1400px, 80vw)"
        height="min(760px, calc(100vh - 32px))"
        @cancel="onClose"
    >
        <keep-alive>
            <component
                :is="currentSettingComponent"
                ref="currentSettingRef"
                @open-changelog="(version, info) => emit('open-changelog', version, info)"
            />
        </keep-alive>
    </nn-navigation-modal>
</template>

<script setup>
    import { ref, computed, inject, nextTick, watch } from 'vue';
    import { settingsNavigationIcons } from '../const/navigationIcons';

    import GeneralSettings from '../view/settings/GeneralSettings.vue';
    import ToolsSettings from '../view/settings/ToolsSettings.vue';
    import UpdateSettings from '../view/settings/UpdateSettings.vue';
    import FtpSettings from '../view/settings/FtpSettings.vue';
    import ApiSettings from '../view/settings/ApiSettings.vue';
    import DataSettings from '../view/settings/DataSettings.vue';
    import RuntimeSettings from '../view/settings/RuntimeSettings.vue';
    import TcpAoSettings from '../view/settings/TcpAoSettings.vue';
    import TcpMd5Settings from '../view/settings/TcpMd5Settings.vue';

    const props = defineProps({
        open: {
            type: Boolean,
            default: false
        }
    });

    const emit = defineEmits(['update:open', 'close', 'open-changelog']);

    // Use a local state instead of relying solely on the computed property
    const isOpen = ref(props.open);
    const session = inject('rustSession', null);

    // Update isOpen when props.open changes
    watch(
        () => props.open,
        newValue => {
            isOpen.value = newValue;
        }
    );

    // When isOpen changes, emit the update event
    watch(
        () => isOpen.value,
        newValue => {
            if (!newValue) {
                currentSettingRef.value?.wipePlaintextKeys?.();
                currentSettingRef.value?.pauseBackgroundWork?.();
            } else {
                nextTick(() => currentSettingRef.value?.resumeBackgroundWork?.());
            }
            emit('update:open', newValue);
        }
    );

    const navigationItems = Object.freeze([
        {
            key: 'general',
            label: '通用',
            description: '界面主题与运行日志',
            icon: settingsNavigationIcons.general
        },
        {
            key: 'tools',
            label: '工具',
            description: session?.status.value.mode === 'server' ? '字符串与报文历史记录' : '历史记录与 Wireshark 插件',
            icon: settingsNavigationIcons.tools
        },
        {
            key: 'ftp',
            label: 'FTP',
            description: 'FTP 用户记录存储',
            icon: settingsNavigationIcons.ftp
        },
        {
            key: 'api',
            label: 'API',
            description: 'HTTP API 与 Telnet CLI',
            icon: settingsNavigationIcons.externalApi
        },
        {
            key: 'data-management',
            label: '数据',
            description: 'BGP 与 BMP SQLite 数据库维护',
            icon: settingsNavigationIcons.dataManagement
        },
        {
            key: 'runtime',
            label: '运行时',
            description: 'YANG 编译器运行状态',
            icon: settingsNavigationIcons.runtime
        },
        {
            key: 'tcp-ao',
            label: 'TCP-AO',
            description: 'BMP/RPKI TCP-AO 密钥与轮换 Profile',
            icon: settingsNavigationIcons.tcpAo
        },
        {
            key: 'tcp-md5',
            label: 'TCP MD5',
            description: 'BMP 与 RPKI TCP MD5 对端与密钥 Profile',
            icon: settingsNavigationIcons.tcpMd5
        },
        {
            key: 'update',
            label: '更新',
            description: '版本检查、下载与安装',
            icon: settingsNavigationIcons.update
        }
    ]);
    const settingsNavigationItems = session
        ? navigationItems.filter(
              item =>
                  ['general', 'tools', 'ftp', 'api', 'data-management', 'runtime'].includes(item.key) ||
                  (session.status.value.mode === 'desktop' && item.key === 'update') ||
                  ((session.status.value.mode === 'desktop' || session.status.value.tcpAuthentication) &&
                      ['tcp-ao', 'tcp-md5'].includes(item.key))
          )
        : navigationItems;

    const settingComponents = Object.freeze({
        general: GeneralSettings,
        tools: ToolsSettings,
        ftp: FtpSettings,
        api: ApiSettings,
        'data-management': DataSettings,
        runtime: RuntimeSettings,
        'tcp-ao': TcpAoSettings,
        'tcp-md5': TcpMd5Settings,
        update: UpdateSettings
    });

    const activeKey = ref('general');
    const currentSettingRef = ref(null);

    const currentSettingComponent = computed(() => settingComponents[activeKey.value] || GeneralSettings);

    const wipeCurrentPlaintext = () => {
        currentSettingRef.value?.wipePlaintextKeys?.();
    };

    const onClose = () => {
        wipeCurrentPlaintext();
        isOpen.value = false;
        emit('close');
    };

    const openDialog = (category = 'general') => {
        activeKey.value = settingsNavigationItems.some(item => item.key === category) ? category : 'general';
        isOpen.value = true;
    };

    // 暴露方法给父组件
    defineExpose({
        openDialog
    });
</script>

<style scoped>
    :global(.settings-dialog-modal .nn-modal-content) {
        padding: 0 !important;
    }

    :global(.settings-dialog-modal .nn-modal-body) {
        flex: 1 1 0 !important;
        min-height: 0 !important;
        max-height: none !important;
        padding: 0 !important;
        overflow: hidden !important;
    }

    :global(.settings-dialog-modal .nn-navigation-modal-rail) {
        width: 160px;
        flex-basis: 160px;
    }

    @media (max-width: 680px) {
        :global(.settings-dialog-modal .nn-navigation-modal-rail) {
            width: 100%;
            flex-basis: auto;
        }
    }
</style>
