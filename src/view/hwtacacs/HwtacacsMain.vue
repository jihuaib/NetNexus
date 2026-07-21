<template>
    <div class="nn-main-container">
        <div class="fixed-tabs">
            <nn-tabs v-model:active-key="activeTabKey" @change="handleTabChange">
                <nn-tab-pane key="hwtacacs-config" tab="HWTACACS+配置" />
                <nn-tab-pane key="hwtacacs-request-log" tab="请求日志" />
                <nn-tab-pane key="hwtacacs-session" tab="计费会话" />
            </nn-tabs>
        </div>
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

    defineOptions({ name: 'HwtacacsMain' });
    const route = useRoute();
    const router = useRouter();
    const currentTab = ref(null);
    const activeTabKey = ref('hwtacacs-config');
    const keys = new Set(['hwtacacs-config', 'hwtacacs-request-log', 'hwtacacs-session']);
    const sync = () => {
        const child = route.path.split('/').filter(Boolean)[1];
        if (keys.has(child)) activeTabKey.value = child;
    };
    const handleTabChange = key => router.push(`/hwtacacs/${key}`);
    defineExpose({ clearValidationErrors: () => currentTab.value?.clearValidationErrors?.() });
    watch(() => route.path, sync, { immediate: true });
    onActivated(() => {
        if (route.path === '/hwtacacs' || route.path === '/hwtacacs/') router.replace('/hwtacacs/hwtacacs-config');
        else sync();
    });
</script>
