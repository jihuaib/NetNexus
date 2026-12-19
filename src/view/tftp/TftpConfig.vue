<template>
    <div class="nn-container adaptive-config-page">
        <nn-row class="adaptive-config-row">
            <nn-col :span="24">
                <nn-card title="TFTP服务器配置">
                    <nn-form :model="formData" :label-col="labelCol" :wrapper-col="wrapperCol">
                        <nn-row :gutter="24">
                            <nn-col :span="8">
                                <nn-form-item label="监听端口">
                                    <nn-tooltip :title="validationErrors.port" :open="!!validationErrors.port">
                                        <nn-input-number
                                            v-model:value="formData.port"
                                            aria-label="监听端口"
                                            :disabled="lockConfig"
                                            :min="1"
                                            :max="65535"
                                            style="width: 100%"
                                            :status="validationErrors.port ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="16">
                                <nn-form-item label="根目录">
                                    <nn-tooltip :title="validationErrors.rootDir" :open="!!validationErrors.rootDir">
                                        <TransferDirectory
                                            v-model:value="formData.rootDir"
                                            :status="validationErrors.rootDir ? 'error' : ''"
                                            :disabled="lockConfig"
                                            placeholder="请选择 TFTP 文件根目录"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row :gutter="24">
                            <nn-col :span="8">
                                <nn-form-item label="块大小">
                                    <nn-tooltip
                                        :title="validationErrors.blockSize"
                                        :open="!!validationErrors.blockSize"
                                    >
                                        <nn-input-number
                                            v-model:value="formData.blockSize"
                                            aria-label="块大小"
                                            :disabled="lockConfig"
                                            :min="8"
                                            :max="65464"
                                            addon-after="字节"
                                            style="width: 100%"
                                            :status="validationErrors.blockSize ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="超时时间">
                                    <nn-tooltip :title="validationErrors.timeout" :open="!!validationErrors.timeout">
                                        <nn-input-number
                                            v-model:value="formData.timeout"
                                            aria-label="超时时间"
                                            :disabled="lockConfig"
                                            :min="1"
                                            :max="255"
                                            addon-after="秒"
                                            style="width: 100%"
                                            :status="validationErrors.timeout ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="重传次数">
                                    <nn-tooltip :title="validationErrors.retries" :open="!!validationErrors.retries">
                                        <nn-input-number
                                            v-model:value="formData.retries"
                                            aria-label="重传次数"
                                            :disabled="lockConfig"
                                            :min="0"
                                            :max="20"
                                            style="width: 100%"
                                            :status="validationErrors.retries ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row :gutter="24">
                            <nn-col :span="8">
                                <nn-form-item label="允许读取(下载)">
                                    <nn-switch v-model:checked="formData.allowRead" :disabled="lockConfig" />
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="允许写入(上传)">
                                    <nn-switch v-model:checked="formData.allowWrite" :disabled="lockConfig" />
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <div class="nn-helper-text" style="margin-top: 8px">
                            默认端口为 69（绑定该端口通常需要管理员/root 权限）。支持 RFC 2347/2348/2349
                            选项协商（blksize、timeout、tsize）。
                        </div>

                        <div style="margin-top: 12px; display: flex; justify-content: center">
                            <nn-space>
                                <nn-button
                                    type="primary"
                                    :loading="serverLoading"
                                    :disabled="isServerRunning || unavailable || configPending"
                                    @click="startTftp"
                                >
                                    启动服务器
                                </nn-button>
                                <nn-button
                                    type="primary"
                                    danger
                                    :loading="stopping"
                                    :disabled="!isServerRunning || unavailable"
                                    @click="stopTftp"
                                >
                                    停止服务器
                                </nn-button>
                            </nn-space>
                        </div>
                    </nn-form>
                </nn-card>
            </nn-col>
        </nn-row>

        <nn-row class="adaptive-config-fill-row">
            <nn-col :span="24">
                <nn-card title="服务状态" class="adaptive-config-fill-card">
                    <nn-descriptions :column="2" bordered>
                        <nn-descriptions-item label="服务状态">
                            <nn-tag :color="disconnected ? 'warning' : isServerRunning ? 'green' : 'red'">
                                {{ disconnected ? '状态待同步' : isServerRunning ? '运行中' : '已停止' }}
                            </nn-tag>
                        </nn-descriptions-item>
                        <nn-descriptions-item label="监听端口">{{ activeConfig.port }}</nn-descriptions-item>
                        <nn-descriptions-item label="根目录" :span="2">
                            {{ activeConfig.rootDir || '-' }}
                        </nn-descriptions-item>
                        <nn-descriptions-item label="块大小">{{ activeConfig.blockSize }} 字节</nn-descriptions-item>
                        <nn-descriptions-item label="已记录传输">{{ transferCount }}</nn-descriptions-item>
                        <nn-descriptions-item label="最近传输时间">{{ lastTransferAt }}</nn-descriptions-item>
                        <nn-descriptions-item label="最近客户端">{{ lastClient }}</nn-descriptions-item>
                    </nn-descriptions>
                </nn-card>
            </nn-col>
        </nn-row>
    </div>
</template>

<script setup>
    import { ref, computed, onActivated, onDeactivated } from 'vue';
    import { notify } from '../../utils/notify';
    import TransferDirectory from '../../components/TransferDirectory.vue';
    import { useTransferPlatform, useTransferRuntime } from '../../platform/transfer';
    import { DEFAULT_VALUES, TFTP_SUB_EVT_TYPES, TFTP_EVENT_PAGE_ID } from '../../const/tftpConst';
    import EventBus from '../../utils/eventBus';

    defineOptions({ name: 'TftpConfig' });

    const labelCol = { style: { width: '120px' } };
    const wrapperCol = { span: 40 };

    const formData = ref({
        port: DEFAULT_VALUES.DEFAULT_TFTP_PORT,
        rootDir: DEFAULT_VALUES.DEFAULT_TFTP_ROOT_DIR,
        blockSize: DEFAULT_VALUES.DEFAULT_TFTP_BLOCK_SIZE,
        timeout: DEFAULT_VALUES.DEFAULT_TFTP_TIMEOUT,
        retries: DEFAULT_VALUES.DEFAULT_TFTP_RETRIES,
        allowRead: DEFAULT_VALUES.DEFAULT_TFTP_ALLOW_READ,
        allowWrite: DEFAULT_VALUES.DEFAULT_TFTP_ALLOW_WRITE
    });

    const validationErrors = ref({
        port: '',
        rootDir: '',
        blockSize: '',
        timeout: '',
        retries: ''
    });

    const { session, tftpApi } = useTransferPlatform();
    const configPending = ref(true);
    const activeConfig = computed(() => session?.transfers.tftp.runtime.value?.config || formData.value);
    const lockConfig = computed(() =>
        Boolean(session && (configPending.value || unavailable.value || isServerRunning.value))
    );
    const isServerRunning = ref(false);
    const transferCount = ref(0);
    const lastTransferAt = ref('-');
    const lastClient = ref('-');

    const emptyErrors = () => ({ port: '', rootDir: '', blockSize: '', timeout: '', retries: '' });

    const validateConfig = () => {
        const errors = {};
        const port = Number(formData.value.port);
        const blockSize = Number(formData.value.blockSize);
        const timeout = Number(formData.value.timeout);
        const retries = Number(formData.value.retries);

        if (!Number.isInteger(port) || port < 1 || port > 65535) {
            errors.port = '端口范围 1-65535';
        }
        if (!formData.value.rootDir) {
            errors.rootDir = '请选择根目录';
        }
        if (!Number.isInteger(blockSize) || blockSize < 8 || blockSize > 65464) {
            errors.blockSize = '块大小范围 8-65464';
        }
        if (!Number.isInteger(timeout) || timeout < 1 || timeout > 255) {
            errors.timeout = '超时范围 1-255 秒';
        }
        if (!Number.isInteger(retries) || retries < 0 || retries > 20) {
            errors.retries = '重传次数范围 0-20';
        }

        validationErrors.value = { ...emptyErrors(), ...errors };
        return Object.keys(errors).length === 0;
    };

    const loadConfig = async () => {
        configPending.value = true;
        try {
            const result = await tftpApi.getTftpConfig();
            if (result.status === 'success') {
                if (result.data) formData.value = { ...formData.value, ...result.data };
            } else notify.error(result.msg || '加载配置失败');
        } catch (error) {
            notify.error('加载配置失败，' + error.message);
        } finally {
            configPending.value = false;
        }
    };

    const { serverLoading, stopping, unavailable, disconnected } = useTransferRuntime(
        session,
        'tftp',
        loadConfig,
        state => {
            isServerRunning.value = state.running;
            transferCount.value = state.stats?.transferCount ?? 0;
            lastTransferAt.value = state.stats?.lastTransferAt || '-';
            lastClient.value = state.stats?.lastClient || '-';
        }
    );

    const startTftp = async () => {
        if (!validateConfig()) {
            notify.error('请检查输入的数据');
            return;
        }

        try {
            serverLoading.value = true;
            const payload = JSON.parse(JSON.stringify(formData.value));
            const saveResult = await tftpApi.saveTftpConfig(payload);
            if (saveResult.status !== 'success') {
                notify.error(saveResult.msg || '配置文件保存失败');
                return;
            }

            const startResult = await tftpApi.startTftp(payload);
            if (startResult.status === 'success') {
                isServerRunning.value = true;
                notify.success(startResult.msg || 'TFTP服务启动成功');
            } else {
                notify.error(startResult.msg || 'TFTP服务启动失败');
            }
        } catch (error) {
            notify.error('TFTP服务启动失败: ' + error.message);
        } finally {
            serverLoading.value = false;
        }
    };

    const stopTftp = async () => {
        try {
            stopping.value = true;
            const result = await tftpApi.stopTftp();
            if (result.status === 'success') {
                notify.success(result.msg || 'TFTP服务已停止');
                isServerRunning.value = false;
                transferCount.value = 0;
                lastTransferAt.value = '-';
                lastClient.value = '-';
            } else {
                notify.error(result.msg || 'TFTP服务停止失败');
            }
        } catch (error) {
            notify.error('TFTP服务停止失败: ' + error.message);
        } finally {
            stopping.value = false;
        }
    };

    const handleTftpEvent = respData => {
        if (respData.status !== 'success') {
            return;
        }

        const payload = respData.data;
        if (payload.type === TFTP_SUB_EVT_TYPES.TRANSFER_UPDATE) {
            transferCount.value = payload.stats?.transferCount ?? transferCount.value;
            lastTransferAt.value = payload.stats?.lastTransferAt || lastTransferAt.value;
            lastClient.value = payload.stats?.lastClient || lastClient.value;
        } else if (payload.type === TFTP_SUB_EVT_TYPES.SERVER_STATUS) {
            isServerRunning.value = payload.data.status === 'running';
            if (!isServerRunning.value) {
                transferCount.value = 0;
                lastTransferAt.value = '-';
                lastClient.value = '-';
            }
        } else if (payload.type === TFTP_SUB_EVT_TYPES.HISTORY_CLEARED) {
            transferCount.value = 0;
            lastTransferAt.value = '-';
            lastClient.value = '-';
        }
    };

    defineExpose({
        clearValidationErrors: () => {
            validationErrors.value = emptyErrors();
        }
    });

    let initialized = false;
    onActivated(() => {
        if (!initialized) {
            initialized = true;
            loadConfig();
        }
        if (!session) EventBus.on('tftp:event', TFTP_EVENT_PAGE_ID.PAGE_ID_TFTP_CONFIG, handleTftpEvent);
    });

    onDeactivated(() => {
        if (!session) EventBus.off('tftp:event', TFTP_EVENT_PAGE_ID.PAGE_ID_TFTP_CONFIG);
    });
</script>

<style scoped>
    .adaptive-config-page {
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        gap: 10px;
        overflow: hidden;
    }

    .adaptive-config-row {
        flex: 0 0 auto;
    }

    .adaptive-config-fill-row {
        flex: 1 1 0;
        min-height: 0;
    }

    .adaptive-config-fill-row :deep(.nn-col) {
        height: 100%;
        min-height: 0;
    }

    .adaptive-config-fill-card {
        display: flex;
        flex-direction: column;
        height: 100%;
        overflow: hidden;
    }

    .adaptive-config-fill-card :deep(.nn-card-body) {
        flex: 1;
        min-height: 0;
        overflow: auto;
    }
</style>
