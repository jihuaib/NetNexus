<template>
    <div class="nn-container lldp-page">
        <nn-card title="本地 LLDP 配置">
            <template #extra>
                <nn-space>
                    <nn-tag :color="state.running ? 'green' : 'default'">
                        {{ state.running ? (advertising ? '模拟中' : '监听中') : '已停止' }}
                    </nn-tag>
                    <nn-button v-if="state.running" danger :loading="busy" @click="run('stop')">停止</nn-button>
                    <nn-button
                        v-else
                        type="primary"
                        :loading="busy"
                        :disabled="!selectedInterface || busy"
                        @click="start"
                    >
                        {{ advertising ? '启动模拟' : '开始发现' }}
                    </nn-button>
                </nn-space>
            </template>

            <nn-form :model="form" layout="vertical">
                <div class="link-fields">
                    <nn-form-item label="本地网卡">
                        <div class="interface-selector">
                            <nn-select
                                :value="form.interfaceId"
                                :options="interfaceOptions"
                                :disabled="locked"
                                aria-label="本地网卡"
                                placeholder="选择以太网接口"
                                @update:value="selectInterface"
                            />
                            <nn-button :disabled="locked" aria-label="刷新网卡" title="刷新网卡" @click="reload">
                                <template #icon><ReloadOutlined /></template>
                            </nn-button>
                        </div>
                    </nn-form-item>
                    <nn-form-item label="工作模式">
                        <nn-radio-group v-model:value="form.mode" :disabled="locked" button-style="solid">
                            <nn-radio-button value="listen">仅发现</nn-radio-button>
                            <nn-radio-button value="both">模拟设备并发现</nn-radio-button>
                        </nn-radio-group>
                    </nn-form-item>
                </div>

                <div v-if="advertising" class="advertisement-fields">
                    <nn-form-item label="系统名称" required>
                        <nn-input v-model:value="form.systemName" aria-label="系统名称" :disabled="locked" />
                    </nn-form-item>
                    <nn-form-item label="设备类型">
                        <nn-select
                            v-model:value="form.deviceType"
                            aria-label="设备类型"
                            :options="deviceTypes"
                            :disabled="locked"
                        />
                    </nn-form-item>
                    <nn-form-item label="管理地址">
                        <nn-input
                            v-model:value="form.managementAddress"
                            aria-label="管理地址"
                            placeholder="可选，IPv4 或 IPv6 地址"
                            :disabled="locked"
                        />
                    </nn-form-item>
                    <nn-form-item label="机箱 ID（MAC）">
                        <nn-input
                            v-model:value="form.chassisId"
                            aria-label="机箱 ID"
                            placeholder="默认使用网卡 MAC"
                            :disabled="locked"
                        />
                    </nn-form-item>
                    <nn-form-item label="端口 ID" required>
                        <nn-input v-model:value="form.portId" aria-label="端口 ID" :disabled="locked" />
                    </nn-form-item>
                    <nn-form-item label="端口描述">
                        <nn-input
                            v-model:value="form.portDescription"
                            aria-label="端口描述"
                            placeholder="可选"
                            :disabled="locked"
                        />
                    </nn-form-item>
                    <nn-form-item label="系统描述">
                        <nn-input
                            v-model:value="form.systemDescription"
                            aria-label="系统描述"
                            placeholder="可选"
                            :disabled="locked"
                        />
                    </nn-form-item>
                    <nn-form-item label="发送间隔（秒）">
                        <nn-input-number
                            v-model:value="form.interval"
                            aria-label="发送间隔"
                            :min="5"
                            :max="3600"
                            :disabled="locked"
                        />
                    </nn-form-item>
                    <nn-form-item label="生存时间 TTL（秒）">
                        <nn-input-number
                            v-model:value="form.ttl"
                            aria-label="生存时间"
                            :min="10"
                            :max="65535"
                            :disabled="locked"
                        />
                    </nn-form-item>
                </div>
            </nn-form>

            <div class="nn-helper-text">
                {{
                    advertising
                        ? '启动后会使用所选网卡的源 MAC，定期向直连设备发送上述信息，同时监听邻居通告。TTL 至少为发送间隔的两倍。'
                        : '仅接收所选网卡上的 LLDP 通告，不发送报文。请确认直连设备的端口已开启 LLDP 发送。'
                }}
            </div>
            <nn-alert v-if="failure" type="error" show-icon :message="failure" />
            <nn-alert
                v-else-if="!busy && !state.running && !interfaces.length"
                type="warning"
                show-icon
                message="未找到可用网卡。请连接以太网接口后刷新。"
            />
        </nn-card>
        <LldpNeighbors :state="state" :busy="busy" @clear="run('clearNeighbors')" />
    </div>
</template>

<script setup>
    import { computed, onActivated, onDeactivated, onUnmounted, reactive, ref } from 'vue';
    import { ReloadOutlined } from 'netnexus-ui/icons';
    import LldpNeighbors from './LldpNeighbors.vue';

    defineOptions({ name: 'LldpConfig' });

    const deviceTypes = [
        { label: '终端', value: 'station' },
        { label: '交换机', value: 'bridge' },
        { label: '路由器', value: 'router' },
        { label: 'IP 电话', value: 'phone' },
        { label: '无线接入点', value: 'wlan' }
    ];
    const form = reactive({
        interfaceId: undefined,
        mode: 'listen',
        chassisId: '',
        portId: '',
        systemName: 'NetNexus',
        deviceType: 'station',
        managementAddress: '',
        systemDescription: '',
        portDescription: '',
        interval: 30,
        ttl: 120
    });
    const interfaces = ref([]);
    const state = ref({ running: false, neighbors: [], txCount: 0, rxCount: 0 });
    const error = ref('');
    const pollError = ref('');
    const failure = computed(() => error.value || pollError.value || state.value.error);
    const busy = ref(false);
    const locked = computed(() => state.value.running || busy.value);
    const advertising = computed(() => form.mode === 'both');
    const selectedInterface = computed(() => interfaces.value.find(item => item.id === form.interfaceId));
    const interfaceOptions = computed(() =>
        interfaces.value.map(item => ({
            label: [item.name, item.mac, item.addresses[0]].filter(Boolean).join(' · '),
            value: item.id
        }))
    );

    function selectInterface(id) {
        form.interfaceId = id;
        form.chassisId = selectedInterface.value?.mac || '';
        form.portId = selectedInterface.value?.name || '';
    }

    async function invoke(method, ...args) {
        if (!window.lldpApi) throw new Error('请在 NetNexus 桌面应用中使用 LLDP。');
        const result = await window.lldpApi[method](...args);
        if (result.status !== 'success') throw new Error(result.msg || 'LLDP 操作失败');
        return result.data;
    }

    let active = false;
    let initialized = false;
    let timer;
    // A pending state request must not overwrite a newer clear or stop result.
    let revision = 0;

    function schedulePoll() {
        clearTimeout(timer);
        if (!active || !state.value.running) return;
        const current = revision;
        timer = setTimeout(async () => {
            try {
                const next = await invoke('getState');
                if (current !== revision) return;
                pollError.value = '';
                state.value = next;
            } catch (err) {
                if (current === revision) pollError.value = err.message;
            } finally {
                if (current === revision) schedulePoll();
            }
        }, 1000);
    }

    async function refreshInterfaces() {
        const { config, running } = state.value;
        if (initialized && running) return;
        if (!initialized && config) {
            for (const key of Object.keys(form)) {
                if (key in config) form[key] = config[key];
            }
        }
        interfaces.value = [];
        interfaces.value = await invoke('listInterfaces');
        if (!initialized && config?.mode === 'listen' && selectedInterface.value) {
            selectInterface(config.interfaceId);
        } else if (!running && !selectedInterface.value) {
            selectInterface(!form.interfaceId && interfaces.value.length === 1 ? interfaces.value[0].id : undefined);
        }
        initialized = true;
    }

    async function run(method, ...args) {
        if (busy.value) return;
        busy.value = true;
        error.value = '';
        pollError.value = '';
        revision++;
        clearTimeout(timer);
        try {
            state.value = await invoke(method, ...args);
            if (method === 'getState') await refreshInterfaces();
        } catch (err) {
            error.value = err.message;
        } finally {
            busy.value = false;
            schedulePoll();
        }
    }

    function start() {
        const { interfaceId, mode } = form;
        run('start', advertising.value ? { ...form } : { interfaceId, mode });
    }

    function reload() {
        run('getState');
    }

    function deactivate() {
        active = false;
        revision++;
        clearTimeout(timer);
    }

    onActivated(() => {
        active = true;
        reload();
    });
    onDeactivated(deactivate);
    onUnmounted(deactivate);
</script>

<style scoped>
    .lldp-page {
        display: flex;
        flex-direction: column;
        gap: 10px;
        height: 100%;
        overflow: auto;
    }

    .lldp-page > :deep(.nn-card) {
        flex-shrink: 0;
    }

    .link-fields,
    .advertisement-fields {
        display: grid;
        grid-template-columns: minmax(0, 2fr) minmax(230px, calc((100% - 40px) / 3));
        column-gap: 20px;
    }

    .advertisement-fields {
        grid-template-columns: repeat(3, minmax(0, 1fr));
    }

    .interface-selector {
        display: flex;
        gap: 8px;
    }

    .interface-selector :deep(.nn-select) {
        flex: 1;
        min-width: 0;
    }

    .advertisement-fields :deep(.nn-input-number) {
        width: 100%;
    }

    .nn-alert {
        margin-top: 8px;
    }

    @media (max-width: 820px) {
        .advertisement-fields {
            grid-template-columns: repeat(2, minmax(0, 1fr));
        }
    }

    @media (max-width: 620px) {
        .link-fields,
        .advertisement-fields {
            grid-template-columns: minmax(0, 1fr);
        }
    }
</style>
