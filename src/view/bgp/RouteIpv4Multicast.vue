<template>
    <BgpRouteWorkspacePage ref="workspacePage" profile-key="ipv4-multicast" />
</template>

<script setup>
    import { ref } from 'vue';
    import BgpRouteWorkspacePage from './BgpRouteWorkspacePage.vue';

    defineOptions({ name: 'RouteIpv4Multicast' });
    const workspacePage = ref(null);
    defineExpose({
        clearValidationErrors: () => workspacePage.value?.clearValidationErrors()
    });
</script>
