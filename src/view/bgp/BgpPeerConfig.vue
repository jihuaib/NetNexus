<template>
    <div class="nn-container bgp-peer-page" data-testid="bgp-peer-page">
        <!-- 邻居配置 Card -->
        <nn-card title="邻居配置" class="bgp-peer-config-card">
            <nn-tabs v-model:active-key="activeConfigTabKey">
                <nn-tab-pane :key="IP_TYPE.IPV4" tab="IPv4邻居">
                    <nn-form
                        :model="ipv4PeerConfigData"
                        :label-col="labelCol"
                        :wrapper-col="wrapperCol"
                        @finish="configIpv4Peer"
                    >
                        <nn-row>
                            <nn-col :span="8">
                                <nn-form-item label="Peer IP" name="peerIp">
                                    <nn-tooltip
                                        :title="ipv4PeerConfigvalidationErrors.peerIp"
                                        :open="!!ipv4PeerConfigvalidationErrors.peerIp"
                                    >
                                        <nn-input
                                            v-model:value="ipv4PeerConfigData.peerIp"
                                            data-testid="bgp-ipv4-peer-ip-input"
                                            :status="ipv4PeerConfigvalidationErrors.peerIp ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="Peer AS" name="peerAs">
                                    <nn-tooltip
                                        :title="ipv4PeerConfigvalidationErrors.peerAs"
                                        :open="!!ipv4PeerConfigvalidationErrors.peerAs"
                                    >
                                        <nn-input
                                            v-model:value="ipv4PeerConfigData.peerAs"
                                            data-testid="bgp-ipv4-peer-as-input"
                                            :status="ipv4PeerConfigvalidationErrors.peerAs ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="Hold Time" name="holdTime">
                                    <nn-tooltip
                                        :title="ipv4PeerConfigvalidationErrors.holdTime"
                                        :open="!!ipv4PeerConfigvalidationErrors.holdTime"
                                    >
                                        <nn-input
                                            v-model:value="ipv4PeerConfigData.holdTime"
                                            data-testid="bgp-ipv4-peer-hold-time-input"
                                            :status="ipv4PeerConfigvalidationErrors.holdTime ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="Open Cap" name="openCap">
                                    <nn-space>
                                        <nn-checkbox-group
                                            v-model:value="ipv4PeerConfigData.openCap"
                                            :options="ipv4OpenCapOptions"
                                        />
                                        <nn-button type="link" @click="showCustomOpenCap">
                                            <template #icon><SettingOutlined /></template>
                                            配置自定义能力
                                        </nn-button>
                                    </nn-space>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row>
                            <nn-col :span="12">
                                <nn-form-item label="Addr Family" name="addressFamily">
                                    <nn-select
                                        v-model:value="ipv4PeerConfigData.addressFamily"
                                        data-testid="bgp-ipv4-peer-address-family-select"
                                        mode="multiple"
                                        style="width: 100%"
                                        :options="addressFamilyOptions"
                                    />
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="12">
                                <nn-form-item label="Role" name="role">
                                    <nn-select
                                        v-model:value="ipv4PeerConfigData.role"
                                        style="width: 100%"
                                        :options="roleOptions"
                                        :disabled="!ipv4PeerConfigData.openCap.includes(BGP_OPEN_CAP_CODE.BGP_ROLE)"
                                    />
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="ADD-PATH" name="ipv4AddPathConfig">
                                    <nn-form-item-rest>
                                        <nn-space size="middle">
                                            <nn-checkbox
                                                v-for="addressFamily in ADD_PATH_ADDRESS_FAMILIES"
                                                :key="`ipv4-add-path-${addressFamily}`"
                                                :data-testid="`bgp-ipv4-peer-add-path-${addressFamily}-checkbox`"
                                                v-model:checked="
                                                    ipv4PeerConfigData.addressFamilyConfig[addressFamily].sendAddPath
                                                "
                                                :disabled="!canSelectIpv4PeerAddPathFamily(addressFamily)"
                                            >
                                                {{ getAddressFamilyLabel(addressFamily) }}
                                            </nn-checkbox>
                                        </nn-space>
                                    </nn-form-item-rest>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item :wrapper-col="{ offset: 10, span: 20 }">
                                    <nn-space size="middle">
                                        <nn-button
                                            data-testid="bgp-config-ipv4-peer-button"
                                            type="primary"
                                            html-type="submit"
                                        >
                                            配置IPv4邻居
                                        </nn-button>
                                    </nn-space>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                    </nn-form>
                </nn-tab-pane>
                <nn-tab-pane :key="IP_TYPE.IPV6" tab="IPv6邻居">
                    <nn-form
                        :model="ipv6PeerConfigData"
                        :label-col="labelCol"
                        :wrapper-col="wrapperCol"
                        @finish="configIpv6Peer"
                    >
                        <nn-row>
                            <nn-col :span="8">
                                <nn-form-item label="Peer IPv6" name="peerIpv6">
                                    <nn-tooltip
                                        :title="ipv6PeerConfigvalidationErrors.peerIpv6"
                                        :open="!!ipv6PeerConfigvalidationErrors.peerIpv6"
                                    >
                                        <nn-input
                                            v-model:value="ipv6PeerConfigData.peerIpv6"
                                            data-testid="bgp-ipv6-peer-ip-input"
                                            :status="ipv6PeerConfigvalidationErrors.peerIpv6 ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="Peer AS" name="peerIpv6As">
                                    <nn-tooltip
                                        :title="ipv6PeerConfigvalidationErrors.peerIpv6As"
                                        :open="!!ipv6PeerConfigvalidationErrors.peerIpv6As"
                                    >
                                        <nn-input
                                            v-model:value="ipv6PeerConfigData.peerIpv6As"
                                            data-testid="bgp-ipv6-peer-as-input"
                                            :status="ipv6PeerConfigvalidationErrors.peerIpv6As ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="8">
                                <nn-form-item label="Hold Time" name="holdTimeIpv6">
                                    <nn-tooltip
                                        :title="ipv6PeerConfigvalidationErrors.holdTimeIpv6"
                                        :open="!!ipv6PeerConfigvalidationErrors.holdTimeIpv6"
                                    >
                                        <nn-input
                                            v-model:value="ipv6PeerConfigData.holdTimeIpv6"
                                            data-testid="bgp-ipv6-peer-hold-time-input"
                                            :status="ipv6PeerConfigvalidationErrors.holdTimeIpv6 ? 'error' : ''"
                                        />
                                    </nn-tooltip>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="Open Cap" name="openCapIpv6">
                                    <nn-space>
                                        <nn-checkbox-group
                                            v-model:value="ipv6PeerConfigData.openCapIpv6"
                                            :options="ipv6OpenCapOptions"
                                        />
                                        <nn-button type="link" @click="showCustomOpenCapIpv6">
                                            <template #icon><SettingOutlined /></template>
                                            配置自定义能力
                                        </nn-button>
                                    </nn-space>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row>
                            <nn-col :span="12">
                                <nn-form-item label="Addr Family" name="addressFamilyIpv6">
                                    <nn-select
                                        v-model:value="ipv6PeerConfigData.addressFamilyIpv6"
                                        data-testid="bgp-ipv6-peer-address-family-select"
                                        mode="multiple"
                                        style="width: 100%"
                                        :options="addressFamilyOptionsIpv6"
                                    />
                                </nn-form-item>
                            </nn-col>
                            <nn-col :span="12">
                                <nn-form-item label="Role" name="roleIpv6">
                                    <nn-select
                                        v-model:value="ipv6PeerConfigData.roleIpv6"
                                        style="width: 100%"
                                        :options="roleOptions"
                                        :disabled="!ipv6PeerConfigData.openCapIpv6.includes(BGP_OPEN_CAP_CODE.BGP_ROLE)"
                                    />
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="ADD-PATH" name="ipv6AddPathConfig">
                                    <nn-form-item-rest>
                                        <nn-space size="middle">
                                            <nn-checkbox
                                                v-for="addressFamily in ADD_PATH_ADDRESS_FAMILIES"
                                                :key="`ipv6-add-path-${addressFamily}`"
                                                :data-testid="`bgp-ipv6-peer-add-path-${addressFamily}-checkbox`"
                                                v-model:checked="
                                                    ipv6PeerConfigData.addressFamilyConfig[addressFamily].sendAddPath
                                                "
                                                :disabled="!canSelectIpv6PeerAddPathFamily(addressFamily)"
                                            >
                                                {{ getAddressFamilyLabel(addressFamily) }}
                                            </nn-checkbox>
                                        </nn-space>
                                    </nn-form-item-rest>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item label="SRv6 SID" name="ipv6Srv6Config">
                                    <nn-form-item-rest>
                                        <nn-space size="middle">
                                            <nn-checkbox
                                                v-for="addressFamily in SRV6_PREFIX_SID_ADDRESS_FAMILIES"
                                                :key="`ipv6-srv6-${addressFamily}`"
                                                v-model:checked="
                                                    ipv6PeerConfigData.addressFamilyConfig[addressFamily]
                                                        .sendSrv6PrefixSid
                                                "
                                                :disabled="!canSelectIpv6PeerSrv6Family(addressFamily)"
                                            >
                                                {{ getAddressFamilyLabel(addressFamily) }}
                                            </nn-checkbox>
                                        </nn-space>
                                    </nn-form-item-rest>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>

                        <nn-row>
                            <nn-col :span="24">
                                <nn-form-item :wrapper-col="{ offset: 10, span: 20 }">
                                    <nn-space size="middle">
                                        <nn-button
                                            data-testid="bgp-config-ipv6-peer-button"
                                            type="primary"
                                            html-type="submit"
                                        >
                                            配置IPv6邻居
                                        </nn-button>
                                    </nn-space>
                                </nn-form-item>
                            </nn-col>
                        </nn-row>
                    </nn-form>
                </nn-tab-pane>
            </nn-tabs>
        </nn-card>

        <!-- 邻居信息 Card -->
        <nn-row class="bgp-peer-info-row">
            <nn-col :span="24">
                <nn-card title="邻居信息" class="bgp-peer-info-card">
                    <div class="bgp-peer-info-content">
                        <nn-tabs v-model:active-key="activePeerInfoTabKey" class="bgp-peer-info-tabs">
                            <nn-tab-pane
                                v-for="family in additionalFamilyPeerTabs"
                                :key="family.family"
                                :tab="`${family.label}邻居`"
                            >
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">{{ family.label }}邻居列表</span>
                                    <nn-tag v-if="family.peers.length > 0" color="blue">
                                        {{ family.peers.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    :data-testid="`bgp-${family.label.toLowerCase().replaceAll(' ', '-')}-peer-table`"
                                    :columns="PeerInfoColumns"
                                    :data-source="family.peers"
                                    :row-key="
                                        record => `${record.vrfIndex || 0}-${record.peerIp}-${record.addressFamily}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV4_UNC" tab="IPv4-UNC邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv4-UNC邻居列表</span>
                                    <nn-tag v-if="ipv4UncPeerList.length > 0" color="blue">
                                        {{ ipv4UncPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    data-testid="bgp-ipv4-unc-peer-table"
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv4UncPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST" tab="IPv4 Label邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv4 Label邻居列表</span>
                                    <nn-tag v-if="ipv4LabelPeerList.length > 0" color="blue">
                                        {{ ipv4LabelPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    data-testid="bgp-ipv4-label-peer-table"
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv4LabelPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV6_UNC" tab="IPv6-UNC邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv6-UNC邻居列表</span>
                                    <nn-tag v-if="ipv6UncPeerList.length > 0" color="blue">
                                        {{ ipv6UncPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    data-testid="bgp-ipv6-unc-peer-table"
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv6UncPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV4_MVPN" tab="IPv4-MVPN邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv4-MVPN邻居列表</span>
                                    <nn-tag v-if="ipv4MvpnPeerList.length > 0" color="blue">
                                        {{ ipv4MvpnPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv4MvpnPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV6_MVPN" tab="IPv6-MVPN邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv6-MVPN邻居列表</span>
                                    <nn-tag v-if="ipv6MvpnPeerList.length > 0" color="blue">
                                        {{ ipv6MvpnPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv6MvpnPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV4_QP" tab="IPv4-QP邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv4-QP邻居列表</span>
                                    <nn-tag v-if="ipv4QpPeerList.length > 0" color="blue">
                                        {{ ipv4QpPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    data-testid="bgp-ipv4-qp-peer-table"
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv4QpPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                            <nn-tab-pane :key="BGP_ADDR_FAMILY.IPV6_QP" tab="IPv6-QP邻居">
                                <div class="bgp-peer-info-header">
                                    <UnorderedListOutlined />
                                    <span class="bgp-peer-info-header-text">IPv6-QP邻居列表</span>
                                    <nn-tag v-if="ipv6QpPeerList.length > 0" color="blue">
                                        {{ ipv6QpPeerList.length }}
                                    </nn-tag>
                                </div>
                                <nn-table
                                    :columns="PeerInfoColumns"
                                    :data-source="ipv6QpPeerList"
                                    :row-key="
                                        record =>
                                            `${record.vrfIndex || ''}-${record.peerIp || ''}-${record.addressFamily || ''}`
                                    "
                                    :pagination="{
                                        pageSize: 20,
                                        showSizeChanger: false,
                                        position: ['bottomCenter'],
                                        showTotal: total => '共 ' + total + ' 条，每页 20 条'
                                    }"
                                    :scroll="{ y: '100%' }"
                                    size="small"
                                    class="bgp-peer-table"
                                >
                                    <template #bodyCell="{ column, record }">
                                        <template v-if="column.key === 'action'">
                                            <nn-space size="small">
                                                <nn-button
                                                    size="small"
                                                    :disabled="record.peerState !== 'Established'"
                                                    :title="
                                                        record.peerState === 'Established'
                                                            ? '向当前 BGP 连接发送原始报文'
                                                            : 'BGP 邻居建立后才可发送'
                                                    "
                                                    data-testid="bgp-raw-packet-open"
                                                    @click="openRawPacket(record)"
                                                >
                                                    发送原始报文
                                                </nn-button>
                                                <nn-button
                                                    type="primary"
                                                    danger
                                                    size="small"
                                                    @click="deletePeer(record)"
                                                >
                                                    <template #icon><DeleteOutlined /></template>
                                                    删除
                                                </nn-button>
                                            </nn-space>
                                        </template>
                                    </template>
                                </nn-table>
                            </nn-tab-pane>
                        </nn-tabs>
                    </div>
                </nn-card>
            </nn-col>
        </nn-row>

        <BgpRawPacketModal
            v-model:open="rawPacketVisible"
            :peer="rawPacketTarget"
            :peer-state="rawPacketPeer?.peerState || 'Unavailable'"
        />

        <!-- Custom Open Cap Drawers -->
        <nn-textarea-drawer
            v-model:open="customOpenCapVisible"
            v-model:input-value="ipv4PeerConfigData.openCapCustom"
            title="报文输入"
            input-label="报文内容"
            placeholder="请输入16进制数字, 用空格分隔, 例如: 11 22 33 44 55 66 77"
            :validator="validatePacketData"
            @submit="handleCustomOpenCapSubmit"
        />
        <nn-textarea-drawer
            v-model:open="customOpenCapIpv6Visible"
            v-model:input-value="ipv6PeerConfigData.openCapCustomIpv6"
            title="报文输入"
            input-label="报文内容"
            placeholder="请输入16进制数字, 用空格分隔, 例如: 11 22 33 44 55 66 77"
            :validator="validatePacketData"
            @submit="handleCustomOpenCapIpv6Submit"
        />
    </div>
</template>

<script setup>
    import { computed, onActivated, ref, onDeactivated, watch, onMounted } from 'vue';
    import { notify } from '../../utils/notify';
    import {
        BGP_ADDR_FAMILY,
        BGP_PEER_TYPE,
        BGP_EVENT_PAGE_ID,
        BGP_RUNTIME_CHANGED_EVENT,
        BGP_OPEN_CAP_CODE,
        BGP_ROLE_TYPE,
        DEFAULT_VALUES,
        IP_TYPE
    } from '../../const/bgpConst';
    import { DeleteOutlined, SettingOutlined, UnorderedListOutlined } from 'netnexus-ui/icons';
    import BgpRawPacketModal from '../../components/BgpRawPacketModal.vue';

    import EventBus from '../../utils/eventBus';
    import { FormValidator, validatePacketData } from '../../utils/validationCommon';
    import {
        createBgpPeerIpv4ConfigValidationRules,
        createBgpPeerIpv6ConfigValidationRules
    } from '../../utils/bgp/validationRules';

    defineOptions({
        name: 'BgpPeerConfig'
    });

    const labelCol = { style: { width: '100px' } };
    const wrapperCol = { span: 40 };

    const SRV6_PREFIX_SID_ADDRESS_FAMILIES = [BGP_ADDR_FAMILY.IPV4_UNC, BGP_ADDR_FAMILY.IPV6_UNC];
    const ADD_PATH_ADDRESS_FAMILIES = [
        BGP_ADDR_FAMILY.IPV4_UNC,
        BGP_ADDR_FAMILY.IPV6_UNC,
        BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST
    ];
    const ADDRESS_FAMILY_CONFIG_ADDRESS_FAMILIES = [
        ...new Set([...SRV6_PREFIX_SID_ADDRESS_FAMILIES, ...ADD_PATH_ADDRESS_FAMILIES])
    ];
    const ADDRESS_FAMILY_LABEL_MAP = {
        [BGP_ADDR_FAMILY.IPV4_UNC]: 'IPv4-UNC',
        [BGP_ADDR_FAMILY.IPV6_UNC]: 'IPv6-UNC',
        [BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST]: 'IPv4 Label'
    };

    const getAddressFamilyLabel = addressFamily =>
        ADDRESS_FAMILY_LABEL_MAP[Number(addressFamily)] || `${addressFamily}`;

    const createDefaultAddressFamilyConfig = () =>
        ADDRESS_FAMILY_CONFIG_ADDRESS_FAMILIES.reduce((config, addressFamily) => {
            config[addressFamily] = {
                sendSrv6PrefixSid: false,
                sendAddPath: false
            };
            return config;
        }, {});

    const normalizeAddressFamilyConfig = config => {
        const normalized = createDefaultAddressFamilyConfig();
        ADDRESS_FAMILY_CONFIG_ADDRESS_FAMILIES.forEach(addressFamily => {
            const familyConfig = config?.[addressFamily] || config?.[String(addressFamily)] || {};
            normalized[addressFamily].sendSrv6PrefixSid =
                SRV6_PREFIX_SID_ADDRESS_FAMILIES.includes(addressFamily) && familyConfig.sendSrv6PrefixSid === true;
            normalized[addressFamily].sendAddPath = familyConfig.sendAddPath === true;
        });
        return normalized;
    };

    // Configuration options
    const ipv4OpenCapOptions = [
        { label: 'Addr Family', value: BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS, disabled: true },
        { label: 'Route-Refresh', value: BGP_OPEN_CAP_CODE.ROUTE_REFRESH },
        { label: 'AS4', value: BGP_OPEN_CAP_CODE.FOUR_OCTET_AS },
        { label: 'ADD-PATH', value: BGP_OPEN_CAP_CODE.ADD_PATH },
        { label: 'Role', value: BGP_OPEN_CAP_CODE.BGP_ROLE }
    ];

    const ipv6OpenCapOptions = [
        { label: 'Addr Family', value: BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS, disabled: true },
        { label: 'Route-Refresh', value: BGP_OPEN_CAP_CODE.ROUTE_REFRESH },
        { label: 'AS4', value: BGP_OPEN_CAP_CODE.FOUR_OCTET_AS },
        { label: 'ADD-PATH', value: BGP_OPEN_CAP_CODE.ADD_PATH },
        { label: 'Role', value: BGP_OPEN_CAP_CODE.BGP_ROLE },
        { label: 'Extended Next Hop Encoding', value: BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING }
    ];

    const roleOptions = [
        { label: 'Provider', value: BGP_ROLE_TYPE.ROLE_PROVIDER },
        { label: 'ROLE_RS', value: BGP_ROLE_TYPE.ROLE_RS },
        { label: 'ROLE_RS-Client', value: BGP_ROLE_TYPE.ROLE_RS_CLIENT },
        { label: 'Customer', value: BGP_ROLE_TYPE.ROLE_RS_CUSTOMER },
        { label: 'Lateral Peer', value: BGP_ROLE_TYPE.ROLE_PEER }
    ];

    const addressFamilyOptions = [
        { label: 'Ipv4-UNC', value: BGP_ADDR_FAMILY.IPV4_UNC, disabled: true },
        { label: 'IPv4 Label', value: BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST },
        { label: 'Ipv6-UNC', value: BGP_ADDR_FAMILY.IPV6_UNC },
        { label: 'VPNv4', value: BGP_ADDR_FAMILY.VPNV4 },
        { label: 'VPNv6', value: BGP_ADDR_FAMILY.VPNV6 },
        { label: 'EVPN', value: BGP_ADDR_FAMILY.L2VPN_EVPN },
        { label: 'Link-State', value: BGP_ADDR_FAMILY.LINK_STATE },
        { label: 'Link-State VPN', value: BGP_ADDR_FAMILY.LINK_STATE_VPN },
        { label: 'IPv4-MVPN', value: BGP_ADDR_FAMILY.IPV4_MVPN },
        { label: 'IPv6-MVPN', value: BGP_ADDR_FAMILY.IPV6_MVPN },
        { label: 'IPv4-QP', value: BGP_ADDR_FAMILY.IPV4_QP },
        { label: 'IPv6-QP', value: BGP_ADDR_FAMILY.IPV6_QP },
        { label: 'IPv4 SR Policy', value: BGP_ADDR_FAMILY.IPV4_SR_POLICY },
        { label: 'IPv6 SR Policy', value: BGP_ADDR_FAMILY.IPV6_SR_POLICY }
    ];

    const addressFamilyOptionsIpv6 = [
        { label: 'Ipv4-UNC', value: BGP_ADDR_FAMILY.IPV4_UNC },
        { label: 'IPv4 Label', value: BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST },
        { label: 'Ipv6-UNC', value: BGP_ADDR_FAMILY.IPV6_UNC, disabled: true },
        { label: 'VPNv4', value: BGP_ADDR_FAMILY.VPNV4 },
        { label: 'VPNv6', value: BGP_ADDR_FAMILY.VPNV6 },
        { label: 'EVPN', value: BGP_ADDR_FAMILY.L2VPN_EVPN },
        { label: 'Link-State', value: BGP_ADDR_FAMILY.LINK_STATE },
        { label: 'Link-State VPN', value: BGP_ADDR_FAMILY.LINK_STATE_VPN },
        { label: 'IPv4-MVPN', value: BGP_ADDR_FAMILY.IPV4_MVPN },
        { label: 'IPv6-MVPN', value: BGP_ADDR_FAMILY.IPV6_MVPN },
        { label: 'IPv4-QP', value: BGP_ADDR_FAMILY.IPV4_QP },
        { label: 'IPv6-QP', value: BGP_ADDR_FAMILY.IPV6_QP },
        { label: 'IPv4 SR Policy', value: BGP_ADDR_FAMILY.IPV4_SR_POLICY },
        { label: 'IPv6 SR Policy', value: BGP_ADDR_FAMILY.IPV6_SR_POLICY }
    ];

    // Peer configuration data
    const activeConfigTabKey = ref(IP_TYPE.IPV4);
    const ipv4PeerConfigData = ref({
        peerIp: DEFAULT_VALUES.PEER_IP,
        peerAs: DEFAULT_VALUES.PEER_AS,
        holdTime: DEFAULT_VALUES.HOLD_TIME,
        openCap: DEFAULT_VALUES.DEFAULT_OPEN_CAP,
        addressFamily: DEFAULT_VALUES.DEFAULT_ADDRESS_FAMILY,
        addressFamilyConfig: createDefaultAddressFamilyConfig(),
        role: '',
        openCapCustom: ''
    });

    const ipv6PeerConfigData = ref({
        peerIpv6: DEFAULT_VALUES.PEER_IPV6,
        peerIpv6As: DEFAULT_VALUES.PEER_IPV6_AS,
        holdTimeIpv6: DEFAULT_VALUES.HOLD_TIME_IPV6,
        openCapIpv6: DEFAULT_VALUES.DEFAULT_OPEN_CAP_IPV6,
        addressFamilyIpv6: DEFAULT_VALUES.DEFAULT_ADDRESS_FAMILY_IPV6,
        addressFamilyConfig: createDefaultAddressFamilyConfig(),
        roleIpv6: '',
        openCapCustomIpv6: ''
    });

    const ipv4PeerAddPathEnabled = computed(() =>
        ipv4PeerConfigData.value.openCap.includes(BGP_OPEN_CAP_CODE.ADD_PATH)
    );
    const ipv6PeerAddPathEnabled = computed(() =>
        ipv6PeerConfigData.value.openCapIpv6.includes(BGP_OPEN_CAP_CODE.ADD_PATH)
    );
    const hasSelectedAddressFamily = (selectedFamilies, addressFamily) =>
        (selectedFamilies || []).map(family => Number(family)).includes(Number(addressFamily));
    const canSelectIpv4PeerAddPathFamily = addressFamily =>
        ipv4PeerAddPathEnabled.value && hasSelectedAddressFamily(ipv4PeerConfigData.value.addressFamily, addressFamily);
    const canSelectIpv6PeerAddPathFamily = addressFamily =>
        ipv6PeerAddPathEnabled.value &&
        hasSelectedAddressFamily(ipv6PeerConfigData.value.addressFamilyIpv6, addressFamily);
    const canSelectIpv6PeerSrv6Family = addressFamily =>
        hasSelectedAddressFamily(ipv6PeerConfigData.value.addressFamilyIpv6, addressFamily);
    const getAddPathNegotiationText = record => {
        if (!ADD_PATH_ADDRESS_FAMILIES.includes(record.addressFamily)) {
            return '-';
        }
        if (record.addPathSendEnabled && record.addPathReceiveEnabled) {
            return '收发';
        }
        if (record.addPathSendEnabled) {
            return '发送';
        }
        if (record.addPathReceiveEnabled) {
            return '接收';
        }
        return '未协商';
    };

    // Validation
    const ipv4PeerConfigvalidationErrors = ref({
        peerIp: '',
        peerAs: '',
        holdTime: ''
    });

    const ipv6PeerConfigvalidationErrors = ref({
        peerIpv6: '',
        peerIpv6As: '',
        holdTimeIpv6: ''
    });

    let ipv4PeerValidator = new FormValidator(ipv4PeerConfigvalidationErrors);
    ipv4PeerValidator.addRules(createBgpPeerIpv4ConfigValidationRules());

    let ipv6PeerValidator = new FormValidator(ipv6PeerConfigvalidationErrors);
    ipv6PeerValidator.addRules(createBgpPeerIpv6ConfigValidationRules());

    // Custom Open Cap
    const customOpenCapVisible = ref(false);
    const showCustomOpenCap = () => {
        customOpenCapVisible.value = true;
    };

    const handleCustomOpenCapSubmit = data => {
        ipv4PeerConfigData.value.openCapCustom = data;
    };

    const customOpenCapIpv6Visible = ref(false);
    const showCustomOpenCapIpv6 = () => {
        customOpenCapIpv6Visible.value = true;
    };

    const handleCustomOpenCapIpv6Submit = data => {
        ipv6PeerConfigData.value.openCapCustomIpv6 = data;
    };

    const ensureAddressFamilyConfig = (addressFamilyConfig, addressFamily) => {
        if (!addressFamilyConfig[addressFamily]) {
            addressFamilyConfig[addressFamily] = {
                sendSrv6PrefixSid: false,
                sendAddPath: false
            };
        }
        return addressFamilyConfig[addressFamily];
    };

    const clearAddPathAddressFamilyConfig = addressFamilyConfig => {
        ADD_PATH_ADDRESS_FAMILIES.forEach(addressFamily => {
            ensureAddressFamilyConfig(addressFamilyConfig, addressFamily).sendAddPath = false;
        });
    };

    const clearSrv6AddressFamilyConfig = addressFamilyConfig => {
        SRV6_PREFIX_SID_ADDRESS_FAMILIES.forEach(addressFamily => {
            ensureAddressFamilyConfig(addressFamilyConfig, addressFamily).sendSrv6PrefixSid = false;
        });
    };

    const clearUnselectedAddressFamilyConfig = (selectedFamilies, addressFamilyConfig) => {
        const selectedSet = new Set((selectedFamilies || []).map(family => Number(family)));
        ADDRESS_FAMILY_CONFIG_ADDRESS_FAMILIES.forEach(addressFamily => {
            const familyConfig = ensureAddressFamilyConfig(addressFamilyConfig, addressFamily);
            if (!selectedSet.has(Number(addressFamily))) {
                familyConfig.sendSrv6PrefixSid = false;
                familyConfig.sendAddPath = false;
            }
        });
    };

    const sanitizeAddressFamilyConfig = (selectedFamilies, openCaps, addressFamilyConfig, allowSrv6PrefixSid) => {
        const normalized = normalizeAddressFamilyConfig(addressFamilyConfig);
        clearUnselectedAddressFamilyConfig(selectedFamilies, normalized);
        if (!(openCaps || []).includes(BGP_OPEN_CAP_CODE.ADD_PATH)) {
            clearAddPathAddressFamilyConfig(normalized);
        }
        if (!allowSrv6PrefixSid) {
            clearSrv6AddressFamilyConfig(normalized);
        }
        return normalized;
    };

    // Watch for role changes
    watch(
        () => ipv4PeerConfigData.value.openCap,
        newValue => {
            if (!newValue.includes(BGP_OPEN_CAP_CODE.BGP_ROLE)) {
                ipv4PeerConfigData.value.role = '';
            } else {
                if (ipv4PeerConfigData.value.role === '') {
                    ipv4PeerConfigData.value.role = BGP_ROLE_TYPE.ROLE_PROVIDER;
                }
            }

            if (!newValue.includes(BGP_OPEN_CAP_CODE.ADD_PATH)) {
                clearAddPathAddressFamilyConfig(ipv4PeerConfigData.value.addressFamilyConfig);
            }
        },
        { deep: true }
    );

    watch(
        () => ipv4PeerConfigData.value.addressFamily,
        newValue => {
            clearUnselectedAddressFamilyConfig(newValue, ipv4PeerConfigData.value.addressFamilyConfig);
            clearSrv6AddressFamilyConfig(ipv4PeerConfigData.value.addressFamilyConfig);
        },
        { deep: true }
    );

    watch(
        () => ipv6PeerConfigData.value.addressFamilyIpv6,
        newValue => {
            clearUnselectedAddressFamilyConfig(newValue, ipv6PeerConfigData.value.addressFamilyConfig);
        },
        { deep: true }
    );

    watch(
        () => ipv6PeerConfigData.value.openCapIpv6,
        newValue => {
            if (!newValue.includes(BGP_OPEN_CAP_CODE.BGP_ROLE)) {
                ipv6PeerConfigData.value.roleIpv6 = '';
            } else {
                if (ipv6PeerConfigData.value.roleIpv6 === '') {
                    ipv6PeerConfigData.value.roleIpv6 = BGP_ROLE_TYPE.ROLE_PROVIDER;
                }
            }

            if (!newValue.includes(BGP_OPEN_CAP_CODE.ADD_PATH)) {
                clearAddPathAddressFamilyConfig(ipv6PeerConfigData.value.addressFamilyConfig);
            }
        },
        { deep: true }
    );

    // Configuration methods
    const configIpv4Peer = async () => {
        const hasErrors = ipv4PeerValidator.validate(ipv4PeerConfigData.value);
        if (hasErrors) {
            notify.error('请检查IPv4 Peer配置信息是否正确');
            return;
        }

        try {
            const payload = JSON.parse(JSON.stringify(ipv4PeerConfigData.value));
            payload.addressFamilyConfig = sanitizeAddressFamilyConfig(
                payload.addressFamily,
                payload.openCap,
                payload.addressFamilyConfig,
                false
            );
            const saveResult = await window.bgpApi.saveIpv4PeerConfig(payload);
            if (saveResult.status !== 'success') {
                notify.error(saveResult.msg || '配置文件保存失败');
                return;
            }

            const result = await window.bgpApi.configIpv4Peer(payload);
            if (result.status === 'success') {
                notify.success(result.msg);
                await refreshPeerInfo();
            } else {
                notify.error(result.msg || 'IPv4 Peer配置失败');
            }
        } catch (e) {
            notify.error(e);
        }
    };

    const configIpv6Peer = async () => {
        const hasErrors = ipv6PeerValidator.validate(ipv6PeerConfigData.value);
        if (hasErrors) {
            notify.error('请检查IPv6 Peer配置信息是否正确');
            return;
        }

        try {
            const payload = JSON.parse(JSON.stringify(ipv6PeerConfigData.value));
            payload.addressFamilyConfig = sanitizeAddressFamilyConfig(
                payload.addressFamilyIpv6,
                payload.openCapIpv6,
                payload.addressFamilyConfig,
                true
            );
            const saveResult = await window.bgpApi.saveIpv6PeerConfig(payload);
            if (saveResult.status !== 'success') {
                notify.error(saveResult.msg || '配置文件保存失败');
                return;
            }

            const result = await window.bgpApi.configIpv6Peer(payload);
            if (result.status === 'success') {
                notify.success(result.msg);
                await refreshPeerInfo();
            } else {
                notify.error(result.msg || 'IPv6 Peer配置失败');
            }
        } catch (e) {
            notify.error(e);
        }
    };

    // Peer info display
    const ipv4UncPeerList = ref([]);
    const ipv6UncPeerList = ref([]);
    const ipv4LabelPeerList = ref([]);
    const ipv4MvpnPeerList = ref([]);
    const ipv6MvpnPeerList = ref([]);
    const ipv4QpPeerList = ref([]);
    const ipv6QpPeerList = ref([]);
    const vpnv4PeerList = ref([]);
    const vpnv6PeerList = ref([]);
    const evpnPeerList = ref([]);
    const linkStatePeerList = ref([]);
    const linkStateVpnPeerList = ref([]);
    const ipv4SrPolicyPeerList = ref([]);
    const ipv6SrPolicyPeerList = ref([]);
    const peerListByFamily = {
        [BGP_ADDR_FAMILY.IPV4_SR_POLICY]: ipv4SrPolicyPeerList,
        [BGP_ADDR_FAMILY.IPV6_SR_POLICY]: ipv6SrPolicyPeerList,
        [BGP_ADDR_FAMILY.IPV4_UNC]: ipv4UncPeerList,
        [BGP_ADDR_FAMILY.IPV6_UNC]: ipv6UncPeerList,
        [BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST]: ipv4LabelPeerList,
        [BGP_ADDR_FAMILY.IPV4_MVPN]: ipv4MvpnPeerList,
        [BGP_ADDR_FAMILY.IPV6_MVPN]: ipv6MvpnPeerList,
        [BGP_ADDR_FAMILY.IPV4_QP]: ipv4QpPeerList,
        [BGP_ADDR_FAMILY.IPV6_QP]: ipv6QpPeerList,
        [BGP_ADDR_FAMILY.VPNV4]: vpnv4PeerList,
        [BGP_ADDR_FAMILY.VPNV6]: vpnv6PeerList,
        [BGP_ADDR_FAMILY.L2VPN_EVPN]: evpnPeerList,
        [BGP_ADDR_FAMILY.LINK_STATE]: linkStatePeerList,
        [BGP_ADDR_FAMILY.LINK_STATE_VPN]: linkStateVpnPeerList
    };
    const additionalFamilyPeerTabs = computed(() => [
        { family: BGP_ADDR_FAMILY.VPNV4, label: 'VPNv4', peers: vpnv4PeerList.value },
        { family: BGP_ADDR_FAMILY.VPNV6, label: 'VPNv6', peers: vpnv6PeerList.value },
        { family: BGP_ADDR_FAMILY.L2VPN_EVPN, label: 'EVPN', peers: evpnPeerList.value },
        { family: BGP_ADDR_FAMILY.LINK_STATE, label: 'Link-State', peers: linkStatePeerList.value },
        { family: BGP_ADDR_FAMILY.LINK_STATE_VPN, label: 'Link-State VPN', peers: linkStateVpnPeerList.value },
        { family: BGP_ADDR_FAMILY.IPV4_SR_POLICY, label: 'IPv4 SR Policy', peers: ipv4SrPolicyPeerList.value },
        { family: BGP_ADDR_FAMILY.IPV6_SR_POLICY, label: 'IPv6 SR Policy', peers: ipv6SrPolicyPeerList.value }
    ]);
    const peerLists = Object.values(peerListByFamily);
    const rawPacketVisible = ref(false);
    const rawPacketTarget = ref(null);
    const rawPacketPeer = computed(() =>
        peerLists
            .flatMap(list => list.value)
            .find(
                peer =>
                    peer.peerIp === rawPacketTarget.value?.peerIp &&
                    (peer.vrfIndex || 0) === (rawPacketTarget.value?.vrfIndex || 0) &&
                    peer.addressFamily === rawPacketTarget.value?.addressFamily
            )
    );
    const openRawPacket = record => {
        if (record.peerState !== 'Established') return;
        rawPacketTarget.value = {
            peerIp: record.peerIp,
            vrfIndex: record.vrfIndex || 0,
            addressFamily: record.addressFamily
        };
        rawPacketVisible.value = true;
    };
    const activePeerInfoTabKey = ref(BGP_ADDR_FAMILY.IPV4_UNC);
    const PeerInfoColumns = [
        {
            title: 'Local IP',
            dataIndex: 'localIp',
            ellipsis: true
        },
        {
            title: 'Local AS',
            dataIndex: 'localAs',
            ellipsis: true
        },
        {
            title: 'Peer IP',
            dataIndex: 'peerIp',
            key: 'peerIp',
            ellipsis: true
        },
        {
            title: 'Peer AS',
            dataIndex: 'peerAs',
            ellipsis: true
        },
        {
            title: 'Peer Type',
            dataIndex: 'peerType',
            ellipsis: true,
            customRender: ({ text }) => {
                if (text === BGP_PEER_TYPE.PEER_TYPE_IBGP) {
                    return 'IBGP';
                } else if (text === BGP_PEER_TYPE.PEER_TYPE_EBGP) {
                    return 'EBGP';
                } else {
                    return 'UNKNOWN';
                }
            }
        },
        {
            title: 'Router ID',
            dataIndex: 'routerId',
            ellipsis: true
        },
        {
            title: 'Peer State',
            dataIndex: 'peerState',
            ellipsis: true
        },
        {
            title: 'ADD-PATH',
            dataIndex: 'addPathSendEnabled',
            ellipsis: true,
            customRender: ({ record }) => getAddPathNegotiationText(record)
        },
        {
            title: 'SRv6 SID',
            dataIndex: 'sendSrv6PrefixSid',
            ellipsis: true,
            customRender: ({ text, record }) => {
                if (!SRV6_PREFIX_SID_ADDRESS_FAMILIES.includes(record.addressFamily)) {
                    return '-';
                }
                return text ? '发送' : '不发送';
            }
        },
        {
            title: '操作',
            key: 'action',
            width: 210
        }
    ];

    const onPeerChange = result => {
        const data = result.data;
        if (result.status === 'success') {
            const list = peerListByFamily[Number(data.addressFamily)];
            if (!list) return;
            const index = list.value.findIndex(
                peer => peer.peerIp === data.peerIp && (peer.vrfIndex || 0) === (data.vrfIndex || 0)
            );
            if (index !== -1) list.value[index] = { ...list.value[index], ...data };
        } else {
            notify.error(data.msg);
        }
    };

    let peerInfoRequestId = 0;
    const clearPeerInfo = () => {
        peerInfoRequestId += 1;
        peerLists.forEach(list => {
            list.value = [];
        });
    };
    const handleRuntimeChanged = state => {
        clearPeerInfo();
        if (state?.running) refreshPeerInfo();
    };

    const refreshPeerInfo = async () => {
        const requestId = ++peerInfoRequestId;
        let peerInfo;
        try {
            peerInfo = await window.bgpApi.getPeerInfo();
        } catch (error) {
            if (requestId === peerInfoRequestId) {
                clearPeerInfo();
                console.error('Peer信息查询失败', error);
            }
            return;
        }
        if (requestId !== peerInfoRequestId) return;
        if (peerInfo.status === 'success') {
            Object.entries(peerListByFamily).forEach(([addressFamily, list]) => {
                list.value = Array.isArray(peerInfo.data[addressFamily]) ? [...peerInfo.data[addressFamily]] : [];
            });
        } else {
            console.error(peerInfo.msg || 'Peer信息查询失败');
            clearPeerInfo();
        }
    };

    const deletePeer = async record => {
        const payload = JSON.parse(JSON.stringify(record));
        const result = await window.bgpApi.deletePeer(payload);
        if (result.status === 'success') {
            notify.success(result.msg);
            await refreshPeerInfo();
        } else {
            notify.error(result.msg || '删除Peer失败');
        }
    };

    // Load saved configurations
    const loadConfigurations = async () => {
        // Load IPv4 Peer config
        const savedIpv4PeerConfig = await window.bgpApi.loadIpv4PeerConfig();
        if (savedIpv4PeerConfig.status === 'success' && savedIpv4PeerConfig.data) {
            ipv4PeerConfigData.value.peerIp = savedIpv4PeerConfig.data.peerIp;
            ipv4PeerConfigData.value.peerAs = savedIpv4PeerConfig.data.peerAs;
            ipv4PeerConfigData.value.holdTime = savedIpv4PeerConfig.data.holdTime;
            ipv4PeerConfigData.value.openCap = Array.isArray(savedIpv4PeerConfig.data.openCap)
                ? [...savedIpv4PeerConfig.data.openCap]
                : [];
            ipv4PeerConfigData.value.addressFamily = Array.isArray(savedIpv4PeerConfig.data.addressFamily)
                ? [...savedIpv4PeerConfig.data.addressFamily]
                : [];
            ipv4PeerConfigData.value.role = savedIpv4PeerConfig.data.role || '';
            ipv4PeerConfigData.value.openCapCustom = savedIpv4PeerConfig.data.openCapCustom || '';
            ipv4PeerConfigData.value.addressFamilyConfig = sanitizeAddressFamilyConfig(
                ipv4PeerConfigData.value.addressFamily,
                ipv4PeerConfigData.value.openCap,
                savedIpv4PeerConfig.data.addressFamilyConfig,
                false
            );
        }

        // Load IPv6 Peer config
        const savedIpv6PeerConfig = await window.bgpApi.loadIpv6PeerConfig();
        if (savedIpv6PeerConfig.status === 'success' && savedIpv6PeerConfig.data) {
            ipv6PeerConfigData.value.peerIpv6 = savedIpv6PeerConfig.data.peerIpv6;
            ipv6PeerConfigData.value.peerIpv6As = savedIpv6PeerConfig.data.peerIpv6As;
            ipv6PeerConfigData.value.holdTimeIpv6 = savedIpv6PeerConfig.data.holdTimeIpv6;
            ipv6PeerConfigData.value.openCapIpv6 = Array.isArray(savedIpv6PeerConfig.data.openCapIpv6)
                ? [...savedIpv6PeerConfig.data.openCapIpv6]
                : [];
            ipv6PeerConfigData.value.addressFamilyIpv6 = Array.isArray(savedIpv6PeerConfig.data.addressFamilyIpv6)
                ? [...savedIpv6PeerConfig.data.addressFamilyIpv6]
                : [];
            ipv6PeerConfigData.value.roleIpv6 = savedIpv6PeerConfig.data.roleIpv6 || '';
            ipv6PeerConfigData.value.openCapCustomIpv6 = savedIpv6PeerConfig.data.openCapCustomIpv6 || '';
            ipv6PeerConfigData.value.addressFamilyConfig = sanitizeAddressFamilyConfig(
                ipv6PeerConfigData.value.addressFamilyIpv6,
                ipv6PeerConfigData.value.openCapIpv6,
                savedIpv6PeerConfig.data.addressFamilyConfig,
                true
            );
        }
    };

    onMounted(async () => {
        await loadConfigurations();
    });

    onDeactivated(() => {
        rawPacketVisible.value = false;
        clearPeerInfo();
        EventBus.off('bgp:peerChange', BGP_EVENT_PAGE_ID.PAGE_ID_BGP_PEER_INFO);
        EventBus.off(BGP_RUNTIME_CHANGED_EVENT, BGP_EVENT_PAGE_ID.PAGE_ID_BGP_PEER_INFO);
    });

    onActivated(async () => {
        EventBus.on('bgp:peerChange', BGP_EVENT_PAGE_ID.PAGE_ID_BGP_PEER_INFO, onPeerChange);
        EventBus.on(BGP_RUNTIME_CHANGED_EVENT, BGP_EVENT_PAGE_ID.PAGE_ID_BGP_PEER_INFO, handleRuntimeChanged);
        await refreshPeerInfo();
    });
</script>

<style scoped>
    .bgp-peer-page {
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        gap: 10px;
        overflow: hidden;
    }

    .bgp-peer-config-card {
        flex: 0 0 auto;
    }

    .bgp-peer-info-row {
        flex: 1 1 0;
        min-height: 0;
        margin-top: 0;
    }

    .bgp-peer-info-row :deep(.nn-col) {
        height: 100%;
        min-height: 0;
    }

    .bgp-peer-info-card {
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }

    .bgp-peer-info-card :deep(.nn-card-body) {
        flex: 1;
        min-height: 0;
        overflow: hidden;
        display: flex;
        flex-direction: column;
    }

    .bgp-peer-info-content,
    .bgp-peer-info-tabs {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }

    .bgp-peer-info-tabs :deep(.nn-tabs-nav) {
        flex: 0 0 auto;
        margin-bottom: 8px;
    }

    .bgp-peer-info-tabs :deep(.nn-tabs-content-holder),
    .bgp-peer-info-tabs :deep(.nn-tabs-content),
    .bgp-peer-info-tabs :deep(.nn-tabs-tabpane) {
        flex: 1 1 0;
        height: 100%;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }

    .bgp-peer-info-header {
        flex: 0 0 auto;
        display: flex;
        align-items: center;
        gap: 8px;
        margin-bottom: 8px;
        padding: 8px;
        background-color: var(--nn-color-bg-muted);
        border-radius: 4px;
    }

    .bgp-peer-info-header-text {
        margin-right: 8px;
        font-size: 12px;
        font-weight: 500;
        line-height: 18px;
    }

    .bgp-peer-table,
    .bgp-peer-table :deep(.nn-spin-nested-loading),
    .bgp-peer-table :deep(.nn-spin-container) {
        flex: 1 1 0;
        height: 100%;
        min-height: 0;
    }

    .bgp-peer-table :deep(.nn-spin-container) {
        display: flex;
        flex-direction: column;
    }

    .bgp-peer-table :deep(.nn-table) {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
        font-size: 12px;
    }

    .bgp-peer-table :deep(.nn-table-container),
    .bgp-peer-table :deep(.nn-table-content) {
        flex: 1 1 0;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }

    .bgp-peer-table :deep(.nn-table-header) {
        flex: 0 0 auto;
        overflow: hidden !important;
    }

    .bgp-peer-table :deep(.nn-table-body) {
        flex: 1 1 0;
        min-height: 0;
        height: auto !important;
        max-height: none !important;
        overflow-y: auto !important;
    }

    .bgp-peer-table :deep(.nn-pagination) {
        flex: 0 0 auto;
        margin: 10px 0 0;
        font-size: 12px;
    }

    .bgp-peer-table :deep(.nn-table-thead > tr > th) {
        position: sticky;
        top: 0;
        z-index: 1;
    }
</style>
