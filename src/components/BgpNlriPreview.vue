<template>
    <aside
        class="nlri-preview"
        :class="{ 'is-collapsed': collapsed }"
        :aria-busy="Boolean(preview.pending)"
        aria-label="NLRI 预览"
        :data-testid="`${testPrefix}-nlri-preview`"
    >
        <button
            type="button"
            class="preview-heading"
            :aria-expanded="!collapsed"
            :aria-controls="contentId"
            :aria-label="toggleLabel"
            :title="toggleLabel"
            :data-testid="`${testPrefix}-toggle-nlri-preview`"
            @click="$emit('update:collapsed', !collapsed)"
        >
            <strong>NLRI 预览</strong>
            <span v-if="!collapsed && preview.rows.length" class="preview-count">
                {{ preview.count > preview.rows.length ? `前 ${preview.rows.length} 条 / 共 ` : '共 '
                }}{{ preview.count.toLocaleString('zh-CN') }} 条
            </span>
            <span class="preview-chevron" aria-hidden="true"></span>
        </button>
        <div :id="contentId" v-show="!collapsed" class="preview-scroll">
            <p v-if="preview.pending" role="status">正在计算 NLRI 预览…</p>
            <p v-else-if="preview.error" class="preview-error" role="status">{{ preview.error.message }}</p>
            <table v-else aria-label="生成的 NLRI 预览">
                <thead>
                    <tr>
                        <th v-for="column in preview.columns" :key="column.key" scope="col">{{ column.label }}</th>
                    </tr>
                </thead>
                <tbody>
                    <tr v-for="(row, index) in preview.rows" :key="index">
                        <td v-for="column in preview.columns" :key="column.key">
                            {{ row[column.key] === '' ? '—' : (row[column.key] ?? '—') }}
                        </td>
                    </tr>
                </tbody>
            </table>
        </div>
    </aside>
</template>
<script setup>
    import { computed, useId } from 'vue';

    const props = defineProps({
        collapsed: Boolean,
        preview: { type: Object, required: true },
        testPrefix: { type: String, required: true }
    });
    defineEmits(['update:collapsed']);
    const contentId = useId();
    const toggleLabel = computed(() => (props.collapsed ? '展开 NLRI 预览' : '收起 NLRI 预览'));
</script>
<style scoped>
    .nlri-preview {
        display: flex;
        flex-direction: column;
        min-height: 0;
        min-width: 0;
        overflow: hidden;
        border-left: 1px solid var(--nn-color-border-light);
        background: var(--nn-color-bg-surface);
        color: var(--nn-color-text);
        font-size: 12px;
    }
    .preview-heading {
        display: flex;
        align-items: center;
        gap: 8px;
        flex-shrink: 0;
        width: 100%;
        min-height: 34px;
        padding: 10px 12px;
        cursor: pointer;
        font: inherit;
        color: inherit;
        background: transparent;
        border: 0;
        border-bottom: 1px solid var(--nn-color-border-light);
    }
    .preview-heading:hover {
        background: var(--nn-color-bg-muted);
    }
    .preview-heading:focus-visible {
        outline: 2px solid var(--nn-color-text-info);
        outline-offset: -2px;
    }
    .preview-heading strong {
        margin-right: auto;
    }
    .preview-count {
        color: var(--nn-color-text-secondary);
        font-size: 11px;
    }
    .preview-chevron {
        width: 7px;
        height: 7px;
        border: solid currentColor;
        border-width: 1.5px 1.5px 0 0;
        transform: rotate(45deg);
        flex: none;
    }
    .is-collapsed .preview-heading {
        flex-direction: column-reverse;
        justify-content: flex-end;
        gap: 12px;
        height: 100%;
        border-bottom: 0;
        padding: 14px 0;
    }
    .is-collapsed .preview-heading strong {
        writing-mode: vertical-rl;
        margin: 0;
    }
    .is-collapsed .preview-chevron {
        transform: rotate(225deg);
    }
    .preview-scroll {
        padding: 7px 8px;
        overflow: auto;
    }
    .preview-error {
        margin: 0;
        color: var(--nn-color-error);
    }
    table {
        width: 100%;
        border-collapse: collapse;
        text-align: left;
    }
    th,
    td {
        padding: 6px;
    }
    th {
        background: var(--nn-color-bg-muted);
        font-size: 11px;
        font-weight: 500;
        color: var(--nn-color-text-secondary);
    }
    td {
        font-variant-numeric: tabular-nums;
        white-space: nowrap;
    }
    tr {
        border-bottom: 1px solid var(--nn-color-border-light);
    }
    @media (max-width: 1000px) {
        .nlri-preview {
            border-left: 0;
            border-top: 1px solid var(--nn-color-border-light);
        }
        .preview-chevron {
            transform: rotate(-45deg);
        }
        .is-collapsed .preview-heading {
            flex-direction: row;
            min-height: 34px;
            padding: 6px 12px;
        }
        .is-collapsed .preview-heading strong {
            writing-mode: horizontal-tb;
            margin-right: auto;
        }
        .is-collapsed .preview-chevron {
            transform: rotate(135deg);
        }
    }
</style>
