<template>
    <nn-modal
        :open="open"
        title="BGP路由详情"
        :footer="null"
        class="modal-medium bgp-route-detail-modal"
        data-testid="bgp-route-detail-modal"
        @update:open="emit('update:open', $event)"
    >
        <nn-spin :spinning="loading" class="detail-loading">
            <div v-if="loading && !route" role="status" class="loading-detail">正在加载路由详情…</div>
            <nn-empty v-else-if="!route" description="暂无路由详情" />
            <div v-else class="route-detail">
                <section class="nlri-section" aria-label="前缀（NLRI）" tabindex="0">
                    <div class="section-heading">
                        <h3>前缀（NLRI）</h3>
                        <span>{{ familyName }}</span>
                    </div>
                    <p class="prefix-value" data-testid="bgp-route-detail-prefix">{{ prefix }}</p>
                    <dl v-if="nlriFields.length" class="nlri-fields">
                        <div v-for="field in nlriFields" :key="field.label">
                            <dt>{{ field.label }}</dt>
                            <dd>{{ field.value }}</dd>
                        </div>
                    </dl>
                </section>
                <section class="attributes-section" aria-label="路由属性" data-testid="bgp-route-detail-attributes">
                    <h3>路由属性</h3>
                    <div
                        v-if="attributes.length"
                        class="attribute-list"
                        role="group"
                        aria-label="路由属性列表"
                        tabindex="0"
                    >
                        <section v-for="attribute in attributes" :key="attribute.key" class="attribute">
                            <h4>{{ attribute.title }}</h4>
                            <div class="attribute-values">
                                <dl v-if="attribute.items.length" class="attribute-fields">
                                    <div v-for="(item, index) in attribute.items" :key="index">
                                        <dt>{{ item.label }}</dt>
                                        <dd>
                                            <ul v-if="Array.isArray(item.value)" class="value-list">
                                                <li v-for="(value, i) in item.value" :key="i">{{ value }}</li>
                                            </ul>
                                            <code v-else-if="item.kind === 'code' || item.kind === 'path'">
                                                {{ item.value }}
                                            </code>
                                            <span v-else>{{ item.value }}</span>
                                        </dd>
                                    </div>
                                </dl>
                                <div v-if="attribute.tags?.length" class="value-tags">
                                    <nn-tag v-for="(tag, index) in attribute.tags" :key="index">{{ tag }}</nn-tag>
                                </div>
                                <details v-if="attribute.raw && (attribute.items.length || attribute.tags?.length)">
                                    <summary>十六进制</summary>
                                    <code>{{ attribute.raw }}</code>
                                </details>
                                <code v-else-if="attribute.raw">{{ attribute.raw }}</code>
                            </div>
                        </section>
                    </div>
                    <nn-empty v-else description="暂无路由属性" />
                </section>
            </div>
        </nn-spin>
    </nn-modal>
</template>

<script setup>
    import { computed } from 'vue';
    import { ADDRESS_FAMILY_NAME, BGP_ADDR_FAMILY } from '../const/bgpConst';
    import { getBgpRouteAttributeCards } from '../utils/bgp/routeDetail';
    import { formatBgpRoutePrefix } from '../utils/bgp/routePrefix';
    import { getRoutePrefixFields } from '../utils/bmp/routeDetail';
    import { EVPN_ROUTE_TYPES } from '../view/bgp/bgpVpnEvpnSchema';
    import { MVPN_ROUTE_TYPES } from '../view/bgp/bgpRouteWorkspace';

    const props = defineProps({
        open: { type: Boolean, default: false },
        route: { type: Object, default: null },
        loading: { type: Boolean, default: false }
    });
    const emit = defineEmits(['update:open']);
    const prefix = computed(() => formatBgpRoutePrefix(props.route));
    const familyName = computed(() => ADDRESS_FAMILY_NAME[props.route?.addressFamily] || '未知地址族');
    const attributes = computed(() => (props.route ? getBgpRouteAttributeCards(props.route) : []));
    const nlriFields = computed(() => {
        const route = props.route;
        if (!route) return [];
        const family = Number(route.addressFamily);
        const type = family === BGP_ADDR_FAMILY.L2VPN_EVPN ? EVPN_ROUTE_TYPES : MVPN_ROUTE_TYPES;
        const routeType = type.find(item => item.value === Number(route.routeType))?.label;
        return getRoutePrefixFields(route, routeType);
    });
</script>

<style scoped>
    :global(.bgp-route-detail-modal .nn-modal-content) {
        height: min(680px, 92vh, calc(100vh - 32px));
    }

    :global(.bgp-route-detail-modal .nn-modal-body) {
        min-height: 0 !important;
        max-height: none !important;
        overflow: hidden !important;
    }

    .detail-loading,
    .detail-loading :deep(.nn-spin-container),
    .route-detail {
        height: 100%;
    }

    .route-detail {
        display: flex;
        flex-direction: column;
        gap: 20px;
        padding: 0 6px 8px;
        color: var(--nn-color-text);
        overflow-wrap: anywhere;
    }

    .nlri-section {
        max-height: 48%;
        overflow: auto;
        overscroll-behavior: contain;
    }

    .attributes-section {
        display: flex;
        flex: 1;
        flex-direction: column;
        min-height: 0;
    }

    .section-heading,
    .value-tags {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 8px;
    }

    .route-detail h3,
    .route-detail h4,
    .route-detail dl,
    .route-detail dd {
        margin: 0;
    }

    .route-detail h3,
    .route-detail h4 {
        font-size: 14px;
        color: var(--nn-color-text-strong);
    }

    .section-heading span,
    .route-detail dt,
    .loading-detail {
        color: var(--nn-color-text-secondary);
        font-size: 12px;
    }

    .prefix-value,
    .route-detail dd,
    .route-detail code {
        font-family: var(--nn-font-family-monospace, Consolas, monospace);
        white-space: pre-wrap;
    }

    .prefix-value {
        margin: 8px 0;
        padding: 10px 12px;
        border-radius: 6px;
        background: var(--nn-color-bg-muted);
        font-size: 16px;
        line-height: 1.5;
    }

    .nlri-fields {
        display: grid;
        grid-template-columns: repeat(auto-fit, minmax(min(175px, 100%), 1fr));
        gap: 10px 18px;
        padding: 4px 0;
    }

    .route-detail dd,
    .attribute-values {
        min-width: 0;
        font-size: 13px;
        line-height: 1.6;
    }

    .attribute-list {
        margin-top: 8px;
        overflow: auto;
        overscroll-behavior: contain;
        border: 1px solid var(--nn-color-border-light);
        border-radius: 6px;
    }

    .nlri-section:focus-visible,
    .attribute-list:focus-visible {
        outline: 2px solid var(--nn-color-primary);
        outline-offset: -2px;
    }

    .attribute {
        display: grid;
        grid-template-columns: minmax(120px, 26%) minmax(0, 1fr);
        gap: 8px 12px;
        padding: 9px 12px;
    }

    .attribute + .attribute {
        border-top: 1px solid var(--nn-color-border-light);
    }

    .attribute h4 {
        font-size: 13px;
        font-weight: 600;
    }

    .attribute-fields > div {
        display: grid;
        grid-template-columns: minmax(85px, 30%) minmax(0, 1fr);
        gap: 4px 10px;
    }

    .attribute-fields > div + div,
    .attribute-fields + .value-tags,
    .attribute-values details {
        margin-top: 4px;
    }

    .attribute-values summary {
        width: fit-content;
        color: var(--nn-color-text-secondary);
        font-size: 12px;
        cursor: pointer;
    }

    .value-list {
        margin: 0;
        padding-inline-start: 1.25em;
    }

    .value-tags {
        gap: 4px;
    }

    .value-tags :deep(.nn-tag) {
        margin: 0;
        max-width: 100%;
        white-space: normal;
    }

    @media (max-width: 640px) {
        .attribute {
            grid-template-columns: 1fr;
        }
    }
</style>
