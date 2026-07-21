<template>
    <div class="nn-container hwtacacs-config-page">
        <nn-card title="HWTACACS+服务器配置">
            <nn-form :model="formData" :label-col="labelCol" :wrapper-col="wrapperCol">
                <nn-row :gutter="24">
                    <nn-col :span="8">
                        <nn-form-item label="监听端口">
                            <nn-tooltip :title="validationErrors.port" :open="!!validationErrors.port">
                                <nn-input-number
                                    v-model:value="formData.port"
                                    :min="1"
                                    :max="65535"
                                    style="width: 100%"
                                    :status="validationErrors.port ? 'error' : ''"
                                />
                            </nn-tooltip>
                        </nn-form-item>
                    </nn-col>
                    <nn-col :span="8">
                        <nn-form-item label="默认共享密钥">
                            <nn-tooltip :title="validationErrors.sharedSecret" :open="!!validationErrors.sharedSecret">
                                <nn-input-password
                                    v-model:value="formData.sharedSecret"
                                    :status="validationErrors.sharedSecret ? 'error' : ''"
                                />
                            </nn-tooltip>
                        </nn-form-item>
                    </nn-col>
                    <nn-col :span="4">
                        <nn-form-item label="拒绝未知客户端">
                            <nn-switch v-model:checked="formData.rejectUnknownClients" />
                        </nn-form-item>
                    </nn-col>
                    <nn-col :span="4">
                        <nn-form-item label="允许明文报文">
                            <nn-switch v-model:checked="formData.allowUnencrypted" />
                        </nn-form-item>
                    </nn-col>
                </nn-row>
                <nn-row :gutter="24">
                    <nn-col :span="16">
                        <nn-form-item label="配置文件">
                            <nn-input v-model:value="formData.configFilePath" readonly />
                        </nn-form-item>
                    </nn-col>
                    <nn-col :span="4">
                        <nn-form-item label="日志上限">
                            <nn-input-number
                                v-model:value="formData.maxHistory"
                                :min="1"
                                :max="10000"
                                style="width: 100%"
                            />
                        </nn-form-item>
                    </nn-col>
                    <nn-col :span="4">
                        <nn-form-item label="空闲超时(ms)">
                            <nn-input-number
                                v-model:value="formData.idleTimeoutMs"
                                :min="1000"
                                :max="3600000"
                                style="width: 100%"
                            />
                        </nn-form-item>
                    </nn-col>
                </nn-row>
                <div class="actions">
                    <nn-space>
                        <nn-button
                            type="primary"
                            :loading="serverLoading"
                            :disabled="isServerRunning"
                            @click="startServer"
                        >
                            启动服务器
                        </nn-button>
                        <nn-button type="primary" danger :disabled="!isServerRunning" @click="stopServer">
                            停止服务器
                        </nn-button>
                    </nn-space>
                </div>
            </nn-form>
        </nn-card>
        <nn-card title="服务状态" class="status-card">
            <nn-descriptions :column="3" bordered>
                <nn-descriptions-item label="服务状态">
                    <nn-tag :color="isServerRunning ? 'green' : 'red'">
                        {{ isServerRunning ? '运行中' : '已停止' }}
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
    import { ref, onMounted, onActivated, onDeactivated } from 'vue';
    import { notify } from '../../utils/notify';
    import EventBus from '../../utils/eventBus';
    import { DEFAULT_VALUES, HWTACACS_EVENT_PAGE_ID, HWTACACS_SUB_EVT_TYPES } from '../../const/hwtacacsConst';

    defineOptions({ name: 'HwtacacsConfig' });
    const labelCol = { style: { width: '130px' } };
    const wrapperCol = { span: 40 };
    const formData = ref({
        port: DEFAULT_VALUES.PORT,
        sharedSecret: DEFAULT_VALUES.SHARED_SECRET,
        rejectUnknownClients: false,
        allowUnencrypted: false,
        configFilePath: '',
        maxHistory: 500,
        idleTimeoutMs: 120000
    });
    const validationErrors = ref({});
    const serverLoading = ref(false);
    const isServerRunning = ref(false);
    const status = ref({});
    const requestCount = ref(0);
    const sessionCount = ref(0);
    const lastClient = ref('-');

    const validate = () => {
        const errors = {};
        const port = Number(formData.value.port);
        if (!Number.isInteger(port) || port < 1 || port > 65535) errors.port = '监听端口范围 1-65535';
        if (!String(formData.value.sharedSecret || '').trim()) errors.sharedSecret = '共享密钥不能为空';
        validationErrors.value = errors;
        return Object.keys(errors).length === 0;
    };
    const payload = () => {
        const value = JSON.parse(JSON.stringify(formData.value));
        delete value.configFilePath;
        return value;
    };
    const loadConfig = async () => {
        try {
            const result = await window.hwtacacsApi.getConfig();
            if (result.status === 'success' && result.data) formData.value = { ...formData.value, ...result.data };
        } catch (error) {
            notify.error(`加载 HWTACACS+ 配置失败: ${error.message}`);
        }
    };
    const startServer = async () => {
        if (!validate()) return notify.error('请检查输入的数据');
        serverLoading.value = true;
        try {
            const config = payload();
            const saved = await window.hwtacacsApi.saveConfig(config);
            if (saved.status !== 'success') return notify.error(saved.msg || '配置保存失败');
            const result = await window.hwtacacsApi.start(config);
            if (result.status === 'success') {
                isServerRunning.value = true;
                status.value = result.data || {};
                notify.success(result.msg);
            } else notify.error(result.msg || 'HWTACACS+ 服务启动失败');
        } catch (error) {
            notify.error(`HWTACACS+ 服务启动失败: ${error.message}`);
        } finally {
            serverLoading.value = false;
        }
    };
    const stopServer = async () => {
        try {
            const result = await window.hwtacacsApi.stop();
            if (result.status === 'success') {
                isServerRunning.value = false;
                requestCount.value = 0;
                sessionCount.value = 0;
                lastClient.value = '-';
                notify.success(result.msg);
            } else notify.error(result.msg);
        } catch (error) {
            notify.error(`HWTACACS+ 服务停止失败: ${error.message}`);
        }
    };
    const handleEvent = response => {
        if (response.status !== 'success') return;
        const event = response.data;
        if (event.type === HWTACACS_SUB_EVT_TYPES.REQUEST_RECEIVED) {
            requestCount.value = event.stats?.requestCount ?? requestCount.value + 1;
            sessionCount.value = event.stats?.sessionCount ?? sessionCount.value;
            lastClient.value = event.stats?.lastClient || '-';
        } else if (event.type === HWTACACS_SUB_EVT_TYPES.SERVER_STATUS) {
            isServerRunning.value = event.data.status === 'running';
            status.value = event.data || {};
        } else if (event.type === HWTACACS_SUB_EVT_TYPES.HISTORY_CLEARED) requestCount.value = 0;
        else if (event.type === HWTACACS_SUB_EVT_TYPES.SESSION_UPDATED)
            sessionCount.value = event.data.sessionCount || 0;
    };
    defineExpose({
        clearValidationErrors: () => {
            validationErrors.value = {};
        }
    });
    onMounted(loadConfig);
    onActivated(() => EventBus.on('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.CONFIG, handleEvent));
    onDeactivated(() => EventBus.off('hwtacacs:event', HWTACACS_EVENT_PAGE_ID.CONFIG));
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
    }
    .actions {
        margin-top: 12px;
        display: flex;
        justify-content: center;
    }
</style>
