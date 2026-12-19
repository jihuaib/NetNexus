<template>
    <div class="nn-container adaptive-list-page">
        <nn-row class="adaptive-form-row">
            <nn-col :span="24">
                <nn-card title="FTP服务器配置">
                    <nn-form :model="ftpConfig" :label-col="labelCol" :wrapper-col="wrapperCol">
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="服务器端口" name="port">
                                    <nn-tooltip
                                        :title="validationFtpConfigErrors.port"
                                        :open="!!validationFtpConfigErrors.port"
                                    >
                                        <nn-input
                                            v-model:value="ftpConfig.port"
                                            aria-label="服务器端口"
                                            :disabled="lockConfig"
                                            :status="validationFtpConfigErrors.port ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-form-item :wrapper-col="{ offset: 10, span: 20 }">
                            <nn-space>
                                <nn-button
                                    type="primary"
                                    :loading="serverLoading"
                                    :disabled="serverRunning || unavailable || configPending"
                                    @click="startFtp"
                                >
                                    启动服务器
                                </nn-button>
                                <nn-button
                                    type="primary"
                                    danger
                                    :loading="stopping"
                                    :disabled="!serverRunning || unavailable"
                                    @click="stopFtp"
                                >
                                    停止服务器
                                </nn-button>
                            </nn-space>
                        </nn-form-item>
                    </nn-form>
                </nn-card>
            </nn-col>
        </nn-row>

        <!-- 用户配置 -->
        <nn-row class="adaptive-form-row">
            <nn-col :span="24">
                <nn-card title="用户配置">
                    <nn-form :model="ftpUserConfig" :label-col="labelCol" :wrapper-col="wrapperCol">
                        <nn-row>
                            <nn-col :span="8">
                                <nn-form-item label="根目录" name="rootDir">
                                    <nn-tooltip
                                        :title="validationFtpUserErrors.rootDir"
                                        :open="!!validationFtpUserErrors.rootDir"
                                    >
                                        <TransferDirectory
                                            v-model:value="ftpUserConfig.rootDir"
                                            :status="validationFtpUserErrors.rootDir ? 'error' : ''"
                                            :disabled="lockUser"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="用户名" name="username">
                                    <nn-tooltip
                                        :title="validationFtpUserErrors.username"
                                        :open="!!validationFtpUserErrors.username"
                                    >
                                        <nn-input
                                            v-model:value="ftpUserConfig.username"
                                            aria-label="用户名"
                                            :disabled="lockUser"
                                            :status="validationFtpUserErrors.username ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="密码" name="password">
                                    <nn-tooltip
                                        :title="validationFtpUserErrors.password"
                                        :open="!!validationFtpUserErrors.password"
                                    >
                                        <nn-input-password
                                            v-model:value="ftpUserConfig.password"
                                            aria-label="密码"
                                            :disabled="lockUser"
                                            :placeholder="savedLogin ? '留空使用已保存密码' : ''"
                                            :status="validationFtpUserErrors.password ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-form-item :wrapper-col="{ offset: 10, span: 20 }">
                            <nn-space>
                                <nn-button type="primary" :disabled="lockUser" @click="addUser">添加用户</nn-button>
                                <nn-button type="default" :disabled="lockUser" @click="showUserList">
                                    用户列表
                                </nn-button>
                            </nn-space>
                        </nn-form-item>
                    </nn-form>
                </nn-card>
            </nn-col>
        </nn-row>

        <!-- FTP客户端列表 -->
        <nn-row class="adaptive-list-row">
            <nn-col :span="24">
                <nn-card title="FTP客户端列表" class="adaptive-list-card">
                    <div>
                        <nn-table
                            :columns="clientColumns"
                            :data-source="clientList"
                            :row-key="clientKey"
                            :pagination="{
                                pageSize: 20,
                                showSizeChanger: false,
                                position: ['bottomCenter'],
                                showTotal: total => '共 ' + total + ' 条，每页 20 条'
                            }"
                            :scroll="{ y: '100%' }"
                            size="small"
                            class="adaptive-table"
                        >
                            <template #bodyCell="{ column, record }">
                                <template v-if="column.key === 'action'">
                                    <nn-button type="link" @click="viewClientDetails(record)">详情</nn-button>
                                </template>
                            </template>
                        </nn-table>
                    </div>
                </nn-card>
            </nn-col>
        </nn-row>

        <nn-modal v-model:open="clientDetailsVisible" title="FTP客户端详情" :footer="null">
            <nn-descriptions v-if="selectedClient" :column="1" bordered size="small">
                <nn-descriptions-item label="客户端IP">{{ selectedClient.remoteIp }}</nn-descriptions-item>
                <nn-descriptions-item label="客户端端口">{{ selectedClient.remotePort }}</nn-descriptions-item>
                <nn-descriptions-item label="本地IP">{{ selectedClient.localIp }}</nn-descriptions-item>
                <nn-descriptions-item label="本地端口">{{ selectedClient.localPort }}</nn-descriptions-item>
                <nn-descriptions-item label="用户名">{{ selectedClient.username }}</nn-descriptions-item>
                <nn-descriptions-item label="状态">{{ selectedClient.status }}</nn-descriptions-item>
                <nn-descriptions-item label="连接时间">{{ selectedClient.connectedTime }}</nn-descriptions-item>
            </nn-descriptions>
        </nn-modal>

        <!-- 用户列表弹窗 -->
        <nn-modal
            v-model:open="userListModalVisible"
            title="用户列表"
            :mask-closable="false"
            class="modal-xlarge"
            @cancel="closeUserListModal"
        >
            <div>
                <nn-table
                    :columns="userListColumns"
                    :data-source="userList"
                    row-key="username"
                    :pagination="{
                        pageSize: 20,
                        showSizeChanger: false,
                        position: ['bottomCenter'],
                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                    }"
                    :scroll="{ y: 200 }"
                    size="small"
                >
                    <template #bodyCell="{ column, record, index }">
                        <template v-if="column.key === 'password'">
                            <span v-if="session">已保存</span>
                            <span
                                v-else
                                :title="passwordVisibility[index] ? '点击隐藏密码' : '点击显示密码'"
                                @click="togglePasswordVisibility(index)"
                            >
                                {{ passwordVisibility[index] ? record.password : '****' }}
                            </span>
                        </template>
                        <template v-if="column.key === 'action'">
                            <nn-button type="link" @click="loadUserItem(record)">使用</nn-button>
                            <nn-button type="link" danger @click="deleteUser(record)">删除</nn-button>
                        </template>
                    </template>
                </nn-table>
            </div>
            <template #footer>
                <nn-button type="primary" @click="closeUserListModal">关闭</nn-button>
            </template>
        </nn-modal>
    </div>
</template>

<script setup>
    import { ref, computed, onActivated, onDeactivated } from 'vue';
    import { notify } from '../../utils/notify';
    import TransferDirectory from '../../components/TransferDirectory.vue';
    import { useTransferPlatform, useTransferRuntime, useTransferList } from '../../platform/transfer';
    import {
        FormValidator,
        createFtpConfigValidationRules,
        createFtpUserValidationRules
    } from '../../utils/validationCommon';
    import { DEFAULT_VALUES, FTP_SUB_EVT_TYPES, FTP_EVENT_PAGE_ID } from '../../const/ftpConst';
    import EventBus from '../../utils/eventBus';

    defineOptions({
        name: 'FtpConfig'
    });

    const labelCol = { style: { width: '100px' } };
    const wrapperCol = { span: 40 };

    const ftpConfig = ref({
        port: DEFAULT_VALUES.DEFAULT_FTP_PORT
    });

    const ftpUserConfig = ref({
        rootDir: DEFAULT_VALUES.DEFAULT_FTP_ROOT_DIR,
        username: DEFAULT_VALUES.DEFAULT_FTP_USERNAME,
        password: DEFAULT_VALUES.DEFAULT_FTP_PASSWORD
    });

    const { session, ftpApi } = useTransferPlatform();
    const configPending = ref(true);
    const serverRunning = ref(false);
    const userList = ref([]);
    const savedLogin = computed(() =>
        Boolean(
            session &&
                userList.value.some(
                    user =>
                        user.username === ftpUserConfig.value.username && user.rootDir === ftpUserConfig.value.rootDir
                )
        )
    );
    const lockUser = computed(() => Boolean(session && (configPending.value || unavailable.value)));
    const lockConfig = computed(() => Boolean(session && (lockUser.value || serverRunning.value)));

    // 客户端列表
    const clientKey = row => [row.localIp, row.localPort, row.remoteIp, row.remotePort].join('|');
    const clientColumns = [
        {
            title: '客户端IP',
            dataIndex: 'remoteIp',
            key: 'remoteIp',
            ellipsis: true
        },
        {
            title: '客户端端口',
            dataIndex: 'remotePort',
            key: 'remotePort',
            ellipsis: true
        },
        {
            title: '用户名',
            dataIndex: 'username',
            key: 'username',
            ellipsis: true
        },
        {
            title: '状态',
            dataIndex: 'status',
            key: 'status',
            ellipsis: true
        },
        {
            title: '连接时间',
            dataIndex: 'connectedTime',
            key: 'connectedTime',
            ellipsis: true
        },
        {
            title: '操作',
            key: 'action'
        }
    ];

    const validationFtpUserErrors = ref({
        rootDir: '',
        username: '',
        password: ''
    });

    const validationFtpConfigErrors = ref({
        port: ''
    });

    let validatorFtpConfig = new FormValidator(validationFtpConfigErrors);
    validatorFtpConfig.addRules(createFtpConfigValidationRules());

    let validatorFtpUser = new FormValidator(validationFtpUserErrors);
    validatorFtpUser.addRules(createFtpUserValidationRules());

    const startFtp = async () => {
        let hasErrors = validatorFtpConfig.validate(ftpConfig.value);
        if (hasErrors) {
            notify.error('请检查配置信息是否正确');
            return;
        }

        hasErrors = !savedLogin.value && validatorFtpUser.validate(ftpUserConfig.value);
        if (hasErrors) {
            notify.error('请检查配置信息是否正确');
            return;
        }

        try {
            serverLoading.value = true;
            const ftpConfigPayload = JSON.parse(JSON.stringify(ftpConfig.value));
            const ftpUserConfigPayload = JSON.parse(JSON.stringify(ftpUserConfig.value));
            const saveResult = await ftpApi.saveFtpConfig(ftpConfigPayload);
            if (saveResult.status !== 'success') {
                notify.error(saveResult.msg || '配置文件保存失败');
                return;
            }

            const result = await ftpApi.startFtp(ftpConfigPayload, ftpUserConfigPayload);

            if (result.status === 'success') {
                notify.success('FTP服务器启动成功');
                serverRunning.value = true;
                if (session) ftpUserConfig.value.password = '';
            } else {
                notify.error(result.msg || 'FTP服务器启动失败');
            }
        } catch (error) {
            notify.error(`FTP服务器启动出错: ${error.message}`);
        } finally {
            serverLoading.value = false;
        }
    };

    // 暴露清空验证错误的方法给父组件
    defineExpose({
        clearValidationErrors: () => {
            if (validatorFtpConfig) {
                validatorFtpConfig.clearErrors();
            }
            if (validatorFtpUser) {
                validatorFtpUser.clearErrors();
            }
        }
    });

    const stopFtp = async () => {
        try {
            stopping.value = true;
            const result = await ftpApi.stopFtp();

            if (result.status === 'success') {
                notify.success('FTP服务器停止成功');
                serverRunning.value = false;
                clientList.value = [];
            } else {
                notify.error(result.msg || 'FTP服务器停止失败');
            }
        } catch (error) {
            notify.error(`FTP服务器停止出错: ${error.message}`);
        } finally {
            stopping.value = false;
        }
    };

    const onFtpEvt = result => {
        if (result.status !== 'success') return;
        const { type, opType, event, data } = result.data;
        if (type === FTP_SUB_EVT_TYPES.SERVER_STATUS && data.status === 'stopped') {
            clientList.value = [];
        }
        if (type !== FTP_SUB_EVT_TYPES.FTP_SUB_EVT_CONNCET) return;
        const key = clientKey(data);
        const index = clientList.value.findIndex(client => clientKey(client) === key);
        if (opType === 'remove') {
            if (index !== -1) clientList.value.splice(index, 1);
        } else if (opType === 'add' || opType === 'update' || event === 'update') {
            if (index === -1) clientList.value.push(data);
            else clientList.value[index] = data;
        }
    };

    const { rows: clientList } = useTransferList(
        'ftp',
        FTP_EVENT_PAGE_ID.PAGE_ID_FTP_CONFIG,
        ftpApi.getClientList,
        onFtpEvt,
        '加载FTP客户端失败'
    );

    const loadConfig = async () => {
        try {
            const result = await ftpApi.getFtpConfig();
            if (result.status === 'success') {
                if (result.data) ftpConfig.value = result.data;
            } else notify.error(result.msg || '加载FTP配置失败');
        } catch (error) {
            notify.error('加载FTP配置失败，' + error.message);
        }
    };

    const { serverLoading, stopping, unavailable } = useTransferRuntime(
        session,
        'ftp',
        loadConfig,
        (state, previous) => {
            serverRunning.value = state.running;
            if (state.running && (!previous?.running || state.revision !== previous.revision)) {
                ftpUserConfig.value = { username: state.username, rootDir: state.rootDir, password: '' };
            }
            if (!state.running) clientList.value = [];
        }
    );

    const loadUsers = async () => {
        const result = await ftpApi.getFtpUserList();
        if (result.status !== 'success') {
            notify.error(result.msg || '用户列表获取失败');
            return false;
        }
        userList.value = result.data || [];
        passwordVisibility.value = new Array(userList.value.length).fill(false);
        return true;
    };

    const usersId = Symbol('ftp-users');
    let initialized = false;
    onDeactivated(() => {
        if (session) EventBus.off('ftp:users-conflict', usersId);
    });

    onActivated(async () => {
        if (session) EventBus.on('ftp:users-conflict', usersId, loadUsers);
        if (initialized) return;
        initialized = true;
        try {
            await loadConfig();
            if ((await loadUsers()) && userList.value.length && !serverRunning.value) {
                loadUserItem(userList.value[0]);
            }
        } catch (error) {
            notify.error('初始化FTP配置出错，' + error.message);
        } finally {
            configPending.value = false;
        }
    });

    const addUser = async () => {
        let hasErrors = validatorFtpUser.validate(ftpUserConfig.value);
        if (hasErrors) {
            notify.error('请检查配置信息是否正确');
            return;
        }
        const payload = JSON.parse(JSON.stringify(ftpUserConfig.value));
        const result = await ftpApi.addFtpUser(payload);
        if (result.status === 'success') {
            if (session) {
                userList.value = result.data;
                ftpUserConfig.value.password = '';
            }
            notify.success(result.msg || '用户添加成功');
        } else {
            notify.error(result.msg || '用户添加失败');
        }
    };

    const showUserList = async () => {
        if (await loadUsers()) userListModalVisible.value = true;
    };

    const userListModalVisible = ref(false);
    const passwordVisibility = ref([]);
    const userListColumns = [
        {
            title: '根目录',
            dataIndex: 'rootDir',
            key: 'rootDir'
        },
        {
            title: '用户名',
            dataIndex: 'username',
            key: 'username'
        },
        {
            title: '密码',
            dataIndex: 'password',
            key: 'password'
        },
        {
            title: '操作',
            key: 'action'
        }
    ];

    // 关闭用户列表弹窗
    const closeUserListModal = () => {
        userListModalVisible.value = false;
    };

    // 切换密码显示状态
    const togglePasswordVisibility = index => {
        passwordVisibility.value[index] = !passwordVisibility.value[index];
    };

    // 加载用户列表项
    const loadUserItem = record => {
        if (!record) return;

        validatorFtpUser.clearErrors();
        ftpUserConfig.value = {
            rootDir: record.rootDir || '',
            username: record.username || '',
            password: record.password || ''
        };

        // 关闭弹窗
        closeUserListModal();
    };

    const deleteUser = async record => {
        const payload = JSON.parse(JSON.stringify(record));
        const result = await ftpApi.deleteFtpUser(payload);
        if (result.status === 'success') {
            notify.success(result.msg || '用户删除成功');
            // 删除用户后，更新用户列表
            const deletedIndex = userList.value.findIndex(item => item.username === record.username);
            userList.value = session ? result.data : userList.value.filter(item => item.username !== record.username);
            // 同时更新密码显示状态数组
            if (deletedIndex !== -1) {
                passwordVisibility.value.splice(deletedIndex, 1);
            }
        } else {
            notify.error(result.msg || '用户删除失败');
        }
    };

    const selectedClient = ref(null);
    const clientDetailsVisible = ref(false);
    const viewClientDetails = record => {
        selectedClient.value = record;
        clientDetailsVisible.value = true;
    };
</script>

<style scoped>
    .adaptive-list-page {
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        gap: 10px;
        overflow: hidden;
    }

    .adaptive-form-row {
        flex: 0 0 auto;
    }

    .adaptive-list-row {
        flex: 1 1 0;
        min-height: 0;
    }

    .adaptive-list-row :deep(.nn-col) {
        height: 100%;
        min-height: 0;
    }

    .adaptive-list-card {
        display: flex;
        flex-direction: column;
        height: 100%;
        overflow: hidden;
    }

    .adaptive-list-card :deep(.nn-card-body),
    .adaptive-list-card :deep(.nn-card-body > div) {
        flex: 1;
        min-height: 0;
        overflow: hidden;
        display: flex;
        flex-direction: column;
    }

    .adaptive-table,
    .adaptive-table :deep(.nn-spin-nested-loading),
    .adaptive-table :deep(.nn-spin-container) {
        flex: 1 1 0;
        height: 100%;
        min-height: 0;
    }

    .adaptive-table :deep(.nn-spin-container) {
        display: flex;
        flex-direction: column;
    }

    .adaptive-table :deep(.nn-table) {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }

    .adaptive-table :deep(.nn-table-container),
    .adaptive-table :deep(.nn-table-content) {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }

    .adaptive-table :deep(.nn-table-header) {
        flex: 0 0 auto;
        overflow: hidden !important;
    }

    .adaptive-table :deep(.nn-table-body) {
        flex: 1 1 0;
        min-height: 0;
        height: auto !important;
        max-height: none !important;
        overflow-y: auto !important;
    }

    .adaptive-table :deep(.nn-pagination) {
        flex: 0 0 auto;
        margin: 10px 0 0;
    }

    .adaptive-table :deep(.nn-table-thead > tr > th) {
        position: sticky;
        top: 0;
        z-index: 1;
    }
</style>
