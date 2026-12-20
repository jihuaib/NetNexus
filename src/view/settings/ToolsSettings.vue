<template>
    <nn-settings class="tools-settings">
        <nn-settings-section title="字符串生成" description="控制字符串生成器保留的历史记录数量。">
            <nn-settings-item
                title="历史记录最大存储条数"
                label-for="tools-string-history-limit"
                align="center"
                :actions-width="180"
            >
                <template #actions>
                    <nn-input-number
                        id="tools-string-history-limit"
                        v-model:value="settingsForm.stringGenerator.maxStringHistory"
                        :min="10"
                        :max="1000"
                        style="width: 100%"
                    />
                </template>
            </nn-settings-item>
        </nn-settings-section>

        <nn-settings-section title="报文解析" description="控制报文解析器保留的历史记录数量。">
            <nn-settings-item
                title="历史记录最大存储条数"
                label-for="tools-packet-history-limit"
                align="center"
                :actions-width="180"
            >
                <template #actions>
                    <nn-input-number
                        id="tools-packet-history-limit"
                        v-model:value="settingsForm.packetParser.maxMessageHistory"
                        :min="10"
                        :max="1000"
                        style="width: 100%"
                    />
                </template>
            </nn-settings-item>
        </nn-settings-section>

        <nn-settings-section
            v-if="wiresharkAvailable"
            title="Wireshark"
            description="管理 BMP draft-20 Lua 插件及 TShark 检测状态。"
        >
            <div class="wireshark-plugin-panel">
                <nn-descriptions size="small" :column="1" bordered>
                    <nn-descriptions-item label="BMP draft-20 Lua插件">
                        <nn-space wrap>
                            <nn-tag :color="wiresharkPluginTag.color">{{ wiresharkPluginTag.text }}</nn-tag>
                            <span class="plugin-path">{{ wiresharkPluginStatus.installedPath || '-' }}</span>
                        </nn-space>
                    </nn-descriptions-item>
                    <nn-descriptions-item label="TShark">
                        <span class="plugin-path">
                            {{ wiresharkPluginStatus.tsharkPath || '未检测到，使用默认插件目录' }}
                        </span>
                    </nn-descriptions-item>
                </nn-descriptions>
                <nn-space wrap class="plugin-actions">
                    <nn-button
                        type="primary"
                        :loading="wiresharkAction === 'install'"
                        :disabled="!!wiresharkAction"
                        @click="runWireshark('install')"
                    >
                        安装/更新插件
                    </nn-button>
                    <nn-button
                        danger
                        :loading="wiresharkAction === 'uninstall'"
                        :disabled="!!wiresharkAction || !wiresharkPluginStatus.installed"
                        @click="runWireshark('uninstall')"
                    >
                        卸载插件
                    </nn-button>
                    <nn-button
                        :loading="wiresharkAction === 'open'"
                        :disabled="!!wiresharkAction"
                        @click="runWireshark('open')"
                    >
                        打开插件目录
                    </nn-button>
                    <nn-button
                        :loading="wiresharkAction === 'refresh'"
                        :disabled="!!wiresharkAction"
                        @click="runWireshark('refresh')"
                    >
                        刷新状态
                    </nn-button>
                </nn-space>
            </div>
        </nn-settings-section>

        <div class="settings-page-actions">
            <nn-button type="primary" @click="saveSettings">保存设置</nn-button>
        </div>
    </nn-settings>
</template>

<script setup>
    import { useToolsPlatform } from '../../platform/tools';
    import { computed, ref, onMounted, onActivated, onDeactivated } from 'vue';
    import { notify } from '../../utils/notify';
    import { DEFAULT_TOOLS_SETTINGS } from '../../const/toolsConst';

    const { commonApi, session, wiresharkAvailable } = useToolsPlatform();
    const settingsForm = ref({
        packetParser: {
            maxMessageHistory: DEFAULT_TOOLS_SETTINGS.packetParser.maxMessageHistory
        },
        stringGenerator: {
            maxStringHistory: DEFAULT_TOOLS_SETTINGS.stringGenerator.maxStringHistory
        }
    });
    const wiresharkPluginStatus = ref({});
    const wiresharkAction = ref('');
    const wiresharkFailed = ref(false);

    const wiresharkPluginTag = computed(() => {
        if (wiresharkFailed.value) return { color: 'red', text: '状态未知，请刷新' };
        const status = wiresharkPluginStatus.value || {};
        if (!Object.keys(status).length) {
            return {
                color: 'default',
                text: '检测中'
            };
        }
        if (!status.sourceExists) {
            return {
                color: 'red',
                text: '资源缺失'
            };
        }
        if (status.upToDate) {
            return {
                color: 'green',
                text: '已安装'
            };
        }
        if (status.installed) {
            return {
                color: 'orange',
                text: '需更新'
            };
        }
        return {
            color: 'default',
            text: '未安装'
        };
    });

    // 获取设置
    const getSettings = async () => {
        try {
            const settings = await commonApi.getToolsSettings();
            if (settings.status === 'error') notify.error(settings.msg || '获取工具设置失败');
            if (settings.status === 'success' && settings.data) {
                if (settings.data.packetParser) {
                    settingsForm.value.packetParser = settings.data.packetParser;
                }
                if (settings.data.stringGenerator) {
                    settingsForm.value.stringGenerator = settings.data.stringGenerator;
                }
            }
        } catch (error) {
            console.error('获取工具设置失败', error);
        }
    };

    // 保存设置
    const saveSettings = async () => {
        try {
            const payload = JSON.parse(JSON.stringify(settingsForm.value));
            const result = await commonApi.saveToolsSettings(payload);
            if (result?.status === 'error') throw new Error(result.msg);
            notify.success('设置已保存');
        } catch (error) {
            console.error('保存设置失败', error);
            notify.error(error.message || '保存设置失败');
        }
    };

    const wiresharkOperations = {
        refresh: {
            run: () => commonApi.getWiresharkBmpPluginStatus(),
            failure: '获取Wireshark插件状态失败'
        },
        install: {
            run: () => commonApi.installWiresharkBmpPlugin(),
            failure: '安装Wireshark插件失败',
            success: '插件已安装，重启Wireshark后生效'
        },
        uninstall: {
            run: () => commonApi.uninstallWiresharkBmpPlugin(),
            failure: '卸载Wireshark插件失败',
            success: '插件已卸载，重启Wireshark后生效'
        },
        open: {
            run: () => commonApi.openWiresharkPluginDirectory(),
            failure: '打开Wireshark插件目录失败'
        }
    };

    const runWireshark = async action => {
        if (!wiresharkAvailable || wiresharkAction.value) return;
        wiresharkAction.value = action;
        const operation = wiresharkOperations[action];
        try {
            const result = await operation.run();
            if (result?.status !== 'success' || !result.data) throw new Error(result?.msg || operation.failure);
            wiresharkPluginStatus.value = result.data;
            wiresharkFailed.value = false;
            if (operation.success) notify.success(operation.success);
        } catch (error) {
            wiresharkFailed.value = true;
            notify.error(error.message || operation.failure);
        } finally {
            wiresharkAction.value = '';
        }
    };

    let active = false;
    const resumeBackgroundWork = () => {
        if (!session || !wiresharkAvailable || active) return;
        active = true;
        runWireshark('refresh');
    };
    const pauseBackgroundWork = () => {
        active = false;
    };
    onMounted(() => {
        getSettings();
        if (session) resumeBackgroundWork();
        else runWireshark('refresh');
    });
    onActivated(resumeBackgroundWork);
    onDeactivated(pauseBackgroundWork);
    defineExpose({ pauseBackgroundWork, resumeBackgroundWork });
</script>

<style scoped>
    .tools-settings {
        max-width: 100%;
    }

    .wireshark-plugin-panel {
        margin-bottom: 24px;
    }

    .plugin-actions {
        margin-top: 12px;
    }

    .plugin-path {
        max-width: 720px;
        word-break: break-all;
        color: var(--nn-color-text-secondary);
        font-size: 12px;
    }
</style>
