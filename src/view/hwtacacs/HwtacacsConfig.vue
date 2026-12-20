<template>
    <div class="nn-container hwtacacs-config-page">
        <nn-card title="HWTACACS+服务器配置" class="config-card">
            <nn-form :model="formData" :label-col="labelCol" :wrapper-col="wrapperCol">
                <nn-row :gutter="24">
                    <nn-col :xs="24" :md="12" :xl="6">
                        <nn-form-item label="监听端口">
                            <nn-tooltip :title="validationErrors.port" :open="!!validationErrors.port">
                                <nn-input-number
                                    id="hwtacacs-port"
                                    v-model:value="formData.port"
                                    aria-label="监听端口"
                                    :min="1"
                                    :max="65535"
                                    :precision="0"
                                    style="width: 100%"
                                    :status="validationErrors.port ? 'error' : ''"
                                />
                            </nn-tooltip>
                        </nn-form-item>
                    </nn-col>
                    <nn-col :xs="24" :md="12" :xl="6">
                        <nn-form-item label="默认共享密钥">
                            <nn-tooltip :title="validationErrors.sharedSecret" :open="!!validationErrors.sharedSecret">
                                <nn-input-password
                                    id="hwtacacs-shared-secret"
                                    v-model:value="formData.sharedSecret"
                                    :placeholder="hasCredentials ? '已保存，留空保持不变' : ''"
                                    aria-label="默认共享密钥"
                                    :status="validationErrors.sharedSecret ? 'error' : ''"
                                />
                            </nn-tooltip>
                        </nn-form-item>
                    </nn-col>
                    <nn-col :xs="24" :md="12" :xl="6">
                        <nn-form-item label="拒绝未知客户端">
                            <nn-switch v-model:checked="formData.rejectUnknownClients" aria-label="拒绝未知客户端" />
                        </nn-form-item>
                    </nn-col>
                    <nn-col :xs="24" :md="12" :xl="6">
                        <nn-form-item label="允许明文报文">
                            <nn-switch v-model:checked="formData.allowUnencrypted" aria-label="允许明文报文" />
                        </nn-form-item>
                    </nn-col>
                </nn-row>
                <nn-row :gutter="24">
                    <nn-col :xs="24" :xl="12">
                        <nn-form-item label="配置文件">
                            <ServiceAccounts
                                v-if="session"
                                v-model:file="accounts"
                                :saved="hasCredentials"
                                :disabled="isServerRunning || serverLoading"
                            />
                            <nn-input v-else v-model:value="formData.configFilePath" aria-label="配置文件" readonly />
                        </nn-form-item>
                    </nn-col>
                    <nn-col :xs="24" :md="12" :xl="6">
                        <nn-form-item label="日志上限">
                            <nn-tooltip :title="validationErrors.maxHistory" :open="!!validationErrors.maxHistory">
                                <nn-input-number
                                    id="hwtacacs-max-history"
                                    v-model:value="formData.maxHistory"
                                    aria-label="日志上限"
                                    :min="1"
                                    :max="10000"
                                    :precision="0"
                                    :status="validationErrors.maxHistory ? 'error' : ''"
                                    style="width: 100%"
                                />
                            </nn-tooltip>
                        </nn-form-item>
                    </nn-col>
                    <nn-col :xs="24" :md="12" :xl="6">
                        <nn-form-item label="空闲超时(ms)">
                            <nn-tooltip
                                :title="validationErrors.idleTimeoutMs"
                                :open="!!validationErrors.idleTimeoutMs"
                            >
                                <nn-input-number
                                    id="hwtacacs-idle-timeout"
                                    v-model:value="formData.idleTimeoutMs"
                                    aria-label="空闲超时(ms)"
                                    :min="1000"
                                    :max="3600000"
                                    :precision="0"
                                    :status="validationErrors.idleTimeoutMs ? 'error' : ''"
                                    style="width: 100%"
                                />
                            </nn-tooltip>
                        </nn-form-item>
                    </nn-col>
                </nn-row>
                <div class="nn-helper-text">
                    <template v-if="session">
                        启动时导入 JSON 中的 users 和 clients。客户端单独配置的密钥优先于默认共享密钥。
                    </template>
                    <template v-else>
                        用户与客户端策略保存在配置文件中，修改后在下次启动时加载；客户端单独配置的密钥优先于默认共享密钥。
                    </template>
                </div>
                <div class="actions">
                    <nn-space>
                        <nn-button
                            type="primary"
                            :loading="serverLoading || runtimeStarting"
                            :disabled="disconnected || isServerRunning || configLoading || stopLoading"
                            @click="startServer"
                        >
                            启动服务器
                        </nn-button>
                        <nn-button
                            type="primary"
                            danger
                            :loading="stopLoading"
                            :disabled="disconnected || (!isServerRunning && !runtimeStarting)"
                            @click="stopServer"
                        >
                            停止服务器
                        </nn-button>
                    </nn-space>
                </div>
            </nn-form>
        </nn-card>
        <nn-card title="服务状态" class="status-card">
            <nn-descriptions :column="3" bordered>
                <nn-descriptions-item label="服务状态">
                    <nn-tag :color="isServerRunning ? 'green' : runtimeStarting ? 'processing' : 'red'">
                        {{ isServerRunning ? '运行中' : runtimeStarting ? '启动中' : '已停止' }}
                    </nn-tag>
                </nn-descriptions-item>
                <nn-descriptions-item label="IPv4端口">{{ status.port || formData.port }}</nn-descriptions-item>
                <nn-descriptions-item label="IPv6端口">{{ status.port6 || '-' }}</nn-descriptions-item>
                <nn-descriptions-item label="请求日志">{{ requestCount }}</nn-descriptions-item>
                <nn-descriptions-item label="活动计费会话">{{ sessionCount }}</nn-descriptions-item>
                <nn-descriptions-item label="最近客户端">{{ lastClient }}</nn-descriptions-item>
            </nn-descriptions>
        </nn-card>
    </div>
</template>

<script setup>
    import ServiceAccounts from '../../components/ServiceAccounts.vue';
    import { useService } from '../../platform/services';
    import { ref, onMounted, onActivated, onDeactivated, onUnmounted } from 'vue';
    import { notify } from '../../utils/notify';
    import EventBus from '../../utils/eventBus';
    import { DEFAULT_VALUES, HWTACACS_EVENT_PAGE_ID, HWTACACS_SUB_EVT_TYPES } from '../../const/hwtacacsConst';

    defineOptions({ name: 'HwtacacsConfig' });
    const { api, observe, disconnected, session, hasCredentials, accounts } = useService('hwtacacs');
    const labelCol = { style: { width: '130px' } };
    const wrapperCol = { style: { flex: '1 1 0', minWidth: 0 } };
    const formData = ref({
        port: DEFAULT_VALUES.PORT,
        sharedSecret: DEFAULT_VALUES.SHARED_SECRET,
        rejectUnknownClients: false,
        allowUnencrypted: false,
        configFilePath: '',
        maxHistory: DEFAULT_VALUES.MAX_HISTORY,
        idleTimeoutMs: DEFAULT_VALUES.IDLE_TIMEOUT_MS
    });
    const validationErrors = ref({});
    const serverLoading = ref(false);
    const stopLoading = ref(false);
    const configLoading = ref(true);
    const runtimeStarting = ref(false);
    const isServerRunning = ref(false);
    const status = ref({});
    const requestCount = ref(0);
    const sessionCount = ref(0);
    const lastClient = ref('-');
    let activated = false;
    let disposed = false;

    const validate = () => {
        const errors = {};
        const port = Number(formData.value.port);
        if (!Number.isInteger(port) || port < 1 || port > 65535) errors.port = '监听端口范围 1-65535';
        if (!hasCredentials.value && !String(formData.value.sharedSecret || '').trim())
            errors.sharedSecret = '共享密钥不能为空';
        const maxHistory = Number(formData.value.maxHistory);
        if (!Number.isInteger(maxHistory) || maxHistory < 1 || maxHistory > 10000)
            errors.maxHistory = '日志上限范围 1-10000';
        const idleTimeoutMs = Number(formData.value.idleTimeoutMs);
        if (!Number.isInteger(idleTimeoutMs) || idleTimeoutMs < 1000 || idleTimeoutMs > 3600000)
            errors.idleTimeoutMs = '空闲超时范围 1000-3600000 毫秒';
        validationErrors.value = errors;
        return Object.keys(errors).length === 0;
    };
    const payload = () => {
        const value = JSON.parse(JSON.stringify(formData.value));
        delete value.configFilePath;
        delete value.runtimeStatus;
        return value;
    };
    const applyStatus = value => {
        if (!value || typeof value !== 'object') return;
        if (value.status) {
            isServerRunning.value = value.status === 'running';
            runtimeStarting.value = value.status === 'starting';
        }
        status.value = { ...status.value, ...value };
        requestCount.value = value.requestCount ?? requestCount.value;
        sessionCount.value = value.sessionCount ?? sessionCount.value;
        lastClient.value = value.lastClient || (value.status === 'stopped' ? '-' : lastClient.value);
    };
    const loadConfig = async (loadForm = false) => {
        try {
            const result = await api.getConfig();
            if (disposed) return;
            if (result.status === 'success' && result.data) {
                const { runtimeStatus, ...config } = result.data;
                if (loadForm) formData.value = { ...formData.value, ...config };
                applyStatus(runtimeStatus);
            } else notify.error(result.msg || '加载 HWTACACS+ 配置失败');
        } catch (error) {
            if (!disposed) notify.error(`加载 HWTACACS+ 配置失败: ${error.message}`);
        } finally {
            configLoading.value = false;
        }
    };
    const startServer = async () => {
        if (serverLoading.value || runtimeStarting.value || isServerRunning.value) return;
        if (!validate()) return notify.error('请检查输入的数据');
        serverLoading.value = true;
        try {
            const config = payload();
            const saved = await api.saveConfig(config);
            if (saved.status !== 'success') return notify.error(saved.msg || '配置保存失败');
            if (session) Object.assign(formData.value, saved.data, { sharedSecret: '' });
            const result = await api.start(config);
            if (result.status === 'success') {
                applyStatus({ ...result.data, status: 'running' });
                notify.success(result.msg || 'HWTACACS+ 服务启动成功');
            } else notify.error(result.msg || 'HWTACACS+ 服务启动失败');
        } catch (error) {
            notify.error(`HWTACACS+ 服务启动失败: ${error.message}`);
        } finally {
            serverLoading.value = false;
        }
    };
    const stopServer = async () => {
        if (stopLoading.value) return;
        stopLoading.value = true;
        try {
            const result = await api.stop();
            if (result.status === 'success') {
                applyStatus({ status: 'stopped', requestCount: 0, sessionCount: 0, lastClient: '-' });
                notify.success(result.msg || 'HWTACACS+ 服务已停止');
            } else notify.error(result.msg || 'HWTACACS+ 服务停止失败');
        } catch (error) {
            notify.error(`HWTACACS+ 服务停止失败: ${error.message}`);
        } finally {
            stopLoading.value = false;
        }
    };
    const handleEvent = response => {
        if (response?.status !== 'success' || !response.data) return;
        const event = response.data;
        if (event.type === HWTACACS_SUB_EVT_TYPES.REQUEST_RECEIVED) {
            requestCount.value = event.stats?.requestCount ?? requestCount.value + 1;
            sessionCount.value = event.stats?.sessionCount ?? sessionCount.value;
            lastClient.value = event.stats?.lastClient || event.data?.clientAddress || '-';
        } else if (event.type === HWTACACS_SUB_EVT_TYPES.SERVER_STATUS) {
            applyStatus(event.data);
        } else if (event.type === HWTACACS_SUB_EVT_TYPES.HISTORY_CLEARED) {
            requestCount.value = 0;
            lastClient.value = '-';
        } else if (event.type === HWTACACS_SUB_EVT_TYPES.SESSION_UPDATED)
            sessionCount.value = event.data.sessionCount || 0;
    };
    defineExpose({
        clearValidationErrors: () => {
            validationErrors.value = {};
        }
    });
    observe(() => loadConfig(true), applyStatus);
    onMounted(() => loadConfig(true));
    onActivated(() => {
        EventBus.on('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.CONFIG, handleEvent);
        if (activated && !session) void loadConfig();
        activated = true;
    });
    onDeactivated(() => EventBus.off('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.CONFIG));
    onUnmounted(() => {
        disposed = true;
        EventBus.off('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.CONFIG);
    });
</script>

<style scoped>
    .hwtacacs-config-page {
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        gap: 10px;
        overflow: auto;
    }
    .status-card {
        flex: 1 1 auto;
        min-height: 0;
    }
    .config-card {
        flex: 0 0 auto;
    }
    .status-card :deep(.nn-card-body) {
        overflow: auto;
        min-width: 0;
    }
    .actions {
        margin-top: 12px;
        display: flex;
        justify-content: center;
    }
</style>
