<template>
    <nn-floating-notification
        root-class="update-notification"
        v-model:open="showNotification"
        :title="notificationTitle"
        :description="notificationDescription"
        :percent="downloadProgress.percent || 0"
        :show-progress="isDownloading"
        :status="notificationStatus"
        @click="handleNotificationClick"
        @close="closeNotification"
    >
        <template #icon>
            <exclamation-circle-outlined v-if="hasError" class="notification-icon-error" />
            <loading-outlined v-else-if="isChecking" class="notification-icon-primary" spin />
            <download-outlined v-else-if="isDownloading" class="notification-icon-success" />
            <cloud-download-outlined v-else-if="updateAvailable" class="notification-icon-primary" />
            <check-circle-outlined v-else-if="updateDownloaded" class="notification-icon-success" />
        </template>
        <template #actions>
            <nn-button v-if="updateInfo?.version" size="small" @click.stop="showReleaseNotes">更新内容</nn-button>
            <nn-button
                v-if="updateAvailable && !isDownloading && !updateDownloaded"
                type="primary"
                size="small"
                @click.stop="downloadUpdate"
            >
                下载
            </nn-button>
            <nn-button v-if="updateDownloaded" type="primary" size="small" @click.stop="installUpdate">安装</nn-button>
        </template>
    </nn-floating-notification>
    <ChangelogDialog ref="releaseNotesDialog" />
</template>

<script setup>
    import { ref, computed, inject, watch, onMounted, onBeforeUnmount } from 'vue';
    import { updateActions, updateView } from '../platform/updates';
    import { notify } from '../utils/notify';
    import ChangelogDialog from './ChangelogDialog.vue';
    import {
        CheckCircleOutlined,
        CloudDownloadOutlined,
        DownloadOutlined,
        ExclamationCircleOutlined,
        LoadingOutlined
    } from 'netnexus-ui/icons';

    import EventBus from '../utils/eventBus';
    import { TOOLS_EVENT_PAGE_ID } from '../const/toolsConst';

    defineOptions({
        name: 'UpdateNotification'
    });

    const NOTIFICATION_DURATION_MS = 5000;
    const session = inject('rustSession', null);
    let notificationTimer = null;

    // 响应式数据
    const showNotification = ref(false);
    const updateInfo = ref(null);
    const releaseNotesDialog = ref(null);
    const updateAvailable = ref(false);
    const updateDownloaded = ref(false);
    const isChecking = ref(false);
    const isDownloading = ref(false);
    const downloadProgress = ref({});
    const hasError = ref(false);
    const errorMessage = ref('');

    // 计算属性
    const notificationTitle = computed(() => {
        if (hasError.value) return '更新失败';
        if (isChecking.value) return '检查更新中...';
        if (isDownloading.value) return '下载更新中...';
        if (updateDownloaded.value) return '更新已下载完成';
        if (updateAvailable.value) return `发现新版本 ${updateInfo.value?.version || ''}`;
        return '检查更新';
    });

    const notificationDescription = computed(() => {
        if (hasError.value) return errorMessage.value || '更新过程中出现错误';
        if (isChecking.value) return '正在检查是否有新版本可用';
        if (isDownloading.value) {
            const percent = Math.round(downloadProgress.value.percent || 0);
            return `下载进度: ${percent}%`;
        }
        if (updateDownloaded.value) return '点击安装按钮重启应用并安装更新';
        if (updateAvailable.value) return '点击下载按钮开始下载更新';
        return '';
    });
    const notificationStatus = computed(() => {
        if (hasError.value) return 'error';
        if (updateDownloaded.value) return 'success';
        return isDownloading.value || isChecking.value ? 'loading' : 'info';
    });

    const clearNotificationTimer = () => {
        if (notificationTimer !== null) {
            clearTimeout(notificationTimer);
            notificationTimer = null;
        }
    };

    const clearError = () => {
        clearNotificationTimer();
        hasError.value = false;
        errorMessage.value = '';
    };

    const showTimedNotification = () => {
        clearNotificationTimer();
        showNotification.value = true;
        notificationTimer = setTimeout(closeNotification, NOTIFICATION_DURATION_MS);
    };

    const showError = message => {
        isChecking.value = false;
        isDownloading.value = false;
        hasError.value = true;
        errorMessage.value = message || '更新过程中发生错误';
        showTimedNotification();
    };

    // 处理更新状态
    const handleUpdateStatus = respData => {
        if (respData.status !== 'success') {
            showError(respData.msg || '检查更新失败');
            return;
        }
        const { type, data } = respData.data;

        switch (type) {
            case 'checking-for-update':
                clearError();
                isChecking.value = true;
                showNotification.value = false;
                break;
            case 'update-available':
                clearError();
                isChecking.value = false;
                updateAvailable.value = true;
                updateDownloaded.value = false;
                updateInfo.value = data;
                showTimedNotification();
                showReleaseNotes();
                break;
            case 'update-not-available':
                clearError();
                isChecking.value = false;
                updateAvailable.value = false;
                updateInfo.value = null;
                releaseNotesDialog.value?.close();
                closeNotification();
                break;
            case 'download-started':
                clearError();
                isChecking.value = false;
                isDownloading.value = true;
                updateDownloaded.value = false;
                downloadProgress.value = {};
                showNotification.value = true;
                break;
            case 'download-progress':
                downloadProgress.value = data;
                break;
            case 'update-downloaded':
                clearError();
                isChecking.value = false;
                isDownloading.value = false;
                updateDownloaded.value = true;
                showTimedNotification();
                break;
            case 'update-error':
                showError(data.error);
                break;
        }
    };

    // 下载更新
    const downloadUpdate = async () => {
        const updater = updateActions(session);
        if (!updater) {
            notify.warning('更新功能仅在生产环境中可用');
            return;
        }

        try {
            await updater.downloadUpdate();
        } catch (error) {
            console.error('下载更新失败:', error);
            showError('下载更新失败: ' + error.message);
        }
    };

    // 安装更新
    const installUpdate = async () => {
        const updater = updateActions(session);
        if (!updater) {
            notify.warning('更新功能仅在生产环境中可用');
            return;
        }

        try {
            await updater.quitAndInstall();
        } catch (error) {
            console.error('安装更新失败:', error);
            showError('安装更新失败: ' + error.message);
        }
    };

    const showReleaseNotes = () => {
        if (!updateInfo.value?.version) return;
        void releaseNotesDialog.value?.openDialog(updateInfo.value.version, updateInfo.value);
    };

    // 点击通知
    const handleNotificationClick = () => {
        if (updateAvailable.value || isDownloading.value || updateDownloaded.value) showReleaseNotes();
    };

    // 关闭通知
    const closeNotification = () => {
        clearNotificationTimer();
        showNotification.value = false;
    };

    const displayProgress = (progress, previous) => {
        if (!progress) return;
        const state = updateView(progress);
        // A late percentage alone cannot start a download after a terminal event.
        // A reconnect snapshot of a running native download includes the version.
        if (state.downloading && !state.info && !isDownloading.value && Number.isFinite(state.percent)) return;
        const newRelease =
            (state.available || state.downloading) &&
            state.phase !== 'failed' &&
            state.info &&
            state.info.version !== previous?.version;
        updateInfo.value = state.info;
        updateAvailable.value = state.available;
        updateDownloaded.value = state.downloaded;
        isChecking.value = state.checking;
        isDownloading.value = state.downloading;
        downloadProgress.value = { percent: state.percent };
        // A manually dismissed progress notification stays closed through subsequent chunks.
        if (state.phase === previous?.phase && !newRelease && state.phase !== 'failed') return;
        clearError();
        if (state.phase === 'current') releaseNotesDialog.value?.close();
        if (newRelease) showReleaseNotes();
        if (state.phase === 'failed') showError(state.statusText);
        else if (state.downloading) showNotification.value = true;
        else if (state.available || state.downloaded) showTimedNotification();
        else closeNotification();
    };

    onMounted(() => {
        if (session) {
            watch(session.settings.updateProgress, displayProgress, { immediate: true });
            return;
        }
        EventBus.on('updater:update-status', TOOLS_EVENT_PAGE_ID.PAGE_ID_TOOLS_UPDATE_NOTIFICATION, handleUpdateStatus);
    });

    onBeforeUnmount(() => {
        clearNotificationTimer();
        if (session) return;
        EventBus.off('updater:update-status', TOOLS_EVENT_PAGE_ID.PAGE_ID_TOOLS_UPDATE_NOTIFICATION);
    });
</script>
