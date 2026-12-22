<template>
    <div class="nn-main-container">
        <div class="fixed-tabs">
            <nn-tabs active-key="lldp-config">
                <nn-tab-pane key="lldp-config" tab="LLDP 邻居发现" />
            </nn-tabs>
        </div>
        <div class="content-container">
            <router-view v-slot="{ Component }">
                <keep-alive :include="$store.state.cachedViews">
                    <component :is="Component" />
                </keep-alive>
            </router-view>
        </div>
    </div>
</template>

<script setup>
    defineOptions({ name: 'LldpMain' });
</script>
