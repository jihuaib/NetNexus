<template>
    <nn-input-group compact>
        <nn-input
            v-model:value="rootDir"
            :status="status"
            style="width: calc(100% - 40px)"
            aria-label="根目录"
            :readonly="!transferRoot"
            :disabled="disabled"
            :title="transferRoot ? '请输入服务器共享目录或其子目录的绝对路径：' + transferRoot : rootDir"
            :placeholder="transferRoot ? '服务器共享目录或其子目录' : placeholder"
        />
        <nn-button
            type="primary"
            :disabled="disabled"
            :loading="selecting"
            :title="transferRoot ? '使用服务器共享目录 ' + transferRoot : '选择目录'"
            aria-label="选择目录"
            @click="selectDirectory"
        >
            <folder-outlined />
        </nn-button>
    </nn-input-group>
</template>

<script setup>
    import { ref } from 'vue';
    import { FolderOutlined } from 'netnexus-ui/icons';
    import { useTransferPlatform } from '../platform/transfer';
    import { notify } from '../utils/notify';

    defineProps({
        status: { type: String, default: '' },
        disabled: Boolean,
        placeholder: { type: String, default: '' }
    });
    const rootDir = defineModel('value', { type: String });
    const { session, commonApi } = useTransferPlatform();
    const transferRoot = session?.status.value?.transferRoot;
    const selecting = ref(false);

    async function selectDirectory() {
        selecting.value = true;
        try {
            const result = await commonApi.selectDirectory();
            if (result.status !== 'success') {
                notify.error(result.msg || '选择目录失败');
            } else if (result.data?.filePaths?.length) {
                rootDir.value = result.data.filePaths[0];
            }
        } catch (error) {
            notify.error('选择目录失败：' + error.message);
        } finally {
            selecting.value = false;
        }
    }
</script>
