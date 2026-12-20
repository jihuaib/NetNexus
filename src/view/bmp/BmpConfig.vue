<template>
    <div class="nn-container adaptive-list-page" data-testid="bmp-config-page">
        <nn-row class="adaptive-form-row">
            <nn-col :span="24">
                <nn-card title="BMP服务器配置">
                    <nn-alert
                        v-if="runtimeFailureMessage"
                        type="error"
                        message="BMP服务已安全停止"
                        :description="runtimeFailureMessage"
                        show-icon
                        variant="subtle"
                        data-testid="bmp-runtime-failure"
                        class="bmp-runtime-alert"
                    />
                    <nn-form
                        v-if="configReady"
                        :model="bmpConfig"
                        :label-col="labelCol"
                        :wrapper-col="wrapperCol"
                        @finish="startBmp"
                    >
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="服务端端口" name="port">
                                    <nn-tooltip :title="validationErrors.port" :open="!!validationErrors.port">
                                        <nn-input
                                            v-model:value="bmpConfig.port"
                                            data-testid="bmp-port-input"
                                            :status="validationErrors.port ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="处理线程数" name="threadCount">
                                    <nn-tooltip
                                        :title="validationErrors.threadCount"
                                        :open="!!validationErrors.threadCount"
                                    >
                                        <nn-input-number
                                            v-model:value="bmpConfig.threadCount"
                                            data-testid="bmp-thread-count-input"
                                            :min="1"
                                            :max="MAX_BMP_THREAD_COUNT"
                                            :precision="0"
                                            style="width: 100%"
                                            :status="validationErrors.threadCount ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                    <div class="nn-helper-text">
                                        收发处理与数据库写入各使用此数量的线程，最多同时接入此数量的客户端；超限连接将被拒绝。
                                        保存后下次启动生效。
                                    </div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="认证方式" name="authType">
                                    <nn-radio-group
                                        v-model:value="bmpConfig.authType"
                                        aria-label="BMP认证方式"
                                        data-testid="bmp-auth-type-group"
                                        @change="clearAuthenticationError"
                                    >
                                        <nn-radio value="none">无认证</nn-radio>
                                        <nn-radio value="tcp-ao" :disabled="authUnavailable">
                                            TCP-AO（强制双向认证）
                                        </nn-radio>
                                        <nn-radio value="tcp-md5" :disabled="authUnavailable">
                                            TCP MD5（对端共享密钥）
                                        </nn-radio>
                                    </nn-radio-group>
                                    <div v-if="authUnavailable" class="nn-helper-text">当前系统不支持 TCP 认证。</div>
                                    <div v-else class="nn-helper-text">
                                        TCP-AO 与 TCP MD5 仅在支持相应能力的 Linux
                                        内核上生效。启用后只会将通过认证且匹配所选 Profile 的连接交给
                                        BMP，不会回退到普通 TCP。
                                    </div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row v-if="bmpConfig.authType === BMP_AUTH_TYPE.TCP_AO">
                            <nn-col :span="24">
                                <nn-form-item label="TCP-AO 对端" name="tcpAoProfileIds">
                                    <template v-if="tcpAoProfileOptions.length > 0">
                                        <nn-alert
                                            v-if="!tcpAoProfileOptions.some(profile => profile.available)"
                                            type="warning"
                                            message="当前没有可用的 TCP-AO Profile"
                                            description="请检查已保存密钥及发送有效期；下方列表会标明每个 Profile 的不可用原因。"
                                            show-icon
                                            variant="subtle"
                                            data-testid="bmp-tcp-ao-profile-unavailable"
                                            class="tcp-auth-profile-alert"
                                        />
                                        <nn-tooltip
                                            :title="validationErrors.tcpAoProfileIds"
                                            :open="!!validationErrors.tcpAoProfileIds"
                                        >
                                            <nn-select
                                                v-model:value="bmpConfig.tcpAoProfileIds"
                                                mode="multiple"
                                                aria-label="BMP TCP-AO 对端 Profile"
                                                data-testid="bmp-tcp-ao-profile-select"
                                                :loading="tcpAoProfilesLoading"
                                                :status="validationErrors.tcpAoProfileIds ? 'error' : ''"
                                                placeholder="请选择允许连接的对端 Profile"
                                                style="width: min(720px, 100%)"
                                                @change="clearAuthenticationError"
                                            >
                                                <nn-select-option
                                                    v-for="profile in tcpAoProfileOptions"
                                                    :key="profile.id"
                                                    :value="profile.id"
                                                    :disabled="!profile.available"
                                                >
                                                    {{ profile.name }} · {{ profile.peer }} ·
                                                    {{
                                                        profile.available
                                                            ? profile.keySummary
                                                            : profile.unavailableReason
                                                    }}
                                                </nn-select-option>
                                            </nn-select>
                                        </nn-tooltip>
                                        <div v-if="selectedTcpAoProfileSummary" class="tcp-auth-profile-summary">
                                            <nn-tag color="green">
                                                已选择 {{ selectedTcpAoProfiles.length }} 个对端范围
                                            </nn-tag>
                                            <span>{{ selectedTcpAoProfileSummary }}</span>
                                        </div>
                                        <div
                                            v-if="tcpAoSelectionWarning"
                                            class="tcp-auth-selection-warning"
                                            role="alert"
                                            data-testid="bmp-tcp-ao-selection-warning"
                                        >
                                            {{ tcpAoSelectionWarning }}
                                        </div>
                                    </template>
                                    <nn-alert
                                        v-else-if="!tcpAoProfilesLoading"
                                        type="warning"
                                        message="尚无 TCP-AO Profile"
                                        description="请先在设置中添加 Profile 并保存密钥，然后返回此处选择。"
                                        show-icon
                                        variant="subtle"
                                        data-testid="bmp-tcp-ao-profile-empty"
                                        class="tcp-auth-profile-alert"
                                    />
                                    <nn-button
                                        type="link"
                                        data-testid="bmp-open-tcp-ao-settings"
                                        class="tcp-auth-settings-link"
                                        @click="openTcpAoSettings"
                                    >
                                        前往 TCP-AO 设置
                                    </nn-button>
                                    <div class="nn-helper-text">
                                        每个 Profile 的地址或前缀是允许连接的对端范围；同一 BMP 监听器所选范围不能重叠。
                                        对端发送 Key ID 应与本端配置的 RcvID 一致。
                                    </div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row v-if="bmpConfig.authType === BMP_AUTH_TYPE.TCP_MD5">
                            <nn-col :span="24">
                                <nn-form-item label="TCP MD5 对端" name="tcpMd5ProfileIds">
                                    <template v-if="tcpMd5ProfileOptions.length > 0">
                                        <nn-alert
                                            v-if="!tcpMd5ProfileOptions.some(profile => profile.available)"
                                            type="warning"
                                            message="当前没有可用的 TCP MD5 Profile"
                                            description="请在设置中为 Profile 保存密钥；下方列表会标明不可用项。"
                                            show-icon
                                            variant="subtle"
                                            data-testid="bmp-tcp-md5-profile-unavailable"
                                            class="tcp-auth-profile-alert"
                                        />
                                        <nn-tooltip
                                            :title="validationErrors.tcpMd5ProfileIds"
                                            :open="!!validationErrors.tcpMd5ProfileIds"
                                        >
                                            <nn-select
                                                v-model:value="bmpConfig.tcpMd5ProfileIds"
                                                mode="multiple"
                                                aria-label="BMP TCP MD5 对端 Profile"
                                                data-testid="bmp-tcp-md5-profile-select"
                                                :loading="tcpMd5ProfilesLoading"
                                                :status="validationErrors.tcpMd5ProfileIds ? 'error' : ''"
                                                placeholder="请选择允许连接的对端 Profile"
                                                style="width: min(720px, 100%)"
                                                @change="clearAuthenticationError"
                                            >
                                                <nn-select-option
                                                    v-for="profile in tcpMd5ProfileOptions"
                                                    :key="profile.id"
                                                    :value="profile.id"
                                                    :disabled="!profile.available"
                                                >
                                                    {{ profile.name }} · {{ profile.peer }} ·
                                                    {{ profile.available ? '密钥已保存' : profile.unavailableReason }}
                                                </nn-select-option>
                                            </nn-select>
                                        </nn-tooltip>
                                        <div v-if="selectedTcpMd5ProfileSummary" class="tcp-auth-profile-summary">
                                            <nn-tag color="green">
                                                已选择 {{ selectedTcpMd5Profiles.length }} 个对端范围
                                            </nn-tag>
                                            <span>{{ selectedTcpMd5ProfileSummary }}</span>
                                        </div>
                                        <div
                                            v-if="tcpMd5SelectionWarning"
                                            class="tcp-auth-selection-warning"
                                            role="alert"
                                            data-testid="bmp-tcp-md5-selection-warning"
                                        >
                                            {{ tcpMd5SelectionWarning }}
                                        </div>
                                    </template>
                                    <nn-alert
                                        v-else-if="!tcpMd5ProfilesLoading"
                                        type="warning"
                                        message="尚无 TCP MD5 Profile"
                                        description="请先在设置中添加 Profile 并保存密钥，然后返回此处选择。"
                                        show-icon
                                        variant="subtle"
                                        data-testid="bmp-tcp-md5-profile-empty"
                                        class="tcp-auth-profile-alert"
                                    />
                                    <nn-button
                                        type="link"
                                        data-testid="bmp-open-tcp-md5-settings"
                                        class="tcp-auth-settings-link"
                                        @click="openTcpMd5Settings"
                                    >
                                        前往 TCP MD5 设置
                                    </nn-button>
                                    <div class="nn-helper-text">
                                        每个 Profile 的地址或前缀是允许连接的对端范围；同一 BMP 监听器所选范围不能重叠。
                                    </div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row :gutter="12">
                            <nn-col :span="12">
                                <nn-form-item label="v4 TLV格式" name="bmpV4TlvDraft">
                                    <nn-radio-group v-model:value="bmpConfig.bmpV4TlvDraft" button-style="solid">
                                        <nn-radio-button :value="BMP_V4_TLV_DRAFT.DRAFT_20">draft-20</nn-radio-button>
                                        <nn-radio-button :value="BMP_V4_TLV_DRAFT.DRAFT_19">draft-19</nn-radio-button>
                                    </nn-radio-group>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="12">
                                <nn-form-item label="Path TLV类型" name="pathMarkingTlvType">
                                    <nn-tooltip
                                        :title="validationErrors.pathMarkingTlvType"
                                        :open="!!validationErrors.pathMarkingTlvType"
                                    >
                                        <nn-input-number
                                            v-model:value="bmpConfig.pathMarkingTlvType"
                                            :min="MIN_PATH_MARKING_TLV_TYPE"
                                            :max="MAX_PATH_MARKING_TLV_TYPE"
                                            :precision="0"
                                            style="width: 100%"
                                            :status="validationErrors.pathMarkingTlvType ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row :gutter="12">
                            <nn-col :span="12">
                                <nn-form-item label="BGP进程识别" name="sourceInstanceTemplate">
                                    <nn-select
                                        v-model:value="bmpConfig.sourceInstanceTemplate"
                                        aria-label="BGP进程识别模板"
                                        data-testid="bmp-source-instance-template-select"
                                        style="width: 100%"
                                    >
                                        <nn-select-option value="h3c">H3C</nn-select-option>
                                        <nn-select-option value="fullValue">完整 TLV 值</nn-select-option>
                                        <nn-select-option value="custom">自定义模板</nn-select-option>
                                    </nn-select>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="12">
                                <nn-form-item label="实例TLV类型" name="sourceInstanceTlvType">
                                    <nn-tooltip
                                        :title="validationErrors.sourceInstanceTlvType"
                                        :open="!!validationErrors.sourceInstanceTlvType"
                                    >
                                        <nn-input-number
                                            v-model:value="bmpConfig.sourceInstanceTlvType"
                                            data-testid="bmp-source-instance-tlv-type-input"
                                            :min="0"
                                            :max="MAX_INITIATION_TLV_TYPE"
                                            :precision="0"
                                            style="width: 100%"
                                            :status="validationErrors.sourceInstanceTlvType ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                    <div class="nn-helper-text">填写报文中的 Initiation TLV Type，范围 0–65535。</div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row v-if="bmpConfig.sourceInstanceTemplate === 'custom'">
                            <nn-col :span="24">
                                <nn-form-item label="实例提取模板" name="sourceInstanceCustomTemplate">
                                    <nn-tooltip
                                        :title="validationErrors.sourceInstanceCustomTemplate"
                                        :open="!!validationErrors.sourceInstanceCustomTemplate"
                                    >
                                        <nn-input
                                            v-model:value="bmpConfig.sourceInstanceCustomTemplate"
                                            data-testid="bmp-source-instance-custom-template-input"
                                            placeholder="bgp instance name:{instance}"
                                            :maxlength="1024"
                                            :status="validationErrors.sourceInstanceCustomTemplate ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                    <div class="nn-helper-text">
                                        用一个 {instance} 标记实例名位置，前后文本按原文匹配。例如
                                        process={instance};。模板不使用正则表达式。
                                    </div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="识别示例">
                                    <div
                                        class="nn-helper-text source-instance-preview"
                                        data-testid="bmp-source-instance-template-preview"
                                    >
                                        {{ sourceInstanceTemplatePreview }}
                                        <br />
                                        识别出的实例名用于区分同设备不同 BGP 进程；未匹配时按系统名和源 IP
                                        区分。保存后下次启动生效。
                                    </div>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="持久化路由" name="persistenceEnabled">
                                    <nn-checkbox v-model:checked="bmpConfig.persistenceEnabled" disabled>
                                        SQLite RIB
                                    </nn-checkbox>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-form-item :wrapper-col="{ offset: 10, span: 20 }">
                            <nn-space>
                                <nn-button
                                    type="primary"
                                    html-type="submit"
                                    data-testid="bmp-start-button"
                                    :loading="serverLoading"
                                    :disabled="serverRunning || serverStopping"
                                >
                                    启动服务器
                                </nn-button>
                                <nn-button
                                    type="primary"
                                    danger
                                    data-testid="bmp-stop-button"
                                    :loading="serverStopping"
                                    :disabled="!serverRunning || serverStopping"
                                    @click="stopBmp"
                                >
                                    停止服务器
                                </nn-button>
                            </nn-space>
                        </nn-form-item>
                    </nn-form>
                </nn-card>
            </nn-col>
        </nn-row>

        <!-- BMP客户端列表 -->
        <nn-row class="adaptive-list-row">
            <nn-col :span="24">
                <nn-card title="BMP客户端列表" class="adaptive-list-card">
                    <div>
                        <nn-table
                            class="adaptive-table"
                            data-testid="bmp-client-table"
                            :columns="clientColumns"
                            :data-source="clientList"
                            :row-key="getClientKey"
                            :pagination="{
                                pageSize: 20,
                                showSizeChanger: false,
                                position: ['bottomCenter'],
                                showTotal: total => '共 ' + total + ' 条，每页 20 条'
                            }"
                            :scroll="{ x: 'max-content', y: '100%' }"
                            size="small"
                        >
                            <template #bodyCell="{ column, record }">
                                <template v-if="column.key === 'bmpVersion'">
                                    <nn-tag :color="record.bmpVersion === 4 ? 'blue' : 'default'">
                                        {{ getBmpVersionName(record.bmpVersion) }}
                                    </nn-tag>
                                </template>
                                <template v-else-if="column.key === 'bmpV4TlvDraft'">
                                    <nn-tag>{{ getBmpV4TlvDraftName(record.bmpV4TlvDraft) }}</nn-tag>
                                </template>
                                <template v-else-if="column.key === 'tlvCount'">
                                    {{ getClientTlvCount(record) }}
                                </template>
                                <template v-else-if="column.key === 'authentication'">
                                    <nn-tooltip :title="getClientAuthenticationDescription(record)">
                                        <nn-tag :color="isAuthenticatedClient(record) ? 'green' : 'default'">
                                            {{ getClientAuthenticationName(record) }}
                                        </nn-tag>
                                    </nn-tooltip>
                                </template>
                                <template v-else-if="column.key === 'connectionState'">
                                    <nn-tag :color="record.isOnline ? 'green' : 'default'">
                                        {{ record.isOnline ? '在线' : '已断开' }}
                                    </nn-tag>
                                </template>
                                <template v-else-if="column.key === 'action'">
                                    <nn-space size="small">
                                        <nn-button
                                            type="link"
                                            data-testid="bmp-client-monitor-button"
                                            :loading="isMonitorOpening(record)"
                                            :disabled="!canOpenClientMonitor(record)"
                                            @click="openClientMonitor(record)"
                                        >
                                            Client 监控
                                        </nn-button>
                                        <nn-button
                                            type="link"
                                            data-testid="bmp-client-detail-button"
                                            @click="viewClientDetails(record)"
                                        >
                                            详情
                                        </nn-button>
                                        <nn-tooltip :title="getClientDeleteDisabledReason(record)">
                                            <span>
                                                <nn-popconfirm
                                                    title="确认删除该客户端的全部数据？"
                                                    description="将删除数据库和内存中的所有关联数据，此操作不可恢复。"
                                                    ok-text="确认删除"
                                                    cancel-text="取消"
                                                    :disabled="!canDeleteClientData(record)"
                                                    @confirm="deleteClientData(record)"
                                                >
                                                    <nn-button
                                                        type="link"
                                                        danger
                                                        data-testid="bmp-client-delete-data-button"
                                                        :loading="deletingClientKey === getClientKey(record)"
                                                        :disabled="
                                                            !canDeleteClientData(record) ||
                                                            deletingClientKey === getClientKey(record)
                                                        "
                                                    >
                                                        删除数据
                                                    </nn-button>
                                                </nn-popconfirm>
                                            </span>
                                        </nn-tooltip>
                                    </nn-space>
                                </template>
                            </template>
                        </nn-table>
                    </div>
                </nn-card>
            </nn-col>
        </nn-row>

        <nn-drawer
            v-model:open="detailsDrawerVisible"
            :title="detailsDrawerTitle"
            placement="right"
            width="500px"
            @close="closeDetailsDrawer"
        >
            <nn-json-viewer v-if="currentDetails" :value="currentDetails" wrap />
        </nn-drawer>
    </div>
</template>

<script setup>
    import { inject, computed, ref, onMounted, onActivated, onDeactivated, onBeforeUnmount, watch } from 'vue';
    import ipaddr from 'ipaddr.js';
    import { notify } from '../../utils/notify';
    import bmpLimits from '../../../shared/bmpLimits.json';
    import { FormValidator, MAX_PORT } from '../../utils/validationCommon';
    import { createBmpConfigValidationRules } from '../../utils/bmp/validationRules';
    import { formatBmpClientLabel } from '../../utils/bmp/bmpClientLabel';
    import {
        DEFAULT_VALUES,
        BMP_EVENT_PAGE_ID,
        BMP_V4_TLV_DRAFT,
        getBmpVersionName,
        getBmpV4TlvDraftName,
        getDefaultPathMarkingTlvType
    } from '../../const/bmpConst';
    import EventBus from '../../utils/eventBus';

    defineOptions({
        name: 'BmpConfig'
    });

    const emit = defineEmits(['open-settings']);

    const BMP_AUTH_TYPE = Object.freeze({
        NONE: 'none',
        TCP_AO: 'tcp-ao',
        TCP_MD5: 'tcp-md5'
    });
    const rustSession = inject('rustSession', null);
    const configReady = ref(!rustSession);
    const authUnavailable = rustSession && !rustSession.status.value.tcpAuthentication;
    const BMP_RUNTIME_CHANGED_EVENT = 'bmp:runtimeChanged';
    const TCP_AO_SETTINGS_CHANGED_EVENT = 'rpki:tcpAoSettingsChanged';
    const TCP_AO_SETTINGS_LISTENER_ID = 'bmp-config-tcp-ao-settings';
    const TCP_MD5_SETTINGS_CHANGED_EVENT = 'tcp-md5:settingsChanged';
    const TCP_MD5_SETTINGS_LISTENER_ID = 'bmp-config-tcp-md5-settings';
    const MAX_TCP_AO_PROFILE_COUNT = 32;
    const MAX_TCP_MD5_PROFILE_COUNT = 32;
    const {
        DEFAULT_BMP_THREAD_COUNT,
        MAX_BMP_THREAD_COUNT,
        MIN_PATH_MARKING_TLV_TYPE,
        MAX_PATH_MARKING_TLV_TYPE,
        MAX_INITIATION_TLV_TYPE
    } = bmpLimits;
    const MAX_CONNECTION_PART_CHARS = 128;

    const labelCol = { style: { width: '100px' } };
    const wrapperCol = { span: 40 };

    const bmpConfig = ref({
        port: DEFAULT_VALUES.DEFAULT_BMP_PORT,
        threadCount: DEFAULT_BMP_THREAD_COUNT,
        bmpV4TlvDraft: DEFAULT_VALUES.DEFAULT_BMP_V4_TLV_DRAFT,
        pathMarkingTlvType: getDefaultPathMarkingTlvType(DEFAULT_VALUES.DEFAULT_BMP_V4_TLV_DRAFT),
        sourceInstanceTemplate: 'h3c',
        sourceInstanceTlvType: 0,
        sourceInstanceCustomTemplate: 'bgp instance name:{instance}',
        persistenceEnabled: true,
        authType: BMP_AUTH_TYPE.NONE,
        tcpAoProfileIds: [],
        tcpMd5ProfileIds: []
    });

    const normalizeSourceInstanceTemplate = value => (['h3c', 'fullValue', 'custom'].includes(value) ? value : 'h3c');

    const sourceInstanceTemplatePreview = computed(() => {
        const type = bmpConfig.value.sourceInstanceTlvType ?? '…';
        const template = bmpConfig.value.sourceInstanceTemplate;
        if (template === 'fullValue') return `Initiation TLV ${type} 的值 default → BGP 实例 default。`;
        const text =
            template === 'custom' ? bmpConfig.value.sourceInstanceCustomTemplate : 'bgp instance name:{instance}';
        if (typeof text !== 'string' || text.split('{instance}').length !== 2) {
            return '自定义模板必须包含且只包含一个 {instance}。';
        }
        return `Initiation TLV ${type} 的值 ${text.replace('{instance}', 'default')} → BGP 实例 default。`;
    });

    const tcpAoProfiles = ref([]);
    const tcpAoProfilesLoading = ref(false);
    const tcpMd5Profiles = ref([]);
    const tcpMd5ProfilesLoading = ref(false);
    const currentTimeMs = ref(Date.now());

    const normalizeTcpAoTimestamp = value => {
        if (value === '' || value === null || value === undefined || value === 0 || value === '0') return null;
        if (typeof value === 'number' || /^\d+$/.test(String(value).trim())) {
            const numeric = Number(value);
            return numeric > 10_000_000_000 ? numeric : numeric * 1000;
        }
        const timestamp = Date.parse(String(value));
        return Number.isNaN(timestamp) ? Number.NaN : timestamp;
    };

    const sanitizeTcpAoKey = keyItem => ({
        id: String(keyItem?.id || ''),
        algorithm: String(keyItem?.algorithm || ''),
        sndId: Number(keyItem?.sndId),
        rcvId: Number(keyItem?.rcvId),
        hasSavedKey: keyItem?.hasSavedKey === true && keyItem?.savedKeyStatus !== 'unavailable',
        sendStart: normalizeTcpAoTimestamp(keyItem?.sendStart),
        sendEnd: normalizeTcpAoTimestamp(keyItem?.sendEnd)
    });

    const sanitizeTcpAoProfile = profile => ({
        id: String(profile?.id || ''),
        name: String(profile?.name || profile?.id || ''),
        peer: String(profile?.peer || ''),
        keys: (Array.isArray(profile?.keys) ? profile.keys : []).map(sanitizeTcpAoKey)
    });

    const isKeyCurrentlySendable = (keyItem, now = Date.now()) =>
        keyItem.hasSavedKey &&
        !Number.isNaN(keyItem.sendStart) &&
        !Number.isNaN(keyItem.sendEnd) &&
        (keyItem.sendStart === null || keyItem.sendStart <= now) &&
        (keyItem.sendEnd === null || now < keyItem.sendEnd);

    const getTcpAoProfileAvailability = profile => {
        if (profile.keys.length === 0) {
            return { available: false, unavailableReason: '没有密钥', currentSendKey: null };
        }
        if (!profile.keys.every(keyItem => keyItem.hasSavedKey)) {
            return { available: false, unavailableReason: '存在未保存或不可用的密钥', currentSendKey: null };
        }
        if (profile.keys.some(keyItem => Number.isNaN(keyItem.sendStart) || Number.isNaN(keyItem.sendEnd))) {
            return { available: false, unavailableReason: '密钥有效期无效', currentSendKey: null };
        }

        const currentSendKeys = profile.keys.filter(keyItem => isKeyCurrentlySendable(keyItem, currentTimeMs.value));
        if (currentSendKeys.length === 0) {
            return { available: false, unavailableReason: '当前没有可发送密钥', currentSendKey: null };
        }
        if (currentSendKeys.length > 1) {
            return { available: false, unavailableReason: '当前有多把发送密钥', currentSendKey: null };
        }
        return { available: true, unavailableReason: '', currentSendKey: currentSendKeys[0] };
    };

    const tcpAoProfileOptions = computed(() =>
        tcpAoProfiles.value.map(profile => {
            const availability = getTcpAoProfileAvailability(profile);
            return {
                ...profile,
                ...availability,
                keySummary: availability.currentSendKey
                    ? `本端 SndID ${availability.currentSendKey.sndId} / 期望对端 SndID ${availability.currentSendKey.rcvId} / ${profile.keys.length} 把密钥`
                    : ''
            };
        })
    );

    const selectedTcpAoProfiles = computed(() => {
        const selectedIds = Array.isArray(bmpConfig.value.tcpAoProfileIds) ? bmpConfig.value.tcpAoProfileIds : [];
        return selectedIds
            .map(profileId => tcpAoProfileOptions.value.find(profile => profile.id === String(profileId)))
            .filter(Boolean);
    });

    const parsePeer = peer => {
        const text = String(peer || '').trim();
        if (!text) return null;
        try {
            const [address, prefixLength] = text.includes('/')
                ? ipaddr.parseCIDR(text)
                : [ipaddr.parse(text), ipaddr.parse(text).kind() === 'ipv4' ? 32 : 128];
            return { address, prefixLength, family: address.kind() };
        } catch {
            return null;
        }
    };

    const findOverlappingProfiles = profiles => {
        const parsedProfiles = profiles
            .map(profile => ({ profile, peer: parsePeer(profile.peer) }))
            .filter(item => item.peer);
        for (let leftIndex = 0; leftIndex < parsedProfiles.length; leftIndex += 1) {
            for (let rightIndex = leftIndex + 1; rightIndex < parsedProfiles.length; rightIndex += 1) {
                const left = parsedProfiles[leftIndex];
                const right = parsedProfiles[rightIndex];
                if (left.peer.family !== right.peer.family) continue;
                const prefixLength = Math.min(left.peer.prefixLength, right.peer.prefixLength);
                if (left.peer.address.match(right.peer.address, prefixLength)) {
                    return [left.profile, right.profile];
                }
            }
        }
        return null;
    };

    const selectedTcpAoProfileSummary = computed(() => {
        if (selectedTcpAoProfiles.value.length === 0) return '';
        let ipv4Count = 0;
        let ipv6Count = 0;
        selectedTcpAoProfiles.value.forEach(profile => {
            const peer = parsePeer(profile.peer);
            if (peer?.family === 'ipv4') ipv4Count += 1;
            if (peer?.family === 'ipv6') ipv6Count += 1;
        });
        return `IPv4 ${ipv4Count} 个 / IPv6 ${ipv6Count} 个；所有连接均强制验证 TCP-AO`;
    });

    const tcpAoSelectionWarning = computed(() => {
        const selectedIds = Array.isArray(bmpConfig.value.tcpAoProfileIds) ? bmpConfig.value.tcpAoProfileIds : [];
        const missingIds = selectedIds.filter(
            profileId => !tcpAoProfileOptions.value.some(profile => profile.id === String(profileId))
        );
        if (missingIds.length > 0) return '部分所选 Profile 已被删除，请重新选择。';
        const unavailableProfiles = selectedTcpAoProfiles.value.filter(profile => !profile.available);
        if (unavailableProfiles.length > 0) {
            return `所选 Profile 当前不可用：${unavailableProfiles
                .map(profile => `${profile.name}（${profile.unavailableReason}）`)
                .join('、')}`;
        }
        const overlap = findOverlappingProfiles(selectedTcpAoProfiles.value);
        return overlap ? `所选对端范围重叠：${overlap[0].name} 与 ${overlap[1].name}` : '';
    });

    const sanitizeTcpMd5Profile = profile => {
        const savedKeyStatus = ['available', 'unavailable', 'missing'].includes(profile?.savedKeyStatus)
            ? profile.savedKeyStatus
            : profile?.hasSavedKey === true
              ? 'available'
              : 'missing';
        return {
            id: String(profile?.id || ''),
            name: String(profile?.name || profile?.id || ''),
            peer: String(profile?.peer || ''),
            hasSavedKey: profile?.hasSavedKey === true && savedKeyStatus !== 'unavailable',
            savedKeyStatus
        };
    };

    const tcpMd5ProfileOptions = computed(() =>
        tcpMd5Profiles.value.map(profile => ({
            ...profile,
            available: profile.hasSavedKey,
            unavailableReason: profile.savedKeyStatus === 'unavailable' ? '密钥不可用，需重新输入' : '尚未保存密钥'
        }))
    );

    const selectedTcpMd5Profiles = computed(() => {
        const selectedIds = Array.isArray(bmpConfig.value.tcpMd5ProfileIds) ? bmpConfig.value.tcpMd5ProfileIds : [];
        return selectedIds
            .map(profileId => tcpMd5ProfileOptions.value.find(profile => profile.id === String(profileId)))
            .filter(Boolean);
    });

    const selectedTcpMd5ProfileSummary = computed(() => {
        if (selectedTcpMd5Profiles.value.length === 0) return '';
        let ipv4Count = 0;
        let ipv6Count = 0;
        selectedTcpMd5Profiles.value.forEach(profile => {
            const peer = parsePeer(profile.peer);
            if (peer?.family === 'ipv4') ipv4Count += 1;
            if (peer?.family === 'ipv6') ipv6Count += 1;
        });
        return `IPv4 ${ipv4Count} 个 / IPv6 ${ipv6Count} 个；所选对端强制验证 TCP MD5`;
    });

    const tcpMd5SelectionWarning = computed(() => {
        const selectedIds = Array.isArray(bmpConfig.value.tcpMd5ProfileIds) ? bmpConfig.value.tcpMd5ProfileIds : [];
        const missingIds = selectedIds.filter(
            profileId => !tcpMd5ProfileOptions.value.some(profile => profile.id === String(profileId))
        );
        if (missingIds.length > 0) return '部分所选 Profile 已被删除，请重新选择。';
        const unavailableProfiles = selectedTcpMd5Profiles.value.filter(profile => !profile.available);
        if (unavailableProfiles.length > 0) {
            return `所选 Profile 当前不可用：${unavailableProfiles
                .map(profile => `${profile.name}（${profile.unavailableReason}）`)
                .join('、')}`;
        }
        const overlap = findOverlappingProfiles(selectedTcpMd5Profiles.value);
        return overlap ? `所选对端范围重叠：${overlap[0].name} 与 ${overlap[1].name}` : '';
    });

    const serverLoading = ref(false);
    const serverRunning = ref(false);
    const serverStopping = ref(false);
    const runtimeFailureMessage = ref('');

    const getClientTlvCount = record => {
        return (record.rawTlvs || []).length + (record.terminationTlvs || []).length;
    };

    const isTcpAoClient = record =>
        record?.authentication === BMP_AUTH_TYPE.TCP_AO || record?.transport === BMP_AUTH_TYPE.TCP_AO;

    const isTcpMd5Client = record =>
        record?.authentication === BMP_AUTH_TYPE.TCP_MD5 || record?.transport === BMP_AUTH_TYPE.TCP_MD5;

    const isAuthenticatedClient = record => isTcpAoClient(record) || isTcpMd5Client(record);

    const getClientAuthenticationName = record => {
        if (isTcpMd5Client(record)) {
            const profileName = String(record?.tcpMd5ProfileName || '').trim();
            return profileName ? `TCP MD5 · ${profileName}` : 'TCP MD5';
        }
        if (!isTcpAoClient(record)) return '无认证';
        const profileName = String(record?.tcpAoProfileName || '').trim();
        return profileName ? `TCP-AO · ${profileName}` : 'TCP-AO';
    };

    const getClientAuthenticationDescription = record => {
        if (isTcpMd5Client(record)) {
            const peer = String(record?.tcpMd5Peer || '').trim();
            const profileName = String(record?.tcpMd5ProfileName || record?.tcpMd5ProfileId || '').trim();
            return [profileName ? `Profile：${profileName}` : '', peer ? `允许的对端范围：${peer}` : '']
                .filter(Boolean)
                .join('；');
        }
        if (!isTcpAoClient(record)) return '普通 TCP 连接';
        const peer = String(record?.tcpAoPeer || '').trim();
        const profileName = String(record?.tcpAoProfileName || record?.tcpAoProfileId || '').trim();
        return [profileName ? `Profile：${profileName}` : '', peer ? `允许的对端范围：${peer}` : '']
            .filter(Boolean)
            .join('；');
    };

    const getClientTransportKey = record =>
        `${record?.localIp || ''}|${record?.localPort || ''}|${record?.remoteIp || ''}|${record?.remotePort || ''}`;

    const getClientKey = record => {
        const sourceId = record?.persistentSourceId || record?.sourceId;
        return sourceId
            ? `source:${String(sourceId).trim().toLowerCase()}`
            : `connection:${getClientTransportKey(record)}`;
    };

    const normalizeBmpV4TlvDraft = draft => {
        return Number(draft) === BMP_V4_TLV_DRAFT.DRAFT_19 ? BMP_V4_TLV_DRAFT.DRAFT_19 : BMP_V4_TLV_DRAFT.DRAFT_20;
    };

    const normalizePathMarkingTlvType = (value, draft) => {
        const type = Number(value);
        return Number.isInteger(type) && type >= MIN_PATH_MARKING_TLV_TYPE && type <= MAX_PATH_MARKING_TLV_TYPE
            ? type
            : getDefaultPathMarkingTlvType(draft);
    };

    // Initiation messages list
    const clientList = ref([]);
    const deletingClientKey = ref('');
    const openingMonitorKey = ref('');
    const canOpenMonitorWindow = computed(() => typeof window.windowApi?.openMonitor === 'function');
    const clientColumns = [
        {
            title: '客户端IP',
            dataIndex: 'remoteIp',
            key: 'remoteIp',
            width: 150,
            ellipsis: true
        },
        {
            title: '客户端端口',
            dataIndex: 'remotePort',
            key: 'remotePort',
            ellipsis: true
        },
        {
            title: 'BMP版本',
            dataIndex: 'bmpVersion',
            key: 'bmpVersion',
            width: 90
        },
        {
            title: 'v4 TLV',
            dataIndex: 'bmpV4TlvDraft',
            key: 'bmpV4TlvDraft',
            width: 90
        },
        {
            title: '系统名称',
            dataIndex: 'sysName',
            key: 'sysName',
            ellipsis: true
        },
        {
            title: 'BGP实例',
            dataIndex: 'bgpInstanceName',
            key: 'bgpInstanceName',
            width: 140,
            ellipsis: true,
            customRender: ({ text }) => text || '-'
        },
        {
            title: '系统描述',
            dataIndex: 'sysDesc',
            key: 'sysDesc',
            ellipsis: true
        },
        {
            title: '接收时间',
            dataIndex: 'receivedAt',
            key: 'receivedAt',
            ellipsis: true,
            customRender: ({ text }) => {
                if (!text) return '';
                const date = new Date(text);
                return date.toLocaleString();
            }
        },
        {
            title: 'TLV数量',
            key: 'tlvCount',
            width: 90,
            align: 'right'
        },
        {
            title: '认证',
            key: 'authentication',
            width: 180
        },
        {
            title: '状态',
            key: 'connectionState',
            width: 80,
            align: 'center'
        },
        {
            title: '操作',
            key: 'action',
            width: 280,
            align: 'center'
        }
    ];

    const validationErrors = ref({
        port: '',
        threadCount: '',
        pathMarkingTlvType: '',
        sourceInstanceTemplate: '',
        sourceInstanceTlvType: '',
        sourceInstanceCustomTemplate: '',
        tcpAoProfileIds: '',
        tcpMd5ProfileIds: ''
    });

    let validator = new FormValidator(validationErrors);
    validator.addRules(createBmpConfigValidationRules());

    // 暴露清空验证错误的方法给父组件
    defineExpose({
        clearValidationErrors: () => {
            if (validator) {
                validator.clearErrors();
            }
        }
    });

    // Details drawer
    const detailsDrawerVisible = ref(false);
    const detailsDrawerTitle = ref('');
    const currentDetails = ref(null);

    const normalizeAuthType = value =>
        [BMP_AUTH_TYPE.TCP_AO, BMP_AUTH_TYPE.TCP_MD5].includes(value) ? value : BMP_AUTH_TYPE.NONE;

    const normalizeProfileIds = value => {
        const source = Array.isArray(value) ? value : value ? [value] : [];
        return source.map(profileId => String(profileId || '').trim()).filter(Boolean);
    };

    const normalizeTcpAoProfileIds = normalizeProfileIds;
    const normalizeTcpMd5ProfileIds = normalizeProfileIds;

    const applyTcpAoProfiles = source => {
        tcpAoProfiles.value = (Array.isArray(source) ? source : [])
            .slice(0, MAX_TCP_AO_PROFILE_COUNT)
            .map(sanitizeTcpAoProfile)
            .filter(profile => profile.id);
        clearAuthenticationError();
    };

    const loadTcpAoProfiles = async () => {
        tcpAoProfilesLoading.value = true;
        try {
            const settingsApi = [window.tcpAoApi, window.bmpApi, window.rpkiApi].find(
                api => typeof api?.loadTcpAoSettings === 'function'
            );
            if (!settingsApi) {
                applyTcpAoProfiles([]);
                return;
            }
            const result = rustSession
                ? await settingsApi.loadTcpAoSettings({ readOnly: true })
                : await settingsApi.loadTcpAoSettings();
            if (result?.status === 'success') {
                applyTcpAoProfiles(result.data?.profiles);
            } else {
                applyTcpAoProfiles([]);
                console.error('TCP-AO配置加载失败', result?.msg);
            }
        } catch (error) {
            applyTcpAoProfiles([]);
            console.error('TCP-AO配置加载失败', error);
        } finally {
            tcpAoProfilesLoading.value = false;
        }
    };

    const applyTcpMd5Profiles = source => {
        tcpMd5Profiles.value = (Array.isArray(source) ? source : [])
            .slice(0, MAX_TCP_MD5_PROFILE_COUNT)
            .map(sanitizeTcpMd5Profile)
            .filter(profile => profile.id);
        clearAuthenticationError();
    };

    const loadTcpMd5Profiles = async () => {
        tcpMd5ProfilesLoading.value = true;
        try {
            const settingsApi = [window.bmpApi, window.rpkiApi].find(
                api => typeof api?.loadTcpMd5Settings === 'function'
            );
            if (!settingsApi) {
                applyTcpMd5Profiles([]);
                return;
            }
            const result = rustSession
                ? await settingsApi.loadTcpMd5Settings({ readOnly: true })
                : await settingsApi.loadTcpMd5Settings();
            if (result?.status === 'success') {
                applyTcpMd5Profiles(Array.isArray(result.data) ? result.data : result.data?.profiles);
            } else {
                applyTcpMd5Profiles([]);
                console.error('TCP MD5配置加载失败', result?.msg);
            }
        } catch (error) {
            applyTcpMd5Profiles([]);
            console.error('TCP MD5配置加载失败', error);
        } finally {
            tcpMd5ProfilesLoading.value = false;
        }
    };

    const clearAuthenticationError = () => {
        validationErrors.value.tcpAoProfileIds = '';
        validationErrors.value.tcpMd5ProfileIds = '';
    };

    const validateAuthentication = () => {
        clearAuthenticationError();
        if (bmpConfig.value.authType === BMP_AUTH_TYPE.TCP_MD5) {
            const selectedIds = normalizeTcpMd5ProfileIds(bmpConfig.value.tcpMd5ProfileIds);
            if (selectedIds.length === 0) {
                validationErrors.value.tcpMd5ProfileIds = '请至少选择一个 TCP MD5 对端 Profile';
                return true;
            }
            if (selectedIds.length > MAX_TCP_MD5_PROFILE_COUNT || new Set(selectedIds).size !== selectedIds.length) {
                validationErrors.value.tcpMd5ProfileIds = `请选择 1-${MAX_TCP_MD5_PROFILE_COUNT} 个不重复的 Profile`;
                return true;
            }
            if (selectedTcpMd5Profiles.value.length !== selectedIds.length) {
                validationErrors.value.tcpMd5ProfileIds = '部分所选 TCP MD5 Profile 不存在，请重新选择';
                return true;
            }
            const unavailableProfiles = selectedTcpMd5Profiles.value.filter(profile => !profile.available);
            if (unavailableProfiles.length > 0) {
                validationErrors.value.tcpMd5ProfileIds = `所选 Profile 当前不可用：${unavailableProfiles
                    .map(profile => profile.name)
                    .join('、')}`;
                return true;
            }
            const overlap = findOverlappingProfiles(selectedTcpMd5Profiles.value);
            if (overlap) {
                validationErrors.value.tcpMd5ProfileIds = `所选对端范围不能重叠：${overlap[0].name} 与 ${overlap[1].name}`;
                return true;
            }
            return false;
        }

        if (bmpConfig.value.authType !== BMP_AUTH_TYPE.TCP_AO) return false;

        const selectedIds = normalizeTcpAoProfileIds(bmpConfig.value.tcpAoProfileIds);
        if (selectedIds.length === 0) {
            validationErrors.value.tcpAoProfileIds = '请至少选择一个 TCP-AO 对端 Profile';
            return true;
        }
        if (selectedIds.length > MAX_TCP_AO_PROFILE_COUNT || new Set(selectedIds).size !== selectedIds.length) {
            validationErrors.value.tcpAoProfileIds = `请选择 1-${MAX_TCP_AO_PROFILE_COUNT} 个不重复的 Profile`;
            return true;
        }
        if (selectedTcpAoProfiles.value.length !== selectedIds.length) {
            validationErrors.value.tcpAoProfileIds = '部分所选 TCP-AO Profile 不存在，请重新选择';
            return true;
        }
        const unavailableProfiles = selectedTcpAoProfiles.value.filter(profile => !profile.available);
        if (unavailableProfiles.length > 0) {
            validationErrors.value.tcpAoProfileIds = `所选 Profile 当前不可用：${unavailableProfiles
                .map(profile => profile.name)
                .join('、')}`;
            return true;
        }
        const overlap = findOverlappingProfiles(selectedTcpAoProfiles.value);
        if (overlap) {
            validationErrors.value.tcpAoProfileIds = `所选对端范围不能重叠：${overlap[0].name} 与 ${overlap[1].name}`;
            return true;
        }
        return false;
    };

    const buildConfigPayload = () => {
        const authType = normalizeAuthType(bmpConfig.value.authType);
        return {
            port: bmpConfig.value.port,
            threadCount: bmpConfig.value.threadCount,
            bmpV4TlvDraft: normalizeBmpV4TlvDraft(bmpConfig.value.bmpV4TlvDraft),
            pathMarkingTlvType: normalizePathMarkingTlvType(
                bmpConfig.value.pathMarkingTlvType,
                bmpConfig.value.bmpV4TlvDraft
            ),
            sourceInstanceTemplate: normalizeSourceInstanceTemplate(bmpConfig.value.sourceInstanceTemplate),
            sourceInstanceTlvType: Number(bmpConfig.value.sourceInstanceTlvType),
            sourceInstanceCustomTemplate: bmpConfig.value.sourceInstanceCustomTemplate,
            persistenceEnabled: true,
            authType,
            tcpAoProfileIds:
                authType === BMP_AUTH_TYPE.TCP_AO ? normalizeTcpAoProfileIds(bmpConfig.value.tcpAoProfileIds) : [],
            tcpMd5ProfileIds:
                authType === BMP_AUTH_TYPE.TCP_MD5 ? normalizeTcpMd5ProfileIds(bmpConfig.value.tcpMd5ProfileIds) : []
        };
    };

    const openTcpAoSettings = () => {
        emit('open-settings', 'tcp-ao');
    };

    const openTcpMd5Settings = () => {
        emit('open-settings', 'tcp-md5');
    };

    const startBmp = async () => {
        const hasConfigErrors = validator.validate(bmpConfig.value);
        const hasAuthenticationErrors = validateAuthentication();
        if (hasConfigErrors || hasAuthenticationErrors) {
            notify.error('请检查配置信息是否正确');
            return;
        }

        try {
            runtimeFailureMessage.value = '';
            // 启动和普通配置持久化只引用已保存的 Profile；密钥明文永不进入该 payload。
            const payload = buildConfigPayload();
            const saveResult = await window.bmpApi.saveBmpConfig(payload);
            if (saveResult.status !== 'success') {
                notify.error(saveResult.msg || '配置文件保存失败');
                return;
            }

            serverLoading.value = true;

            const result = await window.bmpApi.startBmp(payload);
            if (result.status === 'success') {
                serverRunning.value = true;
                await loadClientList();
                notify.success(`${result.msg}`);
            } else {
                notify.error(result.msg || 'BMP服务器启动失败');
            }
        } catch (error) {
            notify.error(`BMP服务器启动出错: ${error.message}`);
        } finally {
            serverLoading.value = false;
        }
    };

    const stopBmp = async () => {
        if (serverStopping.value) {
            return;
        }

        serverStopping.value = true;
        try {
            const result = await window.bmpApi.stopBmp();
            if (result.status === 'success') {
                serverRunning.value = false;
                clearClientRuntimeState();
                runtimeFailureMessage.value = '';
                notify.success(`${result.msg}`);
            } else {
                notify.error(result.msg || 'BMP服务器停止失败');
            }
        } catch (error) {
            notify.error(`BMP服务器停止出错: ${error.message}`);
        } finally {
            serverStopping.value = false;
        }
    };

    const viewClientDetails = record => {
        currentDetails.value = record;
        detailsDrawerTitle.value = `BMP客户端信息: ${formatBmpClientLabel(record)}`;
        detailsDrawerVisible.value = true;
    };

    const closeDetailsDrawer = () => {
        detailsDrawerVisible.value = false;
        currentDetails.value = null;
    };

    // The current snapshot can arrive after newer connection events. Keep only the
    // latest change per source, and discard the whole request on stop or refresh.
    let pendingClientChanges = null;

    const clearClientRuntimeState = () => {
        pendingClientChanges = null;
        clientList.value = [];
        closeDetailsDrawer();
    };

    const handleRuntimeChanged = state => {
        const wasRunning = serverRunning.value;
        serverRunning.value = Boolean(state?.running);
        if (!serverRunning.value) {
            serverLoading.value = false;
            serverStopping.value = false;
            clearClientRuntimeState();
            const failureReason = state?.unexpected ? String(state.reason || '').trim() : '';
            if (failureReason) {
                runtimeFailureMessage.value = failureReason;
                notify.error(failureReason);
            }
            return;
        }

        runtimeFailureMessage.value = '';
        if (wasRunning && configActive) void loadClientList();
        if (!wasRunning) {
            clearClientRuntimeState();
            if (configActive) void loadClientList();
        }
    };

    const hasControlCharacter = value =>
        Array.from(value).some(character => {
            const code = character.charCodeAt(0);
            return code <= 0x1f || code === 0x7f;
        });

    const isValidMonitorClientKey = clientKey => {
        if (typeof clientKey !== 'string' || clientKey.length === 0 || clientKey.length > 512) {
            return false;
        }
        if (hasControlCharacter(clientKey)) {
            return false;
        }
        if (clientKey.startsWith('source:')) {
            return /^[0-9a-f]{64}$/i.test(clientKey.slice('source:'.length));
        }
        if (!clientKey.startsWith('connection:')) {
            return false;
        }
        const [localIp, localPort, remoteIp, remotePort, ...extra] = clientKey.slice('connection:'.length).split('|');
        return (
            extra.length === 0 &&
            [localIp, localPort, remoteIp, remotePort].every(
                part => part.length > 0 && part.length <= MAX_CONNECTION_PART_CHARS
            ) &&
            [localPort, remotePort].every(port => {
                const value = Number(port);
                return Number.isInteger(value) && value >= 1 && value <= MAX_PORT;
            })
        );
    };

    const BMP_CLIENT_MONITOR_ID = 'bmp-client';

    const getMonitorRequestKey = record => `${BMP_CLIENT_MONITOR_ID}:${getClientKey(record)}`;

    const canOpenClientMonitor = record => canOpenMonitorWindow.value && isValidMonitorClientKey(getClientKey(record));

    const isMonitorOpening = record => openingMonitorKey.value === getMonitorRequestKey(record);

    const openClientMonitor = async record => {
        const clientKey = getClientKey(record);
        if (!canOpenClientMonitor(record) || openingMonitorKey.value) {
            return;
        }

        const requestKey = getMonitorRequestKey(record);
        openingMonitorKey.value = requestKey;
        try {
            const result = await window.windowApi.openMonitor(BMP_CLIENT_MONITOR_ID, { clientKey });
            if (result?.status !== 'success') {
                notify.error(result?.msg || '打开独立监控窗口失败');
            }
        } catch (error) {
            notify.error('打开独立监控窗口失败: ' + error.message);
        } finally {
            if (openingMonitorKey.value === requestKey) {
                openingMonitorKey.value = '';
            }
        }
    };

    const getStableClientSourceId = record => record?.persistentSourceId || record?.sourceId || '';

    const hasDeleteClientDataApi = () => typeof window.bmpApi?.deleteClientData === 'function';

    const hasValidClientSourceId = record => /^[0-9a-f]{64}$/i.test(getStableClientSourceId(record));

    const canDeleteClientData = record =>
        hasDeleteClientDataApi() && !record?.isOnline && hasValidClientSourceId(record);

    const getClientDeleteDisabledReason = record => {
        if (!hasDeleteClientDataApi()) {
            return '删除接口尚未加载，请完全重启 NetNexus 后重试';
        }
        if (record?.isOnline) {
            return '在线客户端不可删除，请先断开连接';
        }
        if (!hasValidClientSourceId(record)) {
            return '客户端 sourceId 无效，无法安全删除';
        }
        return '';
    };

    const deleteClientData = async record => {
        const clientKey = getClientKey(record);
        if (!canDeleteClientData(record) || deletingClientKey.value === clientKey) {
            return;
        }

        const deleteRequest = {
            sourceId: getStableClientSourceId(record),
            remoteIp: typeof record?.remoteIp === 'string' ? record.remoteIp : ''
        };

        deletingClientKey.value = clientKey;
        try {
            const result = await window.bmpApi.deleteClientData(deleteRequest);
            if (result.status === 'success') {
                await loadClientList();
                if (currentDetails.value && getClientKey(currentDetails.value) === clientKey) {
                    closeDetailsDrawer();
                }
                notify.success(result.msg || '客户端数据删除成功');
            } else {
                notify.error(result.msg || '客户端数据删除失败');
            }
        } catch (error) {
            notify.error(`客户端数据删除失败: ${error.message}`);
        } finally {
            if (deletingClientKey.value === clientKey) {
                deletingClientKey.value = '';
            }
        }
    };

    const onInitiationHandler = result => {
        const data = result.data;
        if (result.status === 'success') {
            const key = getClientKey(data);
            pendingClientChanges?.set(key, data);
            const existingIndex = clientList.value.findIndex(client => getClientKey(client) === key);
            if (existingIndex !== -1) {
                clientList.value[existingIndex] = data;
            } else {
                clientList.value.push(data);
            }
        } else {
            console.error('initiation handler error', data.msg);
        }
    };

    const onTerminationHandler = result => {
        if (result && result.data) {
            const data = result.data;
            if (result.status === 'success') {
                const key = getClientKey(data);
                const existingIndex = clientList.value.findIndex(client => getClientKey(client) === key);
                const closed = {
                    ...clientList.value[existingIndex],
                    ...data,
                    connectionState: 'closed',
                    isOnline: false
                };
                pendingClientChanges?.set(key, closed);
                if (existingIndex !== -1) clientList.value[existingIndex] = closed;
            } else {
                console.error('termination handler error', data.msg);
            }
        } else {
            clearClientRuntimeState();
        }
    };

    const loadClientList = async () => {
        if (rustSession && !serverRunning.value) return;
        const changes = new Map();
        pendingClientChanges = changes;
        try {
            const clientListResult = await window.bmpApi.getClientList();
            if (pendingClientChanges !== changes) return;
            if (clientListResult.status === 'success') {
                const rows = Array.isArray(clientListResult.data) ? clientListResult.data : [];
                const snapshot = new Map(rows.map(client => [getClientKey(client), client]));
                for (const [key, client] of changes) {
                    snapshot.set(key, client.isOnline === false ? { ...snapshot.get(key), ...client } : client);
                }
                clientList.value = Array.from(snapshot.values());
            }
        } catch (error) {
            if (pendingClientChanges !== changes) return;
            console.error(error);
            notify.error('加载数据失败');
        } finally {
            if (pendingClientChanges === changes) pendingClientChanges = null;
        }
    };

    watch(
        () => bmpConfig.value.bmpV4TlvDraft,
        (newDraft, oldDraft) => {
            const nextDraft = normalizeBmpV4TlvDraft(newDraft);
            const previousDraft = normalizeBmpV4TlvDraft(oldDraft);
            const currentType = Number(bmpConfig.value.pathMarkingTlvType);
            const previousDefault = getDefaultPathMarkingTlvType(previousDraft);

            if (!Number.isInteger(currentType) || currentType === previousDefault) {
                bmpConfig.value.pathMarkingTlvType = getDefaultPathMarkingTlvType(nextDraft);
            }
        }
    );

    let configActive = false;
    let tcpAoClockTimer = null;

    onActivated(async () => {
        configActive = true;
        currentTimeMs.value = Date.now();
        if (tcpAoClockTimer !== null) clearInterval(tcpAoClockTimer);
        tcpAoClockTimer = setInterval(() => {
            currentTimeMs.value = Date.now();
        }, 1000);
        EventBus.on('bmp:initiation', BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG, onInitiationHandler);
        EventBus.on('bmp:termination', BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG, onTerminationHandler);
        await Promise.all([loadClientList(), loadTcpAoProfiles(), loadTcpMd5Profiles()]);
    });

    onDeactivated(() => {
        configActive = false;
        if (tcpAoClockTimer !== null) {
            clearInterval(tcpAoClockTimer);
            tcpAoClockTimer = null;
        }
        EventBus.off('bmp:initiation', BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG);
        EventBus.off('bmp:termination', BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG);
    });

    onMounted(async () => {
        EventBus.on(BMP_RUNTIME_CHANGED_EVENT, BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG, handleRuntimeChanged);
        EventBus.on(TCP_AO_SETTINGS_CHANGED_EVENT, TCP_AO_SETTINGS_LISTENER_ID, applyTcpAoProfiles);
        EventBus.on(TCP_MD5_SETTINGS_CHANGED_EVENT, TCP_MD5_SETTINGS_LISTENER_ID, applyTcpMd5Profiles);
        // 加载BMP配置
        const savedConfig = await window.bmpApi.loadBmpConfig();
        if (window.bmpApi.getRuntime) {
            const state = await window.bmpApi.getRuntime();
            if (state.status === 'success') handleRuntimeChanged(state.data);
        }
        if (savedConfig.status === 'success') {
            if (savedConfig.data) {
                bmpConfig.value.port = savedConfig.data.port || DEFAULT_VALUES.DEFAULT_BMP_PORT;
                bmpConfig.value.threadCount = savedConfig.data.threadCount ?? DEFAULT_BMP_THREAD_COUNT;
                const savedDraft = normalizeBmpV4TlvDraft(savedConfig.data.bmpV4TlvDraft);
                bmpConfig.value.bmpV4TlvDraft = savedDraft;
                bmpConfig.value.pathMarkingTlvType = normalizePathMarkingTlvType(
                    savedConfig.data.pathMarkingTlvType,
                    savedDraft
                );
                bmpConfig.value.sourceInstanceTemplate = normalizeSourceInstanceTemplate(
                    savedConfig.data.sourceInstanceTemplate
                );
                bmpConfig.value.sourceInstanceTlvType = savedConfig.data.sourceInstanceTlvType ?? 0;
                bmpConfig.value.sourceInstanceCustomTemplate =
                    savedConfig.data.sourceInstanceCustomTemplate ?? 'bgp instance name:{instance}';
                bmpConfig.value.persistenceEnabled = true;
                bmpConfig.value.authType = normalizeAuthType(savedConfig.data.authType);
                bmpConfig.value.tcpAoProfileIds = normalizeTcpAoProfileIds(
                    savedConfig.data.tcpAoProfileIds || savedConfig.data.tcpAoProfileId
                );
                bmpConfig.value.tcpMd5ProfileIds = normalizeTcpMd5ProfileIds(
                    savedConfig.data.tcpMd5ProfileIds || savedConfig.data.tcpMd5ProfileId
                );
            }
        } else {
            console.error('配置文件加载失败', savedConfig.msg);
        }
        configReady.value = true;
        await Promise.all([loadTcpAoProfiles(), loadTcpMd5Profiles()]);
    });

    onBeforeUnmount(() => {
        if (tcpAoClockTimer !== null) clearInterval(tcpAoClockTimer);
        EventBus.off(BMP_RUNTIME_CHANGED_EVENT, BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG);
        EventBus.off(TCP_AO_SETTINGS_CHANGED_EVENT, TCP_AO_SETTINGS_LISTENER_ID);
        EventBus.off(TCP_MD5_SETTINGS_CHANGED_EVENT, TCP_MD5_SETTINGS_LISTENER_ID);
        EventBus.off('bmp:initiation', BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG);
        EventBus.off('bmp:termination', BMP_EVENT_PAGE_ID.PAGE_ID_BMP_CONFIG);
    });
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

    .bmp-runtime-alert {
        margin-bottom: 12px;
    }

    .source-instance-preview {
        white-space: normal;
        overflow-wrap: anywhere;
    }

    .tcp-auth-profile-summary {
        display: flex;
        flex-wrap: wrap;
        gap: 8px;
        align-items: center;
        margin-top: 8px;
        color: var(--nn-color-text-secondary);
        font-size: 12px;
    }

    .tcp-auth-profile-alert {
        max-width: 720px;
        margin-bottom: 8px;
    }

    .tcp-auth-settings-link {
        margin-top: 4px;
        padding-inline: 0;
    }

    .tcp-auth-selection-warning {
        margin-top: 8px;
        color: var(--nn-color-error);
        font-size: 12px;
        line-height: 18px;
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
        min-width: 0;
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
        min-width: 0;
    }

    .adaptive-table :deep(.nn-spin-container) {
        display: flex;
        flex-direction: column;
    }

    .adaptive-table :deep(.nn-table) {
        flex: 1 1 0;
        min-height: 0;
        min-width: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }

    .adaptive-table :deep(.nn-table-container),
    .adaptive-table :deep(.nn-table-content) {
        flex: 1 1 0;
        min-height: 0;
        min-width: 0;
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
