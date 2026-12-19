<template>
    <div class="nn-container udp-tool-page">
        <!-- Socket 配置 -->
        <nn-card title="UDP 配置" class="udp-config-card" size="small">
            <template #extra>
                <nn-tag :color="stateColor" role="status" aria-live="polite">{{ stateName }}</nn-tag>
            </template>
            <nn-form layout="inline" :model="socketForm" class="udp-config-form">
                <nn-form-item label="目标地址">
                    <nn-input
                        v-model:value="socketForm.host"
                        placeholder="127.0.0.1"
                        :disabled="isOpen"
                        style="width: 160px"
                        @press-enter="open"
                    />
                </nn-form-item>
                <nn-form-item label="目标端口">
                    <nn-input-number
                        v-model:value="socketForm.port"
                        :min="1"
                        :max="65535"
                        :disabled="isOpen"
                        placeholder="9000"
                        style="width: 110px"
                    />
                </nn-form-item>
                <nn-form-item label="本地端口">
                    <nn-input-number
                        v-model:value="socketForm.localPort"
                        :min="0"
                        :max="65535"
                        :disabled="isOpen"
                        placeholder="0=随机"
                        style="width: 120px"
                    />
                </nn-form-item>
                <nn-form-item>
                    <nn-button v-if="!isOpen" type="primary" :loading="opening" @click="open">打开</nn-button>
                    <nn-button v-else danger @click="closeSocket">关闭</nn-button>
                </nn-form-item>
            </nn-form>
        </nn-card>

        <!-- 发送报文 -->
        <nn-card title="发送报文" class="udp-send-card" size="small">
            <div class="udp-encoding-row">
                <span class="udp-encoding-label">编码方式</span>
                <nn-radio-group v-model:value="sendForm.encoding" button-style="solid">
                    <nn-radio-button :value="UDP_TOOL_ENCODING.UTF8">文本</nn-radio-button>
                    <nn-radio-button :value="UDP_TOOL_ENCODING.HEX">十六进制</nn-radio-button>
                    <nn-radio-button :value="UDP_TOOL_ENCODING.BASE64">Base64</nn-radio-button>
                </nn-radio-group>
            </div>
            <nn-textarea
                v-model:value="sendForm.data"
                :rows="3"
                :placeholder="sendPlaceholder"
                class="udp-send-input"
            />
            <div class="udp-send-actions">
                <span v-if="conn" class="udp-traffic-info">
                    发送 {{ conn.bytesSent }} B / 接收 {{ conn.bytesReceived }} B
                </span>
                <nn-button type="primary" :loading="sending" :disabled="!isActive" @click="send">发送</nn-button>
            </div>
        </nn-card>

        <!-- 收包窗口 -->
        <nn-card title="收包窗口" class="udp-recv-card" size="small">
            <div ref="logContainer" class="udp-log-list nn-packet-log">
                <nn-empty
                    v-if="logs.length === 0"
                    description="暂无收包数据"
                    class="udp-log-empty nn-packet-log-empty"
                />
                <div
                    v-for="(log, index) in logs"
                    :key="index"
                    class="udp-log-item nn-packet-log-item"
                    :class="[`udp-log-${log.type}`, `nn-packet-log-${log.type}`]"
                >
                    <span class="udp-log-time nn-packet-log-time">{{ log.time }}</span>
                    <span class="udp-log-tag nn-packet-log-tag">{{ log.tag }}</span>
                    <span class="udp-log-text nn-packet-log-text">{{ log.text }}</span>
                </div>
            </div>
            <div class="udp-recv-toolbar">
                <nn-checkbox v-model:checked="autoScroll">自动滚动</nn-checkbox>
                <nn-checkbox v-model:checked="showText">显示文本</nn-checkbox>
                <nn-button size="small" @click="clearLogs">清空</nn-button>
            </div>
        </nn-card>
    </div>
</template>

<script setup>
    import { ref, reactive, computed, nextTick, onMounted, onUnmounted } from 'vue';
    import { useToolsPlatform } from '../../platform/tools';
    import { notify } from '../../utils/notify';
    import EventBus from '../../utils/eventBus';
    import { UDP_TOOL_STATE, UDP_TOOL_STATE_NAME, UDP_TOOL_EVT_TYPES, UDP_TOOL_ENCODING } from '../../const/toolsConst';

    defineOptions({
        name: 'UdpTool'
    });

    const { session, toolsApi } = useToolsPlatform();
    const PAGE_ID = 'tools-udp-tool';

    const socketForm = reactive({
        host: '127.0.0.1',
        port: 9000,
        localPort: 0
    });

    const sendForm = reactive({
        encoding: UDP_TOOL_ENCODING.UTF8,
        data: ''
    });

    const conn = ref(null); // 当前唯一 socket { id, host, port, state, localPort, bytesSent, bytesReceived }
    const logs = ref([]);
    const opening = ref(false);
    const sending = ref(false);
    const autoScroll = ref(true);
    const showText = ref(true);
    const logContainer = ref(null);

    const isActive = computed(() => conn.value && conn.value.state === UDP_TOOL_STATE.LISTENING);

    const isOpen = computed(() => isActive.value || conn.value?.state === UDP_TOOL_STATE.OPENING);
    const stateName = computed(() => (conn.value ? UDP_TOOL_STATE_NAME[conn.value.state] : '未打开'));

    const stateColor = computed(() => {
        if (!conn.value) {
            return 'red';
        }
        switch (conn.value.state) {
            case UDP_TOOL_STATE.LISTENING:
                return 'green';
            case UDP_TOOL_STATE.OPENING:
                return 'blue';
            case UDP_TOOL_STATE.ERROR:
                return 'red';
            default:
                return 'red';
        }
    });

    const sendPlaceholder = computed(() =>
        sendForm.encoding === UDP_TOOL_ENCODING.HEX
            ? '输入十六进制报文，如：ff 00 ab 或 ff00ab'
            : '输入要发送的报文内容'
    );

    const nowTime = () => {
        const d = new Date();
        return d.toLocaleTimeString('zh-CN', { hour12: false }) + '.' + String(d.getMilliseconds()).padStart(3, '0');
    };

    const scrollToBottom = () => {
        if (!autoScroll.value) {
            return;
        }
        nextTick(() => {
            const el = logContainer.value;
            if (el) {
                el.scrollTop = el.scrollHeight;
            }
        });
    };

    let logSize = 0;
    const addLog = (type, tag, text) => {
        logs.value.push({ type, tag, text, time: nowTime() });
        logSize += text.length;
        while (logs.value.length > 1000 || (logs.value.length > 1 && logSize > 4 * 1024 * 1024)) {
            logSize -= logs.value.shift().text.length;
        }
        scrollToBottom();
    };

    const open = async () => {
        if (isOpen.value || opening.value) {
            return;
        }
        opening.value = true;
        try {
            const result = await toolsApi.udpOpen({
                host: socketForm.host,
                port: socketForm.port,
                localPort: socketForm.localPort
            });
            if (result.status !== 'success') {
                notify.error(result.msg || '打开失败');
                return;
            }
            // Rust publishes a sequenced initial state even when WS delivery precedes this response.
            if (session) return;
            const { id, host, port } = result.data;
            conn.value = {
                id,
                host,
                port,
                state: UDP_TOOL_STATE.OPENING,
                localPort: null,
                bytesSent: 0,
                bytesReceived: 0
            };
            addLog('info', '打开', `目标 ${host}:${port}`);
        } catch (error) {
            notify.error('打开失败: ' + error.message);
        } finally {
            opening.value = false;
        }
    };

    const send = async () => {
        if (!isActive.value) {
            notify.warning('请先打开 socket');
            return;
        }
        sending.value = true;
        try {
            const result = await toolsApi.udpSend({
                id: conn.value.id,
                data: sendForm.data,
                encoding: sendForm.encoding
            });
            if (result.status !== 'success') {
                notify.error(result.msg || '发送失败');
                return;
            }
            if (conn.value?.id !== result.data.id) return;
            conn.value.bytesSent = Math.max(conn.value.bytesSent, result.data.bytesSent);
            addLog('send', '发送', formatSent(result.data.length));
        } catch (error) {
            notify.error('发送失败: ' + error.message);
        } finally {
            sending.value = false;
        }
    };

    const formatSent = length => {
        const target = `${conn.value.host}:${conn.value.port}`;
        if (sendForm.encoding === UDP_TOOL_ENCODING.UTF8) {
            return `${length} 字节 -> ${target}: ${sendForm.data}`;
        }
        return `${length} 字节 (${sendForm.encoding}) -> ${target}: ${sendForm.data}`;
    };

    const closeSocket = async () => {
        if (!conn.value) {
            return;
        }
        try {
            const result = await toolsApi.udpClose({ id: conn.value.id });
            if (result.status !== 'success') notify.error(result.msg || '关闭失败');
        } catch (error) {
            notify.error('关闭失败: ' + error.message);
        }
    };

    const clearLogs = () => {
        logSize = 0;
        logs.value = [];
    };

    const handleStateChange = data => {
        if (!data) {
            conn.value = null;
            return;
        }
        const previous = conn.value?.id === data.id ? conn.value.state : null;
        if (!previous) {
            if (!session) return;
            socketForm.host = data.host;
            socketForm.port = data.port;
            socketForm.localPort = data.requestedLocalPort;
            addLog('info', '打开', `目标 ${data.host}:${data.port}`);
        }
        conn.value = { ...data };
        if (previous === data.state) return;
        if (data.state === UDP_TOOL_STATE.ERROR) {
            addLog('error', '错误', data.message || 'socket 错误');
        } else if (data.state === UDP_TOOL_STATE.CLOSED) {
            if (data.lastError && previous !== UDP_TOOL_STATE.ERROR) addLog('error', '错误', data.lastError);
            addLog('info', '关闭', 'socket 已关闭');
        } else if (data.state === UDP_TOOL_STATE.LISTENING) {
            addLog('info', '就绪', `本地 ${data.localAddress || ''}:${data.localPort || ''}`);
        }
    };

    const handleData = data => {
        if (!conn.value || data.id !== conn.value.id) {
            return;
        }
        conn.value.bytesReceived = Math.max(conn.value.bytesReceived, data.totalReceived);
        const source = `${data.sourceAddress}:${data.sourcePort}`;
        const body = showText.value ? `${data.dataHex}  |  ${data.dataText}` : data.dataHex;
        addLog('recv', '接收', `${data.length} 字节 <- ${source}: ${body}`);
    };

    onMounted(() => {
        if (session) handleStateChange(session.sockets.current.udp);
        EventBus.on(UDP_TOOL_EVT_TYPES.STATE_CHANGE, PAGE_ID, handleStateChange);
        EventBus.on(UDP_TOOL_EVT_TYPES.DATA, PAGE_ID, handleData);
    });

    onUnmounted(() => {
        EventBus.off(UDP_TOOL_EVT_TYPES.STATE_CHANGE, PAGE_ID);
        EventBus.off(UDP_TOOL_EVT_TYPES.DATA, PAGE_ID);
    });

    defineExpose({
        clearValidationErrors: () => {}
    });
</script>

<style scoped>
    .udp-tool-page {
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        gap: 10px;
        overflow: hidden;
    }

    .udp-config-card,
    .udp-send-card {
        flex: 0 0 auto;
    }

    .udp-config-card :deep(.nn-tag) {
        min-width: 64px;
        margin-inline-end: 0;
        text-align: center;
        font-weight: 500;
    }

    /* 主按钮（打开/发送）对齐项目主色调，有效态醒目、禁用态保留默认灰 */
    .udp-tool-page :deep(.nn-button-primary:not(:disabled)) {
        background-color: var(--nn-color-primary);
        border-color: var(--nn-color-primary);
    }

    .udp-tool-page :deep(.nn-button-primary:not(:disabled):hover) {
        background-color: var(--nn-color-primary-hover);
        border-color: var(--nn-color-primary-hover);
    }

    /* 编码切换：选中态使用主色实心填充 */
    .udp-tool-page :deep(.nn-radio-button-checked) {
        background-color: var(--nn-color-primary);
        border-color: var(--nn-color-primary);
    }

    .udp-tool-page :deep(.nn-radio-button-checked:hover) {
        background-color: var(--nn-color-primary-hover);
        border-color: var(--nn-color-primary-hover);
    }

    .udp-config-form :deep(.nn-form-item) {
        margin-bottom: 0;
    }

    .udp-encoding-row {
        display: flex;
        align-items: center;
        gap: 12px;
        margin-bottom: 8px;
    }

    .udp-encoding-label {
        color: var(--nn-color-text);
        font-size: 14px;
    }

    .udp-send-input {
        font-family: 'Courier New', Courier, monospace;
    }

    .udp-send-actions {
        display: flex;
        align-items: center;
        justify-content: flex-end;
        gap: 12px;
        margin-top: 8px;
    }

    .udp-traffic-info {
        color: var(--nn-color-text-muted);
        font-size: 12px;
    }

    .udp-recv-card {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }

    .udp-recv-card :deep(.nn-card-body) {
        flex: 1;
        min-height: 0;
        overflow: hidden;
        display: flex;
        flex-direction: column;
        padding: 8px 12px;
    }

    .udp-recv-toolbar {
        flex: 0 0 auto;
        display: flex;
        align-items: center;
        justify-content: flex-end;
        gap: 12px;
        margin-top: 8px;
    }
</style>
