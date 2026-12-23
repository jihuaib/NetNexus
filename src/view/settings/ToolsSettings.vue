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

        <nn-settings-section title="Wireshark" description="安装、更新或卸载 Lua 插件后，请重启 Wireshark。">
            <div class="wireshark-plugin-panel">
                <nn-descriptions size="small" :column="1" bordered>
                    <nn-descriptions-item v-for="plugin in plugins" :key="plugin.id" :label="plugin.name">
                        <div role="group" :aria-label="plugin.name" class="plugin-row">
                            <nn-tag :color="pluginTag(plugin).color">{{ pluginTag(plugin).text }}</nn-tag>
                            <span class="plugin-path">{{ plugin.status?.installedPath }}</span>
                            <nn-space size="small">
                                <nn-button
                                    type="primary"
                                    size="small"
                                    :loading="plugin.pending === 'install'"
                                    :disabled="!!plugin.pending || !plugin.status?.sourceExists"
                                    @click="runPluginAction(plugin, 'install')"
                                >
                                    {{ installLabel(plugin.status) }}
                                </nn-button>
                                <nn-button
                                    danger
                                    size="small"
                                    :loading="plugin.pending === 'uninstall'"
                                    :disabled="!!plugin.pending || !plugin.status?.installed"
                                    @click="runPluginAction(plugin, 'uninstall')"
                                >
                                    卸载
                                </nn-button>
                            </nn-space>
                        </div>
                    </nn-descriptions-item>
                    <nn-descriptions-item label="TShark">
                        <span class="plugin-path">{{ tsharkPath }}</span>
                    </nn-descriptions-item>
                </nn-descriptions>
                <nn-space wrap class="plugin-actions">
                    <nn-button :loading="wiresharkPluginOpening" @click="openWiresharkPluginDirectory">
                        打开插件目录
                    </nn-button>
                    <nn-button
                        :loading="refreshing"
                        :disabled="plugins.some(plugin => plugin.pending)"
                        @click="refreshPlugins"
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
    import { computed, reactive, ref, onMounted } from 'vue';
    import { notify } from '../../utils/notify';
    import { DEFAULT_TOOLS_SETTINGS } from '../../const/toolsConst';

    // 工具设置组件
    const settingsForm = ref({
        packetParser: {
            maxMessageHistory: DEFAULT_TOOLS_SETTINGS.packetParser.maxMessageHistory
        },
        stringGenerator: {
            maxStringHistory: DEFAULT_TOOLS_SETTINGS.stringGenerator.maxStringHistory
        }
    });
    const plugins = reactive([
        { id: 'bmp', name: 'BMP v4 draft-20', status: null, pending: '' },
        { id: 'lldp', name: 'LLDP NVIDIA 前缀', status: null, pending: '' }
    ]);
    const wiresharkPluginOpening = ref(false);
    const refreshing = computed(() => plugins.some(plugin => plugin.pending === 'refresh'));
    const tsharkPath = computed(() => {
        if (refreshing.value) return '检测中…';
        const detected = plugins.find(plugin => plugin.status)?.status;
        if (!detected) return '检测失败';
        return detected.tsharkPath || '未检测到，使用默认插件目录';
    });

    function pluginTag({ pending, status }) {
        if (pending === 'refresh') return { color: 'default', text: '检测中' };
        if (!status) return { color: 'red', text: '检测失败' };
        if (!status.sourceExists) return { color: 'red', text: '资源缺失' };
        if (status.upToDate) return { color: 'green', text: '已安装' };
        if (status.installed) return { color: 'orange', text: '需更新' };
        return { color: 'default', text: '未安装' };
    }

    function installLabel(status) {
        if (!status?.installed) return '安装';
        return status.upToDate ? '重新安装' : '更新';
    }

    // 获取设置
    const getSettings = async () => {
        try {
            const settings = await window.commonApi.getToolsSettings();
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
            await window.commonApi.saveToolsSettings(payload);
            notify.success('设置已保存');
        } catch (error) {
            console.error('保存设置失败', error);
            notify.error('保存设置失败');
        }
    };

    const pluginActions = {
        refresh: { method: 'getWiresharkPluginStatus', label: '检测' },
        install: { method: 'installWiresharkPlugin', label: '安装' },
        uninstall: { method: 'uninstallWiresharkPlugin', label: '卸载' }
    };

    async function runPluginAction(plugin, action) {
        if (plugin.pending) return;
        const { method, label } = pluginActions[action];
        const operation = action === 'install' ? installLabel(plugin.status) : label;
        plugin.pending = action;
        try {
            const resp = await window.commonApi[method](plugin.id);
            if (resp.status !== 'success' || !resp.data) throw new Error(resp.msg);
            plugin.status = resp.data;
            if (action !== 'refresh') {
                notify.success(`${plugin.name} 插件已${operation}，重启 Wireshark 后生效`);
            }
        } catch (error) {
            if (action === 'refresh') plugin.status = null;
            notify.error(`${plugin.name} 插件${operation}失败` + (error.message ? '，' + error.message : ''));
        } finally {
            plugin.pending = '';
        }
    }

    function refreshPlugins() {
        for (const plugin of plugins) runPluginAction(plugin, 'refresh');
    }

    const openWiresharkPluginDirectory = async () => {
        wiresharkPluginOpening.value = true;
        try {
            const resp = await window.commonApi.openWiresharkPluginDirectory();
            if (resp.status !== 'success') {
                notify.error(resp.msg || '打开Wireshark插件目录失败');
            }
        } catch (error) {
            console.error('打开Wireshark插件目录失败', error);
            notify.error('打开Wireshark插件目录失败');
        } finally {
            wiresharkPluginOpening.value = false;
        }
    };

    onMounted(() => {
        getSettings();
        refreshPlugins();
    });
</script>

<style scoped>
    .tools-settings {
        max-width: 100%;
    }

    .wireshark-plugin-panel {
        margin: 10px 0;
    }

    .wireshark-plugin-panel :deep(.nn-descriptions-item-bordered) {
        grid-template-columns: 150px minmax(0, 1fr);
    }

    .wireshark-plugin-panel :deep(.nn-descriptions-item-label) {
        display: flex;
        align-items: center;
    }

    .plugin-row {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 8px;
    }

    .plugin-row .plugin-path {
        flex: 1 1 230px;
    }

    .plugin-actions {
        margin-top: 12px;
    }

    .plugin-path {
        word-break: break-all;
        color: var(--nn-color-text-secondary);
        font-size: 12px;
    }
</style>
