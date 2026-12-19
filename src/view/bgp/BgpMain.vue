<template>
    <div class="nn-main-container">
        <!-- 固定 Tabs -->
        <div class="fixed-tabs">
            <nn-tabs v-model:active-key="activeTabKey" @change="handleTabChange">
                <nn-tab-pane key="bgp-config" tab="BGP配置" />
                <nn-tab-pane key="bgp-peer-config" tab="邻居配置" />
                <nn-tab-pane key="route-ipv4" tab="IPv4-UNC路由" />
                <nn-tab-pane key="route-ipv4-label" tab="IPv4 Label路由" />
                <nn-tab-pane key="route-ipv6" tab="IPv6路由" />
                <nn-tab-pane key="route-ipv4-sr-policy" tab="IPv4 SR Policy" />
                <nn-tab-pane key="route-ipv6-sr-policy" tab="IPv6 SR Policy" />
                <nn-tab-pane key="route-vpnv4" tab="VPNv4路由" />
                <nn-tab-pane key="route-vpnv6" tab="VPNv6路由" />
                <nn-tab-pane key="route-evpn" tab="EVPN路由" />
                <nn-tab-pane key="route-link-state" tab="Link-State路由" />
                <nn-tab-pane key="route-link-state-vpn" tab="Link-State VPN路由" />
                <nn-tab-pane key="route-ipv4-mvpn" tab="IPv4-MVPN路由" />
                <nn-tab-pane key="route-ipv6-mvpn" tab="IPv6-MVPN路由" />
                <nn-tab-pane key="route-ipv4-qp" tab="IPv4 QP路由" />
                <nn-tab-pane key="route-ipv6-qp" tab="IPv6 QP路由" />
                <nn-tab-pane key="route-ipv4-multicast" tab="IPv4 Multicast路由" />
                <nn-tab-pane key="route-ipv6-multicast" tab="IPv6 Multicast路由" />
                <nn-tab-pane key="route-ipv4-mdt" tab="IPv4 MDT路由" />
                <nn-tab-pane key="route-ipv4-unreachability" tab="IPv4 Unreachability路由" />
                <nn-tab-pane key="route-ipv6-unreachability" tab="IPv6 Unreachability路由" />
            </nn-tabs>
        </div>

        <!-- 可滚动内容区域 -->
        <div class="content-container">
            <router-view v-slot="{ Component }">
                <keep-alive :include="$store.state.cachedViews">
                    <component :is="Component" ref="currentTab" />
                </keep-alive>
            </router-view>
        </div>
    </div>
</template>

<script setup>
    import { ref, onActivated, watch } from 'vue';
    import { useRoute, useRouter } from 'vue-router';

    defineOptions({ name: 'BgpMain' });

    const route = useRoute();
    const router = useRouter();
    const activeTabKey = ref('bgp-config');
    const currentTab = ref(null);
    const defaultTabKey = 'bgp-config';
    const tabKeys = new Set([
        'bgp-config',
        'bgp-peer-config',
        'route-ipv4',
        'route-ipv4-label',
        'route-ipv6',
        'route-ipv4-sr-policy',
        'route-ipv6-sr-policy',
        'route-vpnv4',
        'route-vpnv6',
        'route-evpn',
        'route-link-state',
        'route-link-state-vpn',
        'route-ipv4-mvpn',
        'route-ipv6-mvpn',
        'route-ipv4-qp',
        'route-ipv6-qp',
        'route-ipv4-multicast',
        'route-ipv6-multicast',
        'route-ipv4-mdt',
        'route-ipv4-unreachability',
        'route-ipv6-unreachability'
    ]);

    const handleTabChange = key => {
        router.push(`/bgp/${key}`);
    };

    const syncActiveTab = () => {
        const childPath = route.path.split('/').filter(Boolean)[1];
        if (tabKeys.has(childPath)) {
            activeTabKey.value = childPath;
        }
    };

    defineExpose({
        clearValidationErrors: () => {
            if (currentTab.value?.clearValidationErrors) {
                currentTab.value.clearValidationErrors();
            }
        }
    });

    watch(() => route.path, syncActiveTab, { immediate: true });

    onActivated(() => {
        if (route.path === '/bgp' || route.path === '/bgp/') {
            activeTabKey.value = defaultTabKey;
            router.replace(`/bgp/${defaultTabKey}`);
            return;
        }
        syncActiveTab();
    });
</script>

<style scoped></style>
