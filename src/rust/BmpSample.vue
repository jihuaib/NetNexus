<template>
    <nn-card title="IPv4 单播路由">
        <template #extra>
            <nn-button :loading="loading" @click="load(pagination.current, pagination.pageSize)">刷新</nn-button>
        </template>
        <p class="nn-helper-text">只读样例使用固定的 BMP 报文，不监听设备连接。</p>
        <nn-table
            :columns="columns"
            :data-source="rows"
            :loading="loading"
            :pagination="pagination"
            :scroll="{ x: 'max-content' }"
            row-key="id"
            size="small"
            @change="page => load(page.current, page.pageSize)"
        />
    </nn-card>
</template>

<script setup>
    import { inject, onMounted, ref } from 'vue';
    import { notify } from '../utils/notify';

    const { request } = inject('rustSession');
    const loading = ref(false);
    const rows = ref([]);
    const columns = [
        { title: '前缀', dataIndex: 'prefix' },
        { title: '邻居地址', dataIndex: 'peerIp' },
        { title: '邻居 AS', dataIndex: 'peerAs' },
        { title: '下一跳', dataIndex: 'nextHop' },
        { title: 'AS_PATH', dataIndex: 'asPath' },
        { title: 'ORIGIN', dataIndex: 'origin' }
    ];
    const pagination = ref({ current: 1, pageSize: 20, total: 0, showTotal: total => '共 ' + total + ' 条' });
    async function load(page = 1, pageSize = 20) {
        if (loading.value) return;
        loading.value = true;
        try {
            const data = await request('/bmp/sample/routes?' + new URLSearchParams({ page, pageSize }));
            rows.value = data.list;
            pagination.value = { ...pagination.value, current: data.page, pageSize: data.pageSize, total: data.total };
        } catch (error) {
            notify.error(error.message);
        } finally {
            loading.value = false;
        }
    }
    onMounted(() => load());
</script>

<style scoped>
    p {
        margin-bottom: 12px;
    }
</style>
