<template>
    <div class="nn-container table-page">
        <nn-card title="HWTACACS+计费会话" class="table-card">
            <template #extra><nn-button :loading="loading" @click="loadList">刷新</nn-button></template>
            <nn-table
                :columns="columns"
                :data-source="sessionList"
                :loading="loading"
                :pagination="pagination"
                :scroll="{ x: 'max-content', y: '100%' }"
                row-key="key"
                size="small"
                class="data-table"
            >
                <template #bodyCell="{ column, record }">
                    <template v-if="column.key === 'lastStatusText'">
                        <nn-tag color="processing">{{ record.lastStatusText }}</nn-tag>
                    </template>
                    <template v-else-if="column.key === 'action'">
                        <nn-button type="link" size="small" @click="showDetail(record)">详情</nn-button>
                    </template>
                </template>
            </nn-table>
        </nn-card>
        <nn-drawer v-model:open="drawerOpen" :title="drawerTitle" width="720px" placement="right" @close="closeDetail">
            <nn-empty v-if="!selected" description="暂无详情" />
            <nn-descriptions v-else size="small" bordered :column="1">
                <nn-descriptions-item label="会话Key">{{ selected.key }}</nn-descriptions-item>
                <nn-descriptions-item label="用户">{{ selected.userName || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="Task ID">{{ selected.taskId || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="客户端">
                    {{ selected.clientAddress }}:{{ selected.clientPort }}
                </nn-descriptions-item>
                <nn-descriptions-item label="终端端口">{{ selected.port || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="远端地址">{{ selected.remoteAddress || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="服务">{{ selected.service || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="命令">{{ selected.command || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="状态">{{ selected.lastStatusText || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="开始时间">{{ selected.startedAt || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="更新时间">{{ selected.lastUpdateAt || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="计费参数">
                    {{ (selected.arguments || []).join(', ') || '-' }}
                </nn-descriptions-item>
            </nn-descriptions>
        </nn-drawer>
    </div>
</template>

<script setup>
    import { ref, onActivated, onDeactivated, onUnmounted } from 'vue';
    import { notify } from '../../utils/notify';
    import EventBus from '../../utils/eventBus';
    import { HWTACACS_EVENT_PAGE_ID, HWTACACS_SUB_EVT_TYPES } from '../../const/hwtacacsConst';

    defineOptions({ name: 'HwtacacsSession' });
    const loading = ref(false);
    const sessionList = ref([]);
    const drawerOpen = ref(false);
    const selected = ref(null);
    const drawerTitle = ref('');
    const pagination = {
        pageSize: 20,
        showSizeChanger: false,
        position: ['bottomCenter'],
        showTotal: total => `共 ${total} 条，每页 20 条`
    };
    const columns = [
        { title: '用户', dataIndex: 'userName', key: 'userName', width: 140 },
        { title: 'Task ID', dataIndex: 'taskId', key: 'taskId', width: 140 },
        { title: '客户端', dataIndex: 'clientAddress', key: 'clientAddress', width: 180 },
        { title: '远端地址', dataIndex: 'remoteAddress', key: 'remoteAddress', width: 180 },
        { title: '服务', dataIndex: 'service', key: 'service', width: 120 },
        { title: '状态', dataIndex: 'lastStatusText', key: 'lastStatusText', width: 120 },
        { title: '开始时间', dataIndex: 'startedAt', key: 'startedAt', width: 190 },
        { title: '更新时间', dataIndex: 'lastUpdateAt', key: 'lastUpdateAt', width: 190 },
        { title: '操作', key: 'action', width: 80, fixed: 'right' }
    ];
    const showDetail = record => {
        selected.value = record;
        drawerTitle.value = `HWTACACS+会话详情: ${record.taskId || record.userName || '-'}`;
        drawerOpen.value = true;
    };
    const closeDetail = () => {
        drawerOpen.value = false;
        selected.value = null;
    };
    const loadList = async () => {
        loading.value = true;
        try {
            const result = await window.hwtacacsApi.getSessionList();
            if (result.status === 'success') sessionList.value = result.data || [];
            else notify.error(result.msg || '获取 HWTACACS+ 会话列表失败');
        } catch (error) {
            notify.error(`获取 HWTACACS+ 会话列表失败: ${error.message}`);
        } finally {
            loading.value = false;
        }
    };
    const handleEvent = response => {
        if (response?.status !== 'success' || !response.data) return;
        const event = response.data;
        if (event.type === HWTACACS_SUB_EVT_TYPES.SESSION_UPDATED) sessionList.value = event.data.sessions || [];
        else if (event.type === HWTACACS_SUB_EVT_TYPES.SERVER_STATUS && event.data.status === 'stopped') {
            sessionList.value = [];
            closeDetail();
        }
    };
    onActivated(async () => {
        EventBus.on('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.SESSION, handleEvent);
        await loadList();
    });
    const deactivate = () => {
        EventBus.off('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.SESSION);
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
</style>
