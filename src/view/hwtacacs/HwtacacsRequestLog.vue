<template>
    <div class="nn-container table-page">
        <nn-card title="HWTACACS+请求日志" class="table-card">
            <template #extra>
                <nn-space>
                    <nn-button :loading="loading" @click="loadList">刷新</nn-button>
                    <nn-button danger :loading="clearLoading" @click="clearHistory">清空历史</nn-button>
                </nn-space>
            </template>
            <nn-table
                :columns="columns"
                :data-source="requestList"
                :loading="loading"
                :pagination="pagination"
                :scroll="{ x: 'max-content', y: '100%' }"
                row-key="id"
                size="small"
                class="data-table"
            >
                <template #bodyCell="{ column, record }">
                    <template v-if="column.key === 'status'">
                        <nn-tag :color="statusColor(record.status)">{{ statusText(record.status) }}</nn-tag>
                    </template>
                    <template v-else-if="column.key === 'client'">
                        {{ record.clientAddress || '-' }}{{ record.clientPort ? ':' + record.clientPort : '' }}
                    </template>
                    <template v-else-if="column.key === 'message'">
                        <span class="ellipsis" :title="record.message">{{ record.message || '-' }}</span>
                    </template>
                    <template v-else-if="column.key === 'action'">
                        <nn-button type="link" size="small" @click="showDetail(record)">详情</nn-button>
                    </template>
                </template>
            </nn-table>
        </nn-card>
        <nn-drawer v-model:open="drawerOpen" :title="drawerTitle" width="720px" placement="right" @close="closeDetail">
            <nn-empty v-if="!selected" description="暂无详情" />
            <template v-else>
                <nn-descriptions size="small" bordered :column="1">
                    <nn-descriptions-item label="时间">{{ selected.timestamp }}</nn-descriptions-item>
                    <nn-descriptions-item label="类型">{{ selected.typeName }}</nn-descriptions-item>
                    <nn-descriptions-item label="Session ID">{{ selected.sessionId }}</nn-descriptions-item>
                    <nn-descriptions-item label="序列号">{{ selected.sequence }}</nn-descriptions-item>
                    <nn-descriptions-item label="客户端">
                        {{ selected.clientAddress }}:{{ selected.clientPort }}
                    </nn-descriptions-item>
                    <nn-descriptions-item label="用户">{{ selected.userName || '-' }}</nn-descriptions-item>
                    <nn-descriptions-item label="终端端口">{{ selected.port || '-' }}</nn-descriptions-item>
                    <nn-descriptions-item label="远端地址">{{ selected.remoteAddress || '-' }}</nn-descriptions-item>
                    <nn-descriptions-item label="命令">{{ selected.command || '-' }}</nn-descriptions-item>
                    <nn-descriptions-item label="参数">
                        {{ (selected.arguments || []).join(', ') || '-' }}
                    </nn-descriptions-item>
                    <nn-descriptions-item label="响应状态">{{ selected.responseStatus || '-' }}</nn-descriptions-item>
                    <nn-descriptions-item label="说明">{{ selected.message || '-' }}</nn-descriptions-item>
                </nn-descriptions>
            </template>
        </nn-drawer>
    </div>
</template>

<script setup>
    import { ref, onActivated, onDeactivated, onUnmounted } from 'vue';
    import { notify } from '../../utils/notify';
    import EventBus from '../../utils/eventBus';
    import {
        DEFAULT_VALUES,
        HWTACACS_EVENT_PAGE_ID,
        HWTACACS_REQUEST_STATUS,
        HWTACACS_SUB_EVT_TYPES
    } from '../../const/hwtacacsConst';

    defineOptions({ name: 'HwtacacsRequestLog' });
    const loading = ref(false);
    const clearLoading = ref(false);
    const requestList = ref([]);
    const drawerOpen = ref(false);
    const drawerTitle = ref('');
    const selected = ref(null);
    const historyLimit = ref(DEFAULT_VALUES.MAX_HISTORY);
    const pagination = {
        pageSize: 20,
        showSizeChanger: false,
        position: ['bottomCenter'],
        showTotal: total => `共 ${total} 条，每页 20 条`
    };
    const columns = [
        { title: '时间', dataIndex: 'timestamp', key: 'timestamp', width: 190 },
        { title: '类型', dataIndex: 'typeName', key: 'typeName', width: 140 },
        { title: '客户端', key: 'client', width: 190 },
        { title: '用户', dataIndex: 'userName', key: 'userName', width: 140 },
        { title: '命令', dataIndex: 'command', key: 'command', width: 220, ellipsis: true },
        { title: '响应', dataIndex: 'responseStatus', key: 'responseStatus', width: 120 },
        { title: '状态', dataIndex: 'status', key: 'status', width: 100 },
        { title: '说明', dataIndex: 'message', key: 'message', width: 240, ellipsis: true },
        { title: '操作', key: 'action', width: 80, fixed: 'right' }
    ];
    const statusColor = status =>
        ({
            accepted: 'success',
            accounted: 'success',
            pending: 'processing',
            rejected: 'error',
            error: 'error',
            ignored: 'default'
        })[status] || 'default';
    const statusText = status =>
        ({
            [HWTACACS_REQUEST_STATUS.ACCEPTED]: '已接受',
            [HWTACACS_REQUEST_STATUS.REJECTED]: '已拒绝',
            [HWTACACS_REQUEST_STATUS.PENDING]: '交互中',
            [HWTACACS_REQUEST_STATUS.ACCOUNTED]: '已计费',
            [HWTACACS_REQUEST_STATUS.ERROR]: '错误',
            [HWTACACS_REQUEST_STATUS.IGNORED]: '已忽略'
        })[status] ||
        status ||
        '-';
    const showDetail = record => {
        selected.value = record;
        drawerTitle.value = `HWTACACS+请求详情 #${record.id}`;
        drawerOpen.value = true;
    };
    const closeDetail = () => {
        drawerOpen.value = false;
        selected.value = null;
    };
    const loadHistoryLimit = async () => {
        try {
            const result = await window.hwtacacsApi.getConfig();
            const limit = result.data?.maxHistory;
            if (result.status === 'success' && Number.isInteger(limit) && limit > 0) {
                historyLimit.value = limit;
                requestList.value = requestList.value.slice(0, limit);
            }
        } catch (_error) {
            // History can still be viewed when the config file is temporarily unavailable.
        }
    };
    const loadList = async () => {
        loading.value = true;
        try {
            const result = await window.hwtacacsApi.getRequestList();
            if (result.status === 'success') requestList.value = (result.data || []).slice(0, historyLimit.value);
            else notify.error(result.msg || '获取 HWTACACS+ 请求日志失败');
        } catch (error) {
            notify.error(`获取 HWTACACS+ 请求日志失败: ${error.message}`);
        } finally {
            loading.value = false;
        }
    };
    const clearHistory = async () => {
        clearLoading.value = true;
        try {
            const result = await window.hwtacacsApi.clearRequestHistory();
            if (result.status === 'success') {
                requestList.value = [];
                closeDetail();
                notify.success(result.msg || 'HWTACACS+ 请求日志已清空');
            } else notify.error(result.msg || '清空 HWTACACS+ 请求日志失败');
        } catch (error) {
            notify.error(`清空 HWTACACS+ 请求日志失败: ${error.message}`);
        } finally {
            clearLoading.value = false;
        }
    };
    const handleEvent = response => {
        if (response?.status !== 'success' || !response.data) return;
        const event = response.data;
        if (event.type === HWTACACS_SUB_EVT_TYPES.REQUEST_RECEIVED && event.data)
            requestList.value = [event.data, ...requestList.value.filter(item => item.id !== event.data.id)].slice(
                0,
                historyLimit.value
            );
        else if (
            event.type === HWTACACS_SUB_EVT_TYPES.HISTORY_CLEARED ||
            (event.type === HWTACACS_SUB_EVT_TYPES.SERVER_STATUS && event.data.status === 'stopped')
        ) {
            requestList.value = [];
            closeDetail();
        }
    };
    onActivated(async () => {
        EventBus.on('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.REQUEST_LOG, handleEvent);
        await Promise.all([loadHistoryLimit(), loadList()]);
    });
    const deactivate = () => {
        EventBus.off('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.REQUEST_LOG);
        closeDetail();
    };
    onDeactivated(deactivate);
    onUnmounted(deactivate);
</script>

<style scoped>
    .table-page {
        height: 100%;
        min-height: 0;
        overflow: hidden;
    }
    .table-card {
        display: flex;
        flex-direction: column;
        height: 100%;
        overflow: hidden;
    }
    .table-card :deep(.nn-card-body) {
        flex: 1;
        min-height: 0;
        min-width: 0;
        overflow: hidden;
        display: flex;
        flex-direction: column;
    }
    .data-table,
    .data-table :deep(.nn-spin-nested-loading),
    .data-table :deep(.nn-spin-container) {
        flex: 1 1 0;
        height: 100%;
        min-height: 0;
        min-width: 0;
    }
    .data-table :deep(.nn-spin-container) {
        display: flex;
        flex-direction: column;
    }
    .data-table :deep(.nn-table) {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }
    .data-table :deep(.nn-table-container),
    .data-table :deep(.nn-table-content) {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }
    .data-table :deep(.nn-table-header) {
        flex: 0 0 auto;
        overflow: hidden !important;
    }
    .data-table :deep(.nn-table-body) {
        flex: 1 1 0;
        min-height: 0;
        height: auto !important;
        max-height: none !important;
        overflow-y: auto !important;
    }
    .data-table :deep(.nn-pagination) {
        flex: 0 0 auto;
        margin: 10px 0 0;
    }
    .ellipsis {
        display: inline-block;
        max-width: 100%;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        vertical-align: bottom;
    }
</style>
