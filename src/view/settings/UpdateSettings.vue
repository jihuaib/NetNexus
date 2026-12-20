<template>
    <nn-settings class="update-settings">
        <nn-settings-section
            title="版本与安装"
            :description="
                automaticUpdatesSupported
                    ? '查看当前版本，检查、下载并安装可用更新。'
                    : session
                      ? '查看当前版本、更新状态和发布说明。'
                      : 'Linux 使用 GitHub Releases 发布的 .deb 安装包手动更新。'
            "
        >
            <nn-row class="version-info">
                <nn-col :span="12">
                    <nn-statistic title="当前版本" :value="currentVersion" />
                </nn-col>
                <nn-col :span="12">
                    <nn-statistic title="更新状态" :value="updateStatusText" />
                </nn-col>
            </nn-row>

            <nn-alert
                v-if="!automaticUpdatesSupported && updatePolicy.message"
                class="manual-update-notice"
                type="info"
                show-icon
                :message="updatePolicy.message"
            />

            <nn-settings-item
                title="更新操作"
                :description="
                    automaticUpdatesSupported
                        ? '手动检查版本，发现更新后可下载并重启安装'
                        : session
                          ? '打开版本发布页下载适用于当前系统的安装包'
                          : '打开版本发布页下载匹配架构的 .deb 安装包'
                "
                class="update-actions"
            >
                <template #actions>
                    <nn-space wrap>
                        <nn-button @click="emit('open-changelog', currentVersion)">查看更新日志</nn-button>
                        <nn-button v-if="loadFailed" type="primary" :loading="pending" @click="refreshDesktopUpdates()">
                            重新加载
                        </nn-button>
                        <nn-button
                            v-else
                            type="primary"
                            :loading="isChecking"
                            :disabled="controlsDisabled || isDownloading"
                            @click="checkForUpdates"
                        >
                            检查更新
                        </nn-button>
                        <nn-button
                            v-if="!automaticUpdatesSupported && !pending"
                            type="primary"
                            @click="openReleasesPage"
                        >
                            打开 GitHub Releases
                        </nn-button>
                        <nn-button v-if="releaseInfo" @click="emit('open-changelog', releaseInfo.version, releaseInfo)">
                            更新内容
                        </nn-button>
                        <nn-button
                            v-if="updateAvailable && !isDownloading && !updateDownloaded"
                            :disabled="controlsDisabled"
                            type="default"
                            @click="downloadUpdate"
                        >
                            下载更新
                        </nn-button>
                        <nn-button
                            v-if="updateDownloaded"
                            :disabled="controlsDisabled"
                            type="danger"
                            @click="installUpdate"
                        >
                            重启并安装
                        </nn-button>
                    </nn-space>
                </template>
            </nn-settings-item>
        </nn-settings-section>

        <nn-settings-section
            title="自动更新"
            :description="
                automaticUpdatesSupported
                    ? '自动检查和下载更新，安装仍由用户确认。'
                    : session
                      ? '当前版本未启用应用内自动更新。'
                      : 'Linux .deb 不启用应用内自动检查、下载或安装。'
            "
            class="auto-update-settings"
        >
            <nn-settings-item
                title="启动时检查更新"
                :description="session && !automaticUpdatesSupported ? '' : '启用后，应用启动时会自动检查更新'"
                align="center"
            >
                <template #actions>
                    <nn-switch
                        v-model:checked="updateSettings.autoCheckOnStartup"
                        aria-label="启动时检查更新"
                        :disabled="controlsDisabled"
                        @change="saveAutoUpdateSettings"
                    />
                </template>
            </nn-settings-item>
            <nn-settings-item
                title="自动下载更新"
                :description="
                    session && !automaticUpdatesSupported ? '' : '启用后，发现更新时会自动下载（仍需手动安装）'
                "
                align="center"
            >
                <template #actions>
                    <nn-switch
                        v-model:checked="updateSettings.autoDownload"
                        aria-label="自动下载更新"
                        :disabled="controlsDisabled || (!!session && !updateSettings.autoCheckOnStartup)"
                        @change="saveAutoUpdateSettings"
                    />
                </template>
            </nn-settings-item>
        </nn-settings-section>
    </nn-settings>
</template>

<script setup>
    import { computed, inject, ref, watch, onMounted, onActivated, onDeactivated, onBeforeUnmount } from 'vue';
    import { updateView } from '../../platform/updates';
    import { notify } from '../../utils/notify';
    import EventBus from '../../utils/eventBus';
    import { TOOLS_EVENT_PAGE_ID } from '../../const/toolsConst';
    import { version as appVersion } from '../../../package.json';

    defineOptions({
        name: 'UpdateSettings'
    });
    const emit = defineEmits(['open-changelog']);

    // 响应式数据
    const session = inject('rustSession', null);
    const currentVersion = ref(session ? session.status.value.version : appVersion);
    const updateAvailable = ref(false);
    const updateDownloaded = ref(false);
    const releaseInfo = ref(null);
    const confirming = ref(false);
    const isChecking = ref(false);
    const isDownloading = ref(false);
    const downloadProgress = ref({});
    const updateStatusText = ref(session ? '正在读取…' : '未检查');
    const updatePolicy = ref({
        platform: '',
        mode: 'automatic',
        automaticUpdatesSupported: !session,
        message: '',
        releasesUrl: ''
    });
    const automaticUpdatesSupported = computed(() => updatePolicy.value.automaticUpdatesSupported !== false);

    const updateSettings = ref({
        autoCheckOnStartup: !session,
        autoDownload: false
    });

    const DESKTOP_UPDATE_POLL_MS = 1000;
    const pending = ref(Boolean(session));
    const loadFailed = ref(false);
    const controlsDisabled = computed(
        () =>
            !automaticUpdatesSupported.value ||
            pending.value ||
            loadFailed.value ||
            Boolean(session && (isChecking.value || isDownloading.value || confirming.value))
    );
    let visible = false;
    let pollTimer;
    let requestId = 0;

    const displayProgress = progress => {
        if (!progress || progress.phase === 'idle') return;
        const state = updateView(progress);
        updateStatusText.value = state.statusText;
        isChecking.value = state.checking;
        isDownloading.value = state.downloading;
        updateAvailable.value = state.available;
        updateDownloaded.value = state.downloaded;
        confirming.value = state.confirming;
        releaseInfo.value = state.info;
    };
    if (session) {
        watch(session.settings.updateProgress, progress => {
            displayProgress(progress);
            if (visible && progress?.phase === 'failed') {
                notify.error('更新过程中发生错误: ' + progress.statusText);
            }
        });
    }

    // Snapshot on open. Fall back to polling only while the event stream is unavailable.
    const refreshDesktopUpdates = async action => {
        if (!visible) return;
        clearTimeout(pollTimer);
        const id = ++requestId;
        pending.value = true;
        try {
            const state = await (action ? action() : session.settings.getUpdates());
            if (id !== requestId) return;
            loadFailed.value = false;
            updatePolicy.value = state;
            updateStatusText.value = state.statusText;
            isChecking.value = state.busy;
            displayProgress(session.settings.updateProgress.value);
            updateSettings.value = {
                autoCheckOnStartup: state.autoCheckOnStartup,
                autoDownload: state.autoDownload
            };
            if (state.busy && !session.online.value)
                pollTimer = setTimeout(refreshDesktopUpdates, DESKTOP_UPDATE_POLL_MS);
        } catch (error) {
            if (id !== requestId) return;
            notify.error(error.message || '获取更新状态失败');
            // Reload the persisted preferences and revision after a rejected change.
            if (action) return refreshDesktopUpdates();
            isChecking.value = false;
            loadFailed.value = true;
            updateStatusText.value = '读取失败';
        } finally {
            if (id === requestId) pending.value = false;
        }
    };

    const resumeBackgroundWork = () => {
        if (session?.status.value?.mode !== 'desktop' || visible) return;
        visible = true;
        refreshDesktopUpdates();
    };
    const pauseBackgroundWork = () => {
        visible = false;
        requestId++;
        clearTimeout(pollTimer);
    };

    const loadUpdatePolicy = async () => {
        if (!window.updaterApi?.getUpdatePolicy) return;

        try {
            const policy = await window.updaterApi.getUpdatePolicy();
            if (policy && typeof policy.automaticUpdatesSupported === 'boolean') {
                updatePolicy.value = policy;
            }
            if (!automaticUpdatesSupported.value) {
                updateStatusText.value = '手动安装 .deb';
                updateSettings.value = { autoCheckOnStartup: false, autoDownload: false };
            }
        } catch (error) {
            console.error('获取更新策略失败:', error);
        }
    };

    // 获取当前版本
    const getCurrentVersion = async () => {
        try {
            if (window.updaterApi) {
                currentVersion.value = await window.updaterApi.getCurrentVersion();
            }
        } catch (error) {
            console.error('获取版本信息失败:', error);
            currentVersion.value = '未知版本';
        }
    };

    // 检查更新
    const checkForUpdates = async () => {
        if (session) return refreshDesktopUpdates(session.settings.checkForUpdates);
        if (!automaticUpdatesSupported.value) {
            notify.info(updatePolicy.value.message);
            return;
        }

        if (!window.updaterApi) {
            notify.warning('更新功能仅在生产环境中可用');
            return;
        }

        isChecking.value = true;
        updateStatusText.value = '检查中...';

        try {
            const result = await window.updaterApi.checkForUpdates();
            if (result) {
                updateStatusText.value = '检查完成';
                notify.success('更新检查完成');
            } else {
                updateStatusText.value = '检查失败';
            }
        } catch (error) {
            console.error('检查更新失败:', error);
            notify.error('检查更新失败: ' + error.message);
            updateStatusText.value = '检查失败';
        } finally {
            isChecking.value = false;
        }
    };

    // 下载更新
    const downloadUpdate = async () => {
        if (session) return refreshDesktopUpdates(session.settings.downloadUpdate);
        if (!automaticUpdatesSupported.value) {
            notify.info(updatePolicy.value.message);
            return;
        }

        if (!window.updaterApi) {
            notify.warning('更新功能仅在生产环境中可用');
            return;
        }

        isDownloading.value = true;

        try {
            await window.updaterApi.downloadUpdate();
        } catch (error) {
            console.error('下载更新失败:', error);
            isDownloading.value = false;
            notify.error('下载更新失败: ' + error.message);
        }
    };

    // 安装更新
    const installUpdate = async () => {
        if (session) return refreshDesktopUpdates(session.settings.requestInstall);
        if (!automaticUpdatesSupported.value) {
            notify.info(updatePolicy.value.message);
            return;
        }

        if (!window.updaterApi) {
            notify.warning('更新功能仅在生产环境中可用');
            return;
        }

        try {
            await window.updaterApi.quitAndInstall();
        } catch (error) {
            console.error('安装更新失败:', error);
            notify.error('安装更新失败: ' + error.message);
        }
    };

    const openReleasesPage = async () => {
        if (session) {
            window.open('https://github.com/jihuaib/NetNexus/releases', '_blank', 'noopener,noreferrer');
            return;
        }
        if (!window.updaterApi?.openReleasesPage) {
            notify.warning(updatePolicy.value.message);
            return;
        }

        try {
            const result = await window.updaterApi.openReleasesPage();
            if (result?.success === false) {
                notify.error('打开 GitHub Releases 失败: ' + result.error);
            }
        } catch (error) {
            console.error('打开 GitHub Releases 失败:', error);
            notify.error('打开 GitHub Releases 失败: ' + error.message);
        }
    };

    // 处理更新状态
    const handleUpdateStatus = respData => {
        if (respData.status !== 'success') {
            notify.error('检查更新失败');
            return;
        }
        const { type, data } = respData.data;

        switch (type) {
            case 'checking-for-update':
                updateStatusText.value = '检查中...';
                break;
            case 'update-available':
                updateAvailable.value = true;
                updateStatusText.value = `发现新版本 ${data.version}`;
                notify.info(`发现新版本 ${data.version}`);
                break;
            case 'update-not-available':
                updateAvailable.value = false;
                updateStatusText.value = '已是最新版本';
                notify.success('当前已是最新版本');
                break;
            case 'download-started':
                isDownloading.value = true;
                updateStatusText.value = '下载中...';
                break;
            case 'download-progress':
                downloadProgress.value = data;
                updateStatusText.value = `下载中... ${Math.round(data.percent || 0)}%`;
                break;
            case 'update-downloaded':
                isDownloading.value = false;
                updateDownloaded.value = true;
                updateStatusText.value = '下载完成，可以安装';
                notify.success('更新下载完成，可以安装');
                break;
            case 'update-error':
                isDownloading.value = false;
                notify.error('更新过程中发生错误: ' + data.error);
                updateStatusText.value = '更新失败';
                break;
        }
    };

    // 保存自动更新设置
    const saveAutoUpdateSettings = async () => {
        if (!automaticUpdatesSupported.value) {
            updateSettings.value = { autoCheckOnStartup: false, autoDownload: false };
            notify.info(updatePolicy.value.message);
            return;
        }

        try {
            if (!updateSettings.value.autoCheckOnStartup) {
                updateSettings.value.autoDownload = false;
            }
            const settings = {
                autoCheckOnStartup: updateSettings.value.autoCheckOnStartup,
                autoDownload: updateSettings.value.autoDownload
            };

            if (session) {
                return refreshDesktopUpdates(() =>
                    session.settings.saveUpdateSettings(settings, updatePolicy.value.revision)
                );
            }
            window.commonApi.saveUpdateSettings(settings);
            notify.success('设置已保存');
        } catch (error) {
            console.error('保存设置失败:', error);
            notify.error('保存设置失败');
        }
    };

    // 加载自动更新设置
    const loadAutoUpdateSettings = async () => {
        try {
            const resp = await window.commonApi.getUpdateSettings();
            if (resp.status === 'success') {
                updateSettings.value = automaticUpdatesSupported.value
                    ? resp.data
                    : { autoCheckOnStartup: false, autoDownload: false };
            }
        } catch (error) {
            console.error('加载设置失败:', error);
        }
    };

    onActivated(() => {
        if (session) return resumeBackgroundWork();
        // 监听更新状态
        EventBus.on('updater:update-status', TOOLS_EVENT_PAGE_ID.PAGE_ID_TOOLS_UPDATE_SETTINGS, handleUpdateStatus);
    });

    onDeactivated(() => {
        if (session) return pauseBackgroundWork();
        EventBus.off('updater:update-status', TOOLS_EVENT_PAGE_ID.PAGE_ID_TOOLS_UPDATE_SETTINGS);
    });

    // 组件挂载时初始化
    onMounted(async () => {
        if (session) return resumeBackgroundWork();
        await loadUpdatePolicy();
        await Promise.all([getCurrentVersion(), loadAutoUpdateSettings()]);
    });

    onBeforeUnmount(pauseBackgroundWork);
    defineExpose({ pauseBackgroundWork, resumeBackgroundWork });
</script>

<style scoped>
    .update-settings {
        max-width: 100%;
    }

    .version-info {
        margin-bottom: 24px;
    }

    .manual-update-notice {
        margin-bottom: 16px;
    }

    .update-info {
        margin-bottom: 20px;
    }

    .download-progress {
        margin-bottom: 20px;
    }

    .progress-info {
        display: flex;
        justify-content: space-between;
        margin-top: 8px;
        font-size: 12px;
        color: var(--nn-color-text-secondary);
    }

    :deep(.nn-statistic-title) {
        color: var(--nn-color-text-secondary);
        font-size: 14px;
    }

    :deep(.nn-statistic-content) {
        color: var(--nn-color-text);
        font-size: 18px;
        font-weight: 500;
    }
</style>
