<template>
    <div class="nn-container snmp-trap-page">
        <nn-card title="SNMP Trap 监控" class="trap-card">
            <template #extra>
                <nn-space>
                    <nn-button danger :disabled="!runtimeReady" :loading="clearLoading" @click="clearHistory">
                        <template #icon><DeleteOutlined /></template>
                        清空历史
                    </nn-button>
                </nn-space>
            </template>

            <!-- 统计信息 -->
            <nn-row :gutter="16" class="stats-row">
                <nn-col :span="6">
                    <nn-statistic title="总接收数量" :value="totalTraps" prefix="#" />
                </nn-col>
                <nn-col :span="6">
                    <nn-statistic title="今日接收" :value="todayTraps" prefix="#" />
                </nn-col>
                <nn-col :span="6">
                    <nn-statistic title="最近1小时" :value="recentTraps" prefix="#" />
                </nn-col>
                <nn-col :span="6">
                    <nn-statistic title="在线代理" :value="onlineAgents" prefix="#" />
                </nn-col>
            </nn-row>

            <!-- 筛选器 -->
            <nn-row :gutter="16" class="filter-row">
                <nn-col :span="6">
                    <nn-select
                        v-model:value="filters.version"
                        placeholder="选择SNMP版本"
                        allow-clear
                        style="width: 100%"
                        @change="handleFilterChange"
                    >
                        <nn-select-option value="v1">SNMPv1</nn-select-option>
                        <nn-select-option value="v2c">SNMPv2c</nn-select-option>
                        <nn-select-option value="v3">SNMPv3</nn-select-option>
                    </nn-select>
                </nn-col>
                <nn-col :span="6">
                    <nn-input
                        v-model:value="filters.sourceIp"
                        placeholder="源IP地址"
                        allow-clear
                        @change="handleFilterChange"
                    />
                </nn-col>
                <nn-col :span="6">
                    <nn-input
                        v-model:value="filters.community"
                        placeholder="Community"
                        allow-clear
                        @change="handleFilterChange"
                    />
                </nn-col>
                <nn-col :span="6">
                    <nn-range-picker
                        v-model:value="filters.timeRange"
                        show-time
                        format="YYYY-MM-DD HH:mm:ss"
                        style="width: 100%"
                        @change="handleFilterChange"
                    />
                </nn-col>
            </nn-row>

            <!-- Trap列表表格 -->
            <nn-table
                :columns="columns"
                :data-source="traps"
                :loading="loading"
                :pagination="pagination"
                :scroll="{ x: 1200, y: 'calc(100vh - 350px)' }"
                row-key="id"
                class="nn-margin-top-10 trap-list-table"
                @change="handleTableChange"
            >
                <template #bodyCell="{ column, record }">
                    <template v-if="column.key === 'version'">
                        <nn-tag :color="getVersionColor(record.version)">
                            {{ record.version.toUpperCase() }}
                        </nn-tag>
                    </template>
                    <template v-else-if="column.key === 'status'">
                        <nn-tag :color="getStatusColor(record.status)">
                            {{ getStatusText(record.status) }}
                        </nn-tag>
                    </template>
                    <template v-else-if="column.key === 'timestamp'">
                        {{ formatTimestamp(record.timestamp) }}
                    </template>
                    <template v-else-if="column.key === 'action'">
                        <nn-space>
                            <nn-button
                                type="link"
                                size="small"
                                :loading="pendingDetail?.id === record.id"
                                @click="showTrapDetail(record)"
                            >
                                <template #icon><EyeOutlined /></template>
                                详情
                            </nn-button>
                        </nn-space>
                    </template>
                </template>
            </nn-table>
        </nn-card>

        <!-- Trap详情模态框 -->
        <nn-modal
            v-if="runtimeReady"
            v-model:open="detailModalVisible"
            title="Trap 详情"
            :footer="null"
            class="modal-xlarge trap-detail-modal"
        >
            <div v-if="selectedTrap" class="trap-detail">
                <nn-tabs v-model:active-key="detailTabKey" size="small" class="trap-detail-tabs">
                    <nn-tab-pane key="basic" tab="基本信息">
                        <nn-descriptions :column="2" bordered size="small">
                            <nn-descriptions-item label="Trap ID">{{ selectedTrap.id }}</nn-descriptions-item>
                            <nn-descriptions-item label="接收时间">
                                {{ formatTimestamp(selectedTrap.timestamp) }}
                            </nn-descriptions-item>
                            <nn-descriptions-item label="源IP地址">{{ selectedTrap.sourceIp }}</nn-descriptions-item>
                            <nn-descriptions-item label="源端口">{{ selectedTrap.sourcePort }}</nn-descriptions-item>
                            <nn-descriptions-item label="SNMP版本">
                                <nn-tag :color="getVersionColor(selectedTrap.version)">
                                    {{ selectedTrap.version.toUpperCase() }}
                                </nn-tag>
                            </nn-descriptions-item>
                            <nn-descriptions-item label="状态">
                                <nn-tag :color="getStatusColor(selectedTrap.status)">
                                    {{ getStatusText(selectedTrap.status) }}
                                </nn-tag>
                            </nn-descriptions-item>
                            <nn-descriptions-item v-if="selectedTrap.community" label="Community">
                                {{ selectedTrap.community }}
                            </nn-descriptions-item>
                            <nn-descriptions-item v-if="selectedTrap.enterpriseOid" label="企业OID">
                                {{ selectedTrap.enterpriseOid }}
                            </nn-descriptions-item>
                            <nn-descriptions-item v-if="selectedTrap.enterpriseName" label="企业名称">
                                {{ selectedTrap.enterpriseName }}
                            </nn-descriptions-item>
                            <nn-descriptions-item v-if="selectedTrap.trapOid" label="Trap OID">
                                {{ selectedTrap.trapOid }}
                            </nn-descriptions-item>
                            <nn-descriptions-item v-if="selectedTrap.trapName" label="Trap 名称">
                                {{ selectedTrap.trapName }}
                            </nn-descriptions-item>
                            <nn-descriptions-item
                                v-if="hasTrapField(selectedTrap.genericType) || hasTrapField(selectedTrap.specificType)"
                                label="Trap类型"
                            >
                                <div class="trap-type-inline">
                                    <span v-if="hasTrapField(selectedTrap.genericType)">
                                        通用: {{ selectedTrap.genericType }}
                                    </span>
                                    <span v-if="hasTrapField(selectedTrap.specificType)">
                                        特定: {{ selectedTrap.specificType }}
                                    </span>
                                </div>
                            </nn-descriptions-item>
                        </nn-descriptions>
                    </nn-tab-pane>

                    <nn-tab-pane key="varbinds" tab="绑定变量">
                        <nn-table
                            :columns="varbindColumns"
                            :data-source="selectedTrap.varbinds || []"
                            size="small"
                            row-key="oid"
                            class="varbind-detail-table"
                            :pagination="false"
                            :scroll="{ x: 900, y: 320 }"
                        >
                            <template #bodyCell="{ column, record }">
                                <template v-if="column.key === 'value'">
                                    <div class="varbind-value">
                                        <nn-typography-text copyable>
                                            {{ record.displayValue ?? record.value }}
                                        </nn-typography-text>
                                        <div v-if="record.valueName" class="varbind-value-name">
                                            {{ record.valueName }}
                                        </div>
                                    </div>
                                </template>
                            </template>
                        </nn-table>
                    </nn-tab-pane>
                </nn-tabs>
            </div>
        </nn-modal>
    </div>
</template>

<script setup>
    import { useSnmp } from '../../platform/snmp';
    import {
        computed,
        onActivated,
        onBeforeUnmount,
        onDeactivated,
        onMounted,
        reactive,
        ref,
        shallowRef,
        watch
    } from 'vue';
    import { notify } from '../../utils/notify';
    import { DeleteOutlined, EyeOutlined } from 'netnexus-ui/icons';

    import { SNMP_TRAP_STATUS, SNMP_SUB_EVT_TYPES, SNMP_EVENT_PAGE_ID } from '../../const/snmpConst';
    import dayjs from 'dayjs';
    import EventBus from '../../utils/eventBus';
    import { useSnmpRuntime } from './useSnmpRuntime';

    const { snmpApi } = useSnmp();

    defineOptions({ name: 'SnmpTrap' });

    const loading = ref(false);
    const clearLoading = ref(false);
    const detailModalVisible = ref(false);
    const detailTabKey = ref('basic');
    const selectedTrap = ref(null);
    const pendingDetail = shallowRef(null);
    const traps = ref([]);
    const snmpRuntime = useSnmpRuntime();
    const runtimeReady = computed(() => snmpRuntime.ready);
    const TRAP_LIST_REFRESH_INTERVAL_MS = 1000;
    let trapListLoading = false;
    let trapListRefreshTimer = null;
    let lastTrapListRefreshAt = 0;
    let pendingTrapListRefresh = false;
    let trapListRequestRevision = 0;
    let pendingClear = null;
    const resyncRevision = ref(0);

    const isCurrentRuntime = runtimeRevision => snmpRuntime.ready && runtimeRevision === snmpRuntime.runtimeRevision;

    // 统计数据
    const totalTraps = ref(0);
    const todayTraps = ref(0);
    const recentTraps = ref(0);
    const onlineAgents = ref(0);

    // 筛选器
    const filters = reactive({
        version: null,
        sourceIp: '',
        community: '',
        timeRange: null
    });

    // 分页配置
    const pagination = reactive({
        current: 1,
        pageSize: 20,
        total: 0,
        showSizeChanger: false,
        showQuickJumper: true,
        showTotal: total => '共 ' + total + ' 条，每页 20 条'
    });

    // 表格列定义
    const columns = [
        {
            title: 'Trap ID',
            dataIndex: 'id',
            key: 'id',
            width: 120,
            sorter: true
        },
        {
            title: '接收时间',
            dataIndex: 'timestamp',
            key: 'timestamp',
            width: 160,
            sorter: true
        },
        {
            title: '源IP',
            dataIndex: 'sourceIp',
            key: 'sourceIp',
            width: 120
        },
        {
            title: 'SNMP版本',
            dataIndex: 'version',
            key: 'version',
            width: 100
        },
        {
            title: 'Community',
            dataIndex: 'community',
            key: 'community',
            width: 120,
            ellipsis: true
        },
        {
            title: '企业OID',
            dataIndex: 'enterpriseOid',
            key: 'enterpriseOid',
            width: 200,
            ellipsis: true
        },
        {
            title: 'Trap名称',
            dataIndex: 'trapName',
            key: 'trapName',
            width: 180,
            ellipsis: true
        },
        {
            title: '状态',
            dataIndex: 'status',
            key: 'status',
            width: 100
        },
        {
            title: '操作',
            key: 'action',
            width: 100,
            fixed: 'right'
        }
    ];

    // 变量绑定表格列
    const varbindColumns = [
        {
            title: 'OID',
            dataIndex: 'oid',
            key: 'oid',
            width: 260,
            ellipsis: true
        },
        {
            title: '名称',
            dataIndex: 'oidName',
            key: 'oidName',
            width: 220,
            ellipsis: true
        },
        {
            title: '类型',
            dataIndex: 'type',
            key: 'type',
            width: 100,
            ellipsis: true
        },
        {
            title: '值',
            dataIndex: 'value',
            key: 'value',
            ellipsis: true
        }
    ];

    const getVersionColor = version => {
        const colors = {
            v1: 'blue',
            v2c: 'green',
            v3: 'purple'
        };
        return colors[version] || 'default';
    };

    const getStatusColor = status => {
        const colors = {
            [SNMP_TRAP_STATUS.WAITING]: 'orange',
            [SNMP_TRAP_STATUS.RECEIVED]: 'green',
            [SNMP_TRAP_STATUS.PROCESSED]: 'blue',
            [SNMP_TRAP_STATUS.ERROR]: 'red'
        };
        return colors[status] || 'default';
    };

    const getStatusText = status => {
        const texts = {
            [SNMP_TRAP_STATUS.WAITING]: '等待中',
            [SNMP_TRAP_STATUS.RECEIVED]: '已接收',
            [SNMP_TRAP_STATUS.PROCESSED]: '已处理',
            [SNMP_TRAP_STATUS.ERROR]: '错误'
        };
        return texts[status] || status;
    };

    const formatTimestamp = timestamp => {
        return dayjs(timestamp).format('YYYY-MM-DD HH:mm:ss');
    };

    const hasTrapField = value => value !== null && value !== undefined && value !== '';

    const toQueryTime = value => {
        if (!value) {
            return null;
        }

        return typeof value.toISOString === 'function' ? value.toISOString() : dayjs(value).toISOString();
    };

    const buildTrapListQuery = () => {
        const query = {
            page: pagination.current,
            pageSize: pagination.pageSize,
            filters: {
                version: filters.version,
                sourceIp: (filters.sourceIp || '').trim(),
                community: (filters.community || '').trim()
            }
        };

        if (filters.timeRange && filters.timeRange.length === 2) {
            query.filters.timeRange = {
                start: toQueryTime(filters.timeRange[0]),
                end: toQueryTime(filters.timeRange[1])
            };
        }

        return query;
    };

    const getPageStatsFallback = list => {
        const now = dayjs();
        const todayStart = now.startOf('day');
        const recentStart = now.subtract(1, 'hour');
        const sourceIps = new Set();
        let today = 0;
        let recent = 0;

        list.forEach(trap => {
            if (trap.sourceIp) {
                sourceIps.add(trap.sourceIp);
            }

            const trapTime = dayjs(trap.timestamp);
            if (trapTime.isAfter(todayStart) || trapTime.isSame(todayStart)) {
                today++;
            }
            if (trapTime.isAfter(recentStart)) {
                recent++;
            }
        });

        return {
            todayTraps: today,
            recentTraps: recent,
            onlineAgents: sourceIps.size
        };
    };

    const normalizeTrapListPayload = payload => {
        if (Array.isArray(payload)) {
            const stats = getPageStatsFallback(payload);
            return {
                list: payload,
                page: 1,
                pageSize: pagination.pageSize,
                total: payload.length,
                totalTraps: payload.length,
                ...stats
            };
        }

        const list = Array.isArray(payload?.list) ? payload.list : [];
        const fallbackStats = getPageStatsFallback(list);
        const page = Number(payload?.page);
        const filteredTotal = Number(payload?.total);
        const receivedTotal = Number(payload?.totalTraps);
        const todayTotal = Number(payload?.todayTraps);
        const recentTotal = Number(payload?.recentTraps);
        const agentTotal = Number(payload?.onlineAgents);

        return {
            list,
            page: Number.isFinite(page) ? page : pagination.current,
            pageSize: pagination.pageSize,
            total: Number.isFinite(filteredTotal) ? filteredTotal : list.length,
            totalTraps: Number.isFinite(receivedTotal) ? receivedTotal : list.length,
            todayTraps: Number.isFinite(todayTotal) ? todayTotal : fallbackStats.todayTraps,
            recentTraps: Number.isFinite(recentTotal) ? recentTotal : fallbackStats.recentTraps,
            onlineAgents: Number.isFinite(agentTotal) ? agentTotal : fallbackStats.onlineAgents
        };
    };

    const setTrapPage = payload => {
        traps.value = payload.list;
        pagination.current = payload.page;
        pagination.total = payload.total;
        totalTraps.value = payload.totalTraps;
        todayTraps.value = payload.todayTraps;
        recentTraps.value = payload.recentTraps;
        onlineAgents.value = payload.onlineAgents;
    };

    const resetTrapPage = () => {
        trapListRequestRevision += 1;
        trapListLoading = false;
        loading.value = false;
        clearScheduledTrapRefresh();
        setTrapPage({
            list: [],
            page: 1,
            pageSize: pagination.pageSize,
            total: 0,
            totalTraps: 0,
            todayTraps: 0,
            recentTraps: 0,
            onlineAgents: 0
        });
        detailModalVisible.value = false;
        selectedTrap.value = null;
        pendingDetail.value = null;
    };

    const clearRuntimeDataset = () => {
        pendingClear = null;
        clearLoading.value = false;
        resetTrapPage();
    };

    const clearScheduledTrapRefresh = () => {
        if (trapListRefreshTimer) {
            clearTimeout(trapListRefreshTimer);
            trapListRefreshTimer = null;
        }
        pendingTrapListRefresh = false;
    };

    const scheduleTrapListRefresh = () => {
        if (!runtimeReady.value || !snmpRuntime.trapRunning || !pageActive || trapListRefreshTimer) {
            return;
        }

        const delay = Math.max(0, TRAP_LIST_REFRESH_INTERVAL_MS - (Date.now() - lastTrapListRefreshAt));
        trapListRefreshTimer = setTimeout(() => {
            trapListRefreshTimer = null;
            lastTrapListRefreshAt = Date.now();
            pagination.current = 1;
            loadTrapList(false);
        }, delay);
    };

    const loadTrapList = async (showLoading = true) => {
        if (!runtimeReady.value) {
            resetTrapPage();
            return;
        }
        if (trapListLoading && !showLoading) {
            pendingTrapListRefresh = true;
            return;
        }
        if (showLoading) clearScheduledTrapRefresh();

        const requestRevision = ++trapListRequestRevision;
        const runtimeRevision = snmpRuntime.runtimeRevision;
        try {
            trapListLoading = true;
            if (showLoading) {
                loading.value = true;
            }

            const result = await snmpApi.getTrapList(buildTrapListQuery());
            if (requestRevision !== trapListRequestRevision || !isCurrentRuntime(runtimeRevision)) return;
            if (result.status === 'success') {
                setTrapPage(normalizeTrapListPayload(result.data));
            } else if (showLoading) {
                notify.error(result.msg || '获取Trap列表失败');
            }
        } catch (error) {
            if (showLoading && requestRevision === trapListRequestRevision && isCurrentRuntime(runtimeRevision)) {
                notify.error('获取Trap列表失败: ' + error.message);
            }
        } finally {
            if (requestRevision === trapListRequestRevision && isCurrentRuntime(runtimeRevision)) {
                trapListLoading = false;
                if (showLoading) loading.value = false;
                if (pendingTrapListRefresh) {
                    pendingTrapListRefresh = false;
                    scheduleTrapListRefresh();
                }
            }
        }
    };

    const clearHistory = async () => {
        if (!runtimeReady.value || pendingClear) return;
        const request = { confirmed: false };
        pendingClear = request;
        try {
            clearLoading.value = true;
            const result = await snmpApi.clearTrapHistory();
            if (pendingClear !== request) return;
            if (result.status === 'success') {
                // The event may already have cleared the page and newer Traps may have arrived.
                if (!request.confirmed) resetTrapPage();
                notify.success(result.msg || '历史记录清空成功');
            } else {
                notify.error(result.msg || '清空失败');
            }
        } catch (error) {
            if (pendingClear === request) notify.error('清空失败: ' + error.message);
        } finally {
            if (pendingClear === request) {
                pendingClear = null;
                clearLoading.value = false;
            }
        }
    };

    const handleFilterChange = () => {
        pagination.current = 1;
        loadTrapList();
    };

    const handleTableChange = pag => {
        pagination.current = pag.current;
        loadTrapList();
    };

    const showTrapDetail = async trap => {
        let detail = trap;
        // Electron already supplies full rows. The Rust monitor fetches bindings
        // with the current MIB, even if no new traps arrived after a recompile.
        if (snmpApi.getTrapDetail) {
            const request = { id: trap.id };
            pendingDetail.value = request;
            const result = await snmpApi.getTrapDetail(request.id);
            // A later click, clearing the history or leaving the monitor invalidates this reply.
            if (pendingDetail.value !== request) return;
            pendingDetail.value = null;
            if (result.status !== 'success') {
                notify.error(result.msg || '获取 Trap 详情失败');
                return;
            }
            detail = result.data;
            const current = traps.value.find(row => row.id === request.id);
            if (current) current.trapName = detail.trapName;
        }
        selectedTrap.value = detail;
        detailTabKey.value = 'basic';
        detailModalVisible.value = true;
    };

    defineExpose({
        clearValidationErrors: () => {
            // 此组件无表单验证
        }
    });

    const handleSnmpEvent = respData => {
        if (respData.status === 'success') {
            const payload = respData.data || {};
            const type = payload.type;
            if (
                runtimeReady.value &&
                snmpRuntime.trapRunning &&
                (type === SNMP_SUB_EVT_TYPES.TRAP_BATCH_RECEIVED || type === SNMP_SUB_EVT_TYPES.TRAP_RECEIVED)
            ) {
                scheduleTrapListRefresh();
            } else if (type === SNMP_SUB_EVT_TYPES.HISTORY_CLEARED) {
                if (pendingClear) pendingClear.confirmed = true;
                resetTrapPage();
            }
        }
    };

    let pageActive = false;

    const activatePage = async () => {
        if (pageActive) {
            return;
        }
        pageActive = true;
        EventBus.on('snmp:event', SNMP_EVENT_PAGE_ID.PAGE_ID_SNMP_TRAP, handleSnmpEvent);
        EventBus.on('snmp:resync', SNMP_EVENT_PAGE_ID.PAGE_ID_SNMP_TRAP, () => {
            resyncRevision.value++;
        });
        if (runtimeReady.value) await loadTrapList();
    };

    const deactivatePage = () => {
        if (!pageActive) {
            return;
        }
        pageActive = false;
        clearRuntimeDataset();
        EventBus.off('snmp:event', SNMP_EVENT_PAGE_ID.PAGE_ID_SNMP_TRAP);
        EventBus.off('snmp:resync', SNMP_EVENT_PAGE_ID.PAGE_ID_SNMP_TRAP);
    };

    watch(
        [() => snmpRuntime.runtimeRevision, () => snmpRuntime.trapRevision, resyncRevision],
        ([runtime, listener], [oldRuntime, oldListener]) => {
            // Stopping the listener retains history. A new listener starts with an empty history.
            const page = runtime === oldRuntime && listener === oldListener ? pagination.current : 1;
            clearRuntimeDataset();
            pagination.current = page;
            if (runtimeReady.value && pageActive) void loadTrapList();
        }
    );

    onMounted(activatePage);
    onActivated(activatePage);
    onDeactivated(deactivatePage);
    onBeforeUnmount(deactivatePage);
</script>

<style scoped>
    :global(.trap-detail-modal .nn-modal-body) {
        height: min(440px, calc(92vh - 82px)) !important;
        min-height: min(440px, calc(92vh - 82px)) !important;
        max-height: min(440px, calc(92vh - 82px)) !important;
        overflow: hidden !important;
    }

    .snmp-trap-page {
        height: 100%;
        overflow: hidden;
    }

    .trap-card {
        display: flex;
        flex-direction: column;
        height: 100%;
        overflow: hidden;
    }

    .trap-card :deep(.nn-card-body) {
        display: flex;
        flex: 1;
        flex-direction: column;
        min-height: 0;
        overflow: hidden;
    }

    .stats-row,
    .filter-row {
        flex-shrink: 0;
    }

    .stats-row :deep(.nn-statistic-title) {
        margin-bottom: 2px;
        font-size: 13px;
    }

    .stats-row :deep(.nn-statistic-content) {
        font-size: 20px;
        line-height: 28px;
    }

    .filter-row {
        margin-top: 8px;
    }

    .varbind-value {
        min-width: 120px;
    }

    .varbind-value-name {
        margin-top: 4px;
        color: var(--nn-color-text-muted);
        font-size: 12px;
    }

    /* Trap 列表表格样式 */
    .trap-list-table {
        flex: 1;
        min-height: 0;
        overflow: hidden;
    }

    .trap-list-table :deep(.nn-spin-nested-loading),
    .trap-list-table :deep(.nn-spin-container) {
        display: flex;
        flex-direction: column;
        height: 100%;
        min-height: 0;
    }

    .trap-list-table :deep(.nn-table) {
        flex: 1;
        min-height: 0;
        overflow: hidden;
    }

    .trap-list-table :deep(.nn-table-body) {
        height: calc(100vh - 350px) !important;
        overflow-y: auto !important;
    }

    .trap-detail {
        height: 100%;
        min-height: 0;
    }

    .trap-detail-tabs {
        height: 100%;
        min-height: 0;
    }

    .trap-detail-tabs :deep(.nn-tabs-nav) {
        margin-bottom: 10px;
    }

    .trap-detail-tabs :deep(.nn-tabs-content-holder) {
        flex: 1 1 auto;
        min-height: 0;
        overflow: auto;
    }

    .trap-detail :deep(.nn-descriptions-item-label) {
        width: 112px;
        white-space: nowrap;
    }

    .trap-detail :deep(.nn-descriptions-item-content) {
        min-width: 0;
        word-break: break-all;
    }

    .trap-type-inline {
        display: flex;
        flex-wrap: wrap;
        gap: 10px;
        line-height: 22px;
    }

    /* 变量绑定详情表格样式 */
    .varbind-detail-table {
        min-height: 0;
    }

    .varbind-detail-table :deep(.nn-table-body) {
        height: 320px !important;
        overflow-y: auto !important;
    }

    @media (max-height: 760px) {
        .trap-list-table :deep(.nn-table-body) {
            height: calc(100vh - 365px) !important;
        }

        .varbind-detail-table :deep(.nn-table-body) {
            height: 260px !important;
        }
    }
</style>
