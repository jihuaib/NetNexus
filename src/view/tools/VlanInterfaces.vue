<template>
    <div class="vlan-pane">
        <div class="vlan-toolbar">
            <nn-button type="primary" :disabled="busy || !parents.length" @click="openCreate">
                <template #icon><PlusOutlined /></template>
                创建子接口
            </nn-button>
            <nn-button :loading="loading" :disabled="writing" @click="refresh">
                <template #icon><ReloadOutlined /></template>
                刷新
            </nn-button>
            <span v-if="platform" class="vlan-hint">
                {{
                    isWindows
                        ? '仅管理已有 Hyper-V 外部虚拟交换机上的 NetNexus VLAN 网卡。'
                        : '此处列出系统中的 VLAN 子接口。新建的子接口在重启后失效。'
                }}
            </span>
        </div>

        <nn-alert v-if="loadError" type="error" show-icon message="无法获取 VLAN 子接口" :description="loadError" />
        <template v-else>
            <nn-alert v-if="!loading && !parents.length" type="warning" show-icon :message="missingParentHint" />
            <nn-table
                class="vlan-table"
                :columns="columns"
                :data-source="interfaces"
                row-key="name"
                size="small"
                :loading="loading"
                :scroll="{ x: 740 }"
                :pagination="{ pageSize: 30, position: ['bottomCenter'], showTotal: total => '共 ' + total + ' 条' }"
            >
                <template #bodyCell="{ column, record }">
                    <template v-if="column.key === 'status'">
                        <nn-tag :color="record.isUp ? 'success' : 'default'">{{ record.isUp ? 'UP' : 'DOWN' }}</nn-tag>
                    </template>
                    <template v-else-if="column.key === 'addresses'">
                        <div v-for="address in record.addresses" :key="address" class="vlan-address">{{ address }}</div>
                        <span v-if="!record.addresses.length" class="vlan-hint">-</span>
                    </template>
                    <template v-else-if="column.key === 'action'">
                        <nn-popconfirm
                            :title="`删除系统子接口 ${record.name}（${record.parent}，VLAN ${record.vlanId}）？使用该接口的连接将中断。`"
                            ok-text="删除"
                            cancel-text="取消"
                            @confirm="removeInterface(record)"
                        >
                            <nn-button
                                type="link"
                                size="small"
                                danger
                                :disabled="busy"
                                :loading="deleting === record.name"
                            >
                                删除
                            </nn-button>
                        </nn-popconfirm>
                    </template>
                </template>
                <template #emptyText>{{ loading ? '正在读取系统接口…' : '暂无 VLAN 子接口' }}</template>
            </nn-table>
        </template>

        <nn-modal
            v-model:open="showCreate"
            title="创建 VLAN 子接口"
            :closable="!creating"
            :keyboard="!creating"
            :mask-closable="false"
        >
            <nn-form :label-col="{ span: 6 }" :wrapper-col="{ span: 18 }">
                <nn-form-item
                    :label="parentLabel"
                    required
                    :validate-status="errors.parent ? 'error' : ''"
                    :help="errors.parent"
                >
                    <nn-select
                        v-model:value="form.parent"
                        :aria-label="parentLabel"
                        :placeholder="'选择' + parentLabel"
                        :options="parents.map(name => ({ label: name, value: name }))"
                        :disabled="creating"
                    />
                </nn-form-item>
                <nn-form-item
                    label="VLAN ID"
                    required
                    :validate-status="errors.vlanId ? 'error' : ''"
                    :help="errors.vlanId"
                >
                    <nn-input-number
                        v-model:value="form.vlanId"
                        aria-label="VLAN ID"
                        placeholder="1–4094"
                        style="width: 100%"
                        :disabled="creating"
                    />
                </nn-form-item>
                <nn-form-item label="IPv4 地址" :validate-status="errors.ipv4 ? 'error' : ''" :help="errors.ipv4">
                    <nn-input
                        v-model:value="form.ipv4"
                        aria-label="IPv4 地址"
                        placeholder="可选，例如 192.0.2.1/24"
                        :disabled="creating"
                    />
                </nn-form-item>
                <nn-form-item label="IPv6 地址" :validate-status="errors.ipv6 ? 'error' : ''" :help="errors.ipv6">
                    <nn-input
                        v-model:value="form.ipv6"
                        aria-label="IPv6 地址"
                        placeholder="可选，例如 2001:db8::1/64"
                        :disabled="creating"
                    />
                </nn-form-item>
            </nn-form>
            <nn-alert
                type="info"
                show-icon
                message="创建和删除需要管理员权限。请确保上联交换机的 Trunk 端口允许该 VLAN 的 802.1Q 标签通过。"
            />
            <template #footer>
                <nn-button :disabled="creating" @click="showCreate = false">取消</nn-button>
                <nn-button type="primary" :loading="creating" @click="createInterface">创建</nn-button>
            </template>
        </nn-modal>
    </div>
</template>

<script setup>
    import { useToolsPlatform } from '../../platform/tools';
    import { computed, onActivated, reactive, ref, watch } from 'vue';
    import { PlusOutlined, ReloadOutlined } from 'netnexus-ui/icons';
    import { notify } from '../../utils/notify';
    import { isValidIpv4, isValidIpv4Mask, isValidIpv6, isValidIpv6Mask } from '../../utils/validationCommon';

    const { nativeApi } = useToolsPlatform();

    const props = defineProps({ active: Boolean });
    const emit = defineEmits(['changed']);

    const platform = ref('');
    const parents = ref([]);
    const interfaces = ref([]);
    const loading = ref(false);
    const loadError = ref('');
    const showCreate = ref(false);
    const creating = ref(false);
    const deleting = ref('');
    const writing = computed(() => creating.value || !!deleting.value);
    const busy = computed(() => loading.value || writing.value);
    const isWindows = computed(() => platform.value === 'win32');
    const parentLabel = computed(() => (isWindows.value ? '外部虚拟交换机' : '父接口'));
    const missingParentHint = computed(() => {
        if (isWindows.value) return '请先在 Hyper-V 管理器中创建外部虚拟交换机，然后刷新。';
        if (platform.value === 'darwin') return '未找到支持 VLAN 的父接口。请连接支持 802.1Q 的以太网适配器后刷新。';
        return '未找到可用的父接口。请检查以太网接口后刷新。';
    });
    const columns = computed(() => [
        { title: '子接口', dataIndex: 'name', key: 'name', ellipsis: true },
        { title: parentLabel.value, dataIndex: 'parent', key: 'parent', ellipsis: true },
        { title: 'VLAN ID', dataIndex: 'vlanId', key: 'vlanId', width: 90, align: 'center' },
        { title: '状态', key: 'status', width: 90, align: 'center' },
        { title: 'IP 地址 / 前缀长度', key: 'addresses' },
        { title: '操作', key: 'action', width: 80, align: 'center', fixed: 'right' }
    ]);

    async function refresh() {
        if (busy.value) return;
        loading.value = true;
        loadError.value = '';
        try {
            if (!nativeApi?.getVlanInterfaces) throw new Error('请在 NetNexus 桌面应用中管理 VLAN 子接口。');
            const response = await nativeApi.getVlanInterfaces();
            if (response.status !== 'success') throw new Error(response.msg);
            platform.value = response.data.platform;
            parents.value = response.data.parents;
            interfaces.value = response.data.interfaces;
        } catch (error) {
            loadError.value = error.message || '请检查网络配置和系统权限后重试。';
            parents.value = [];
            interfaces.value = [];
        } finally {
            loading.value = false;
        }
    }

    function refreshIfActive() {
        if (props.active) refresh();
    }
    watch(() => props.active, refreshIfActive, { immediate: true });
    onActivated(refreshIfActive);

    const form = reactive({ parent: undefined, vlanId: null, ipv4: '', ipv6: '' });
    const submitted = ref(false);
    function openCreate() {
        Object.assign(form, {
            parent: parents.value.length === 1 ? parents.value[0] : undefined,
            vlanId: null,
            ipv4: '',
            ipv6: ''
        });
        submitted.value = false;
        showCreate.value = true;
    }

    function validCidr(value, validIp, validMask) {
        if (!value.trim()) return true;
        const [address, prefix, extra] = value.trim().split('/');
        return (
            extra === undefined &&
            !address.includes('%') &&
            !/(^|\.)0\d+(\.|$)/.test(address) &&
            validIp(address) &&
            /^[1-9]\d{0,2}$/.test(prefix) &&
            validMask(prefix)
        );
    }

    const errors = computed(() => {
        const result = {};
        if (!submitted.value) return result;
        const { parent, vlanId, ipv4, ipv6 } = form;
        if (!parents.value.includes(parent)) result.parent = '请选择' + parentLabel.value;
        if (!Number.isInteger(vlanId) || vlanId < 1 || vlanId > 4094) {
            result.vlanId = '请输入 1–4094 的整数';
        } else if (interfaces.value.some(item => item.parent === parent && item.vlanId === vlanId)) {
            result.vlanId = `${parent} 上已有 VLAN ${vlanId}`;
        }
        if (!validCidr(ipv4, isValidIpv4, isValidIpv4Mask)) result.ipv4 = '请输入 IPv4 地址和前缀长度（1–32）';
        if (!validCidr(ipv6, isValidIpv6, isValidIpv6Mask)) result.ipv6 = '请输入 IPv6 地址和前缀长度（1–128）';
        return result;
    });

    async function createInterface() {
        submitted.value = true;
        if (busy.value || Object.keys(errors.value).length) return;
        creating.value = true;
        try {
            const { parent, vlanId, ipv4, ipv6 } = form;
            const response = await nativeApi.createVlanInterface({
                parent,
                vlanId,
                ipv4: ipv4.trim(),
                ipv6: ipv6.trim()
            });
            if (response.status !== 'success') throw new Error(response.msg);
            notify.success(`已创建子接口 ${response.data.name}`);
            showCreate.value = false;
            emit('changed');
        } catch (error) {
            notify.error(`创建子接口失败：${error.message}`);
            return;
        } finally {
            creating.value = false;
        }
        await refresh();
    }

    async function removeInterface({ name, parent, vlanId }) {
        if (busy.value) return;
        deleting.value = name;
        try {
            const response = await nativeApi.deleteVlanInterface({ name, parent, vlanId });
            if (response.status !== 'success') throw new Error(response.msg);
            notify.success(`已删除子接口 ${name}`);
            emit('changed');
        } catch (error) {
            notify.error(`删除子接口失败：${error.message}`);
        } finally {
            deleting.value = '';
        }
        await refresh();
    }
</script>

<style scoped>
    .vlan-pane {
        display: flex;
        flex-direction: column;
        gap: 10px;
        min-height: 0;
        overflow: auto;
    }

    .vlan-toolbar {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 12px;
    }

    .vlan-hint {
        color: var(--nn-color-text-muted);
        font-size: 13px;
    }

    .vlan-address {
        font-family: 'SFMono-Regular', Consolas, 'Liberation Mono', Menlo, monospace;
    }
</style>
