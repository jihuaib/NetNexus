<template>
    <div
        class="bgp-route-tree-workspace"
        :class="{ 'preview-collapsed': previewCollapsed }"
        :data-testid="`${testPrefix}-route-workspace`"
        :data-active-group-id="activeGroup?.id"
    >
        <aside class="route-tree-panel" aria-label="路由配置树">
            <div class="tree-panel-heading">
                <strong>路由配置树</strong>
                <span class="tree-panel-hint">右键管理节点</span>
                <nn-button
                    size="small"
                    type="text"
                    :data-testid="`${testPrefix}-add-group-button`"
                    :disabled="disabled"
                    @click="$emit('add-group')"
                >
                    <template #icon><PlusOutlined /></template>
                    路由组
                </nn-button>
            </div>
            <div class="route-tree-scroll" :inert="disabled ? '' : undefined">
                <nn-tree
                    v-model:expanded-keys="expandedKeys"
                    :selected-keys="[selectedKey]"
                    :tree-data="treeData"
                    block-node
                    :data-testid="`${testPrefix}-route-tree`"
                    :aria-label="`${getRouteProfile(profileKey).title} 路由组与属性`"
                    @select="handleSelect"
                    @right-click="handleTreeRightClick"
                >
                    <template #title="node">
                        <span
                            class="route-tree-title"
                            :class="[`is-${node.kind}`, { 'route-group-item': node.kind === 'group' }]"
                            :data-testid="node.testId"
                            :data-rule-id="node.ruleId"
                            :data-rule-section="node.ruleSection"
                            :data-rule-instance="node.instance"
                        >
                            <span class="tree-node-name">{{ node.title }}</span>
                            <span v-if="node.badge" class="tree-node-badge">{{ node.badge }}</span>
                            <span v-if="node.summary" class="tree-node-summary" :title="node.summary">
                                {{ node.summary }}
                            </span>
                        </span>
                    </template>
                </nn-tree>
            </div>
        </aside>

        <section
            v-if="activeGroup && (selectedNode.kind === 'group' || hasNodeEditor)"
            class="route-node-editor"
            aria-label="选中节点配置"
        >
            <div class="node-editor-topbar">
                <div class="node-editor-breadcrumb">
                    <span>{{ activeGroup.name || '未命名路由组' }}</span>
                    <span class="breadcrumb-separator">/</span>
                    <strong>
                        {{ breadcrumb }}
                    </strong>
                </div>
            </div>

            <div class="route-node-scroll" :data-testid="`${testPrefix}-node-editor-scroll`">
                <header v-if="editorHeading" class="node-editor-heading">
                    <h3>{{ editorHeading.title }}</h3>
                    <p>{{ editorHeading.description }}</p>
                </header>
                <template v-if="selectedNode.kind === 'group'">
                    <label class="route-name-label" :for="`${testPrefix}-route-group-name-input`">路由组名称</label>
                    <nn-input
                        :id="`${testPrefix}-route-group-name-input`"
                        :value="activeGroup.name"
                        :data-testid="`${testPrefix}-route-group-name`"
                        :disabled="disabled"
                        :maxlength="80"
                        placeholder="为这组路由命名"
                        class="route-group-name-input"
                        @update:value="updateGroupName"
                    />
                </template>
                <BgpNlriEditor
                    v-if="selectedNode.kind === 'nlri'"
                    ref="nodeEditor"
                    :key="activeGroup.id"
                    :config="basicConfig"
                    :sr-policy="isSrPolicy"
                    :rules="inlineRules"
                    :available="availableNlriRules"
                    :fields="editorSections.find(section => section.id === 'nlri').fields"
                    @add-rule="type => addAttribute(type, activeGroup.id)"
                    @remove-rule="id => removeAttribute(activeGroup.id, id)"
                    :errors="basicErrors"
                    :disabled="disabled"
                    :test-prefix="testPrefix"
                    @update:config="updateConfig"
                />
                <BgpSrPolicyNodeEditor
                    v-else-if="currentNode?.editor === 'srPolicyTunnel' || selectedRule?.type === 'srPolicy'"
                    ref="nodeEditor"
                    :key="selectedKey"
                    :profile="getRouteProfile(profileKey)"
                    :config="selectedRule ? selectedRule.value : activeGroup.config"
                    :errors="tunnelErrors"
                    :disabled="disabled"
                    @update:config="value => (selectedRule ? updateRuleField('value', value) : updateConfig(value))"
                />
                <nn-form
                    v-else-if="basicSections.length"
                    :model="activeGroup.config"
                    layout="vertical"
                    class="nlri-form"
                >
                    <RouteSchemaForm
                        :model-value="basicConfig"
                        :sections="basicSections"
                        :errors="basicErrors"
                        :disabled="disabled"
                        @update:model-value="updateConfig"
                    />
                </nn-form>
                <template v-else-if="selectedRule">
                    <BgpAsPathEditor
                        v-if="selectedRule.type === 'asPath'"
                        :key="selectedKey"
                        class="attribute-rule-form"
                        :rule="selectedRule"
                        :test-prefix="testPrefix"
                        :disabled="disabled"
                        :error="ruleFieldError('segments')"
                        @update:rule="replaceRule"
                    />
                    <nn-form v-else layout="vertical" class="attribute-rule-form">
                        <div v-if="modeOptions.length" class="generation-fields">
                            <nn-form-item label="生成方式" class="mode-field">
                                <nn-select
                                    :value="selectedRule.mode"
                                    :options="modeOptions"
                                    :disabled="disabled"
                                    aria-label="生成方式"
                                    :data-testid="`${testPrefix}-attribute-mode-select`"
                                    @update:value="value => updateRuleField('mode', value)"
                                />
                                <div class="generation-mode-help">{{ generationModeHelp }}</div>
                            </nn-form-item>
                            <nn-form-item
                                v-if="
                                    selectedRule.type === 'communities' && ['fixed', 'list'].includes(selectedRule.mode)
                                "
                                label="添加公认团体"
                                class="community-picker"
                            >
                                <nn-select
                                    :value="null"
                                    :options="WELL_KNOWN_COMMUNITY_OPTIONS"
                                    :disabled="disabled"
                                    :placeholder="
                                        selectedRule.mode === 'list' ? '选择后追加到最后一行' : '选择后追加到属性值'
                                    "
                                    aria-label="添加公认团体"
                                    :data-testid="`${testPrefix}-attribute-community-select`"
                                    @update:value="appendCommunity"
                                />
                            </nn-form-item>
                        </div>
                        <RouteSchemaForm
                            :model-value="ruleEditorValue"
                            :sections="ruleSections"
                            :errors="ruleErrors"
                            :disabled="disabled"
                            @update:model-value="updateRuleValues"
                        />
                    </nn-form>
                    <div class="attribute-preview" :data-testid="`${testPrefix}-attribute-preview`">
                        <div class="preview-heading">
                            <strong>生成样例</strong>
                            <span>
                                {{ hasRandomGeneration ? '随机范围样例，实际生成时独立取值' : '前 3 条路由的节点值' }}
                            </span>
                        </div>
                        <div class="preview-values" :class="{ 'community-preview': selectedCatalog.entryFormats }">
                            <div v-for="(sample, index) in previewValues" :key="index" class="preview-value">
                                <span>路由 {{ index + 1 }}</span>
                                <code>{{ sample.value }}</code>
                                <span v-for="label in sample.labels" :key="label">{{ label }}</span>
                            </div>
                        </div>
                    </div>
                    <table v-if="selectedCatalog.entryFormats" class="community-formats">
                        <caption>
                            {{ selectedRule.type === 'communities' ? '标准团体输入格式' : '扩展团体输入格式' }}
                        </caption>
                        <thead>
                            <tr>
                                <th scope="col">类型</th>
                                <th scope="col">写法</th>
                                <th scope="col">示例</th>
                            </tr>
                        </thead>
                        <tbody>
                            <tr v-for="format in selectedCatalog.entryFormats" :key="format.syntax">
                                <th scope="row">{{ format.label }}</th>
                                <td>
                                    <code>{{ format.syntax }}</code>
                                    <small>{{ format.help }}</small>
                                </td>
                                <td>
                                    <code v-for="example in format.examples" :key="example">{{ example }}</code>
                                </td>
                            </tr>
                        </tbody>
                    </table>
                </template>
            </div>
            <div v-if="hasNodeEditor" class="node-editor-footer">
                <div class="route-range-preview" :data-testid="`${testPrefix}-route-range-preview`">
                    <span>{{ nlriPreview.range }}</span>
                    <strong>{{ routeCount.toLocaleString('zh-CN') }} 条路由</strong>
                </div>
            </div>
        </section>
        <BgpNlriPreview
            v-if="activeGroup"
            v-model:collapsed="previewCollapsed"
            class="route-preview-panel"
            :preview="nlriPreview"
            :test-prefix="testPrefix"
        />

        <nn-context-menu
            ref="contextMenuRef"
            v-model:open="contextMenuOpen"
            :width="236"
            :title="contextMenuKind === 'group' ? contextGroup?.name || '路由组' : contextNodeTitle"
            :meta="
                contextMenuKind === 'group'
                    ? contextGroupState
                        ? `已生成 ${contextGroupState.routeCount} 条`
                        : '路由组'
                    : contextGroup?.name
            "
            :hint="contextMenuHint"
            :data-testid="contextMenuTestId"
        >
            <nn-menu v-if="contextMenuKind === 'group'" :selectable="false" @click="handleGroupMenuClick">
                <nn-menu-item key="copy" :disabled="disabled" :data-testid="`${testPrefix}-copy-group-button`">
                    <template #icon><CopyOutlined /></template>
                    复制组
                </nn-menu-item>
                <nn-menu-item
                    key="withdraw"
                    :disabled="disabled || removeGroupDisabled || !contextGroupState"
                    :data-testid="`${testPrefix}-withdraw-group-button`"
                >
                    <template #icon><DeleteOutlined /></template>
                    撤销本组路由
                </nn-menu-item>
                <nn-menu-item
                    v-if="exportEnabled"
                    key="export"
                    :disabled="disabled || removeGroupDisabled || !contextGroupState"
                    :data-testid="`${testPrefix}-export-group-button`"
                >
                    导出 MRT
                </nn-menu-item>
                <nn-menu-item
                    key="remove"
                    :disabled="disabled || removeGroupDisabled || groups.length <= 1"
                    :data-testid="`${testPrefix}-remove-group-button`"
                >
                    <template #icon><DeleteOutlined /></template>
                    移除组
                </nn-menu-item>
                <nn-menu-divider />
                <nn-menu-item
                    key="refresh"
                    :disabled="disabled"
                    :data-testid="`${testPrefix}-refresh-group-state-button`"
                >
                    刷新生成状态
                </nn-menu-item>
            </nn-menu>
            <nn-menu
                v-else
                :key="`${contextGroupId}:${contextNodeKind}:${contextRuleId}`"
                :items="nodeMenuItems"
                :selectable="false"
                submenu-mode="popup"
                @click="handleNodeMenuClick"
            />
        </nn-context-menu>
    </div>
</template>

<script setup>
    import { computed, h, nextTick, onActivated, onDeactivated, ref, shallowRef, watch } from 'vue';
    import { CopyOutlined, DeleteOutlined, PlusOutlined } from 'netnexus-ui/icons';
    import { needsRouteAnalysisWorker, runRouteAnalysis } from '../view/bgp/bgpRouteAnalysisClient';
    import RouteSchemaForm from './RouteSchemaForm.vue';
    import BgpAsPathEditor from './BgpAsPathEditor.vue';
    import BgpNlriEditor from './BgpNlriEditor.vue';
    import BgpNlriPreview from './BgpNlriPreview.vue';
    import BgpSrPolicyNodeEditor from './BgpSrPolicyNodeEditor.vue';
    import { normalizeEvpnRouteTypeChange } from '../view/bgp/bgpVpnEvpnSchema';
    import { isLinkStateRoute, normalizeLinkStateChange } from '../view/bgp/bgpLinkStateSchema';
    import { BGP_ADDR_FAMILY, isSrPolicyFamily } from '../const/bgpConst';
    import {
        getRouteEditorSections,
        getSrPolicyTree,
        describeRouteNlri,
        getRouteProfile,
        getRouteEditorConfig,
        normalizeQpRouteIpChange
    } from '../view/bgp/bgpRouteWorkspace';
    import {
        ATTRIBUTE_CATALOG,
        ATTRIBUTE_MODES,
        WELL_KNOWN_COMMUNITY_OPTIONS,
        communityEditorValues,
        getRouteTreeRules,
        getRuleSection,
        getRuleEditorSection,
        isAttributeRuleRequired,
        isRouteRuleVisible,
        getGeneratedRouteCount,
        getRuleModeLabel,
        getRuleModeHelp,
        normalizeRouteRuleSections,
        createAttributeRule,
        getAttributeRuleFields,
        describeAttributeRule,
        previewAttributeRule,
        previewCommunityLabels
    } from '../view/bgp/bgpAttributeRules';

    const props = defineProps({
        profileKey: { type: String, default: 'ipv4' },
        testPrefix: { type: String, default: 'bgp-ipv4' },
        groups: { type: Array, required: true },
        activeGroupId: { type: String, required: true },
        disabled: { type: Boolean, default: false },
        removeGroupDisabled: { type: Boolean, default: false },
        exportEnabled: { type: Boolean, default: false },
        generationStates: { type: Array, default: () => [] },
        generationStateError: { type: String, default: '' },
        errors: { type: Object, default: () => ({}) }
    });
    const emit = defineEmits([
        'update:groups',
        'update:activeGroupId',
        'add-group',
        'copy-group',
        'remove-group',
        'withdraw-group',
        'export-group',
        'refresh-group-state'
    ]);
    const contextMenuRef = ref(null);
    const contextMenuOpen = ref(false);
    const contextGroupId = ref(null);
    const contextMenuKind = ref('group');
    const contextNodeKind = ref('group');
    const contextNodeTitle = ref('');
    const contextRuleId = ref(null);
    let contextMenuRequest = 0;
    const contextGroup = computed(() => props.groups.find(group => group.id === contextGroupId.value));
    const contextGroupState = computed(() =>
        props.generationStates.find(state => state.groupId === contextGroupId.value && Number(state.routeCount) > 0)
    );
    const contextRule = computed(
        () =>
            contextGroup.value &&
            visibleRouteRules(contextGroup.value.config).find(rule => rule.id === contextRuleId.value)
    );
    const contextMenuTestId = computed(
        () =>
            `${props.testPrefix}-${contextMenuKind.value === 'attributes' ? 'attribute' : contextMenuKind.value}-context-menu`
    );
    const contextMenuHint = computed(() =>
        contextMenuKind.value === 'group'
            ? props.generationStateError ||
              (props.removeGroupDisabled
                  ? '请启动 BGP 后刷新生成状态，再撤销或移除组。'
                  : '撤销按实际生成记录执行，配置会保留。')
            : ''
    );
    const isSrPolicy = computed(() => isSrPolicyFamily(getRouteProfile(props.profileKey).addressFamily));
    const selectedNode = ref({ kind: isSrPolicy.value ? 'group' : 'nlri' });
    const previewCollapsed = ref(false);
    const expandedKeys = ref([]);
    const fieldDrafts = ref({});
    const catalogFor = type =>
        ATTRIBUTE_CATALOG.find(entry => entry.type === type) || { type, label: type, modes: ['fixed'] };
    const isRequiredRule = (rule, config) => isAttributeRuleRequired(rule, config);
    const visibleRouteRules = config => getRouteTreeRules(config).filter(rule => isRouteRuleVisible(rule, config));
    const activeGroup = computed(() => props.groups.find(group => group.id === props.activeGroupId) || props.groups[0]);
    const basicConfig = computed(() => getRouteEditorConfig(activeGroup.value.config));
    const treeRules = computed(() => visibleRouteRules(activeGroup.value.config));
    const inlineRules = computed(() =>
        treeRules.value.filter(rule => getRuleEditorSection(rule, activeGroup.value.config) === 'nlri')
    );
    const availableNlriRules = computed(() =>
        ATTRIBUTE_CATALOG.filter(
            entry =>
                getRuleEditorSection(entry, activeGroup.value.config) === 'nlri' && canAddRule(entry, activeGroup.value)
        )
    );
    const selectedRule = computed(() => treeRules.value.find(rule => rule.id === selectedNode.value.ruleId));
    const tunnelErrors = computed(() =>
        selectedRule.value ? props.errors[`rule:${selectedRule.value.id}`] || {} : props.errors
    );
    const ruleStorageKey = rule => (getRuleSection(rule) === 'nlri' ? 'nlriRules' : 'attributeRules');
    const selectedCatalog = computed(() => catalogFor(selectedRule.value?.type));
    const rulesOfType = (rule, config) => visibleRouteRules(config).filter(item => item.type === rule.type);
    const ruleDisplayLabel = (rule, config) => {
        const siblings = rulesOfType(rule, config);
        const label = catalogFor(rule.type).label;
        return siblings.length > 1 ? `${label} #${siblings.findIndex(item => item.id === rule.id) + 1}` : label;
    };
    const editorHeading = computed(() => {
        if (selectedNode.value.kind === 'group')
            return { title: '路由组', description: '每个路由组可独立生成和撤销路由。' };
        if (selectedNode.value.kind === 'nlri')
            return { title: 'NLRI', description: 'Count 决定本组生成的路由总数，预览显示前 6 条。' };
        if (selectedRule.value)
            return {
                title: ruleDisplayLabel(selectedRule.value, activeGroup.value.config),
                description: selectedCatalog.value.description
            };
        return null;
    });
    const editorSections = computed(() => getRouteEditorSections(activeGroup.value.config, props.profileKey));
    const basicErrors = computed(() => {
        const error = nlriPreview.value?.error;
        return error ? { ...props.errors, [error.field]: error.message } : props.errors;
    });
    const nodeEditor = ref(null);
    const basicSections = computed(() => {
        const { kind, fieldKey } = selectedNode.value;
        if (kind === 'field') {
            const fields = editorSections.value
                .flatMap(section => section.childFields)
                .filter(field => (field.groupKey || field.key) === fieldKey);
            return fields.length ? [{ id: fieldKey, fields }] : [];
        }
        return editorSections.value.filter(section => section.id === kind && section.fields.length);
    });
    const selectedKey = computed(() => {
        const groupId = activeGroup.value?.id;
        const node = selectedNode.value;
        if (node.kind === 'srPolicy') return `${groupId}:srPolicy:${node.policyKey}`;
        if (node.kind === 'field') return `${groupId}:field:${node.fieldKey}`;
        if (node.kind === 'rule') return `${groupId}:rule:${node.ruleId}`;
        return `${groupId}:${node.kind}`;
    });
    const ruleTreeNode = (rule, group) => ({
        key: `${group.id}:rule:${rule.id}`,
        kind: 'rule',
        groupId: group.id,
        ruleId: rule.id,
        ruleSection: getRuleEditorSection(rule, group.config),
        title: ruleDisplayLabel(rule, group.config),
        instance: rulesOfType(rule, group.config).findIndex(item => item.id === rule.id) + 1,
        badge: getRuleModeLabel(rule),
        summary: describeAttributeRule(rule),
        testId: `${props.testPrefix}-tree-attribute-${rule.type}`
    });
    const treeData = computed(() =>
        props.groups.map(group => {
            const rules = visibleRouteRules(group.config);
            const policy = isSrPolicy.value ? getSrPolicyTree(group, props.testPrefix) : {};
            const sections = getRouteEditorSections(group.config, props.profileKey);
            const branches = sections.map(({ id, title, childFields, editor }) => {
                const sectionRules = rules.filter(rule => getRuleEditorSection(rule, group.config) === id);
                const children =
                    id === 'nlri'
                        ? []
                        : [
                              ...childFields
                                  .filter(field => !field.groupKey)
                                  .map(field => ({
                                      key: `${group.id}:field:${field.key}`,
                                      kind: 'field',
                                      fieldKey: field.key,
                                      groupId: group.id,
                                      ruleSection: id,
                                      title: field.treeTitle || field.label,
                                      testId: `${props.testPrefix}-tree-field-${field.key}`
                                  })),
                              ...(policy[id] || []),
                              ...sectionRules.map(rule => ruleTreeNode(rule, group))
                          ];
                return {
                    key: `${group.id}:${id}`,
                    kind: id,
                    editor,
                    groupId: group.id,
                    title,
                    summary: id === 'nlri' ? describeRouteNlri(group.config) : '',
                    testId: `${props.testPrefix}-tree-${id}-${group.id}`,
                    children
                };
            });
            return {
                key: `${group.id}:group`,
                kind: 'group',
                groupId: group.id,
                title: group.name || '未命名路由组',
                badge:
                    props.profileKey === 'ipv4'
                        ? group.config.addressFamily === BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST
                            ? 'Label'
                            : 'UNC'
                        : getRouteProfile(props.profileKey).title,
                summary: props.generationStates.some(state => state.groupId === group.id)
                    ? `已生成 ${props.generationStates.find(state => state.groupId === group.id).routeCount} 条`
                    : '',
                testId: `${props.testPrefix}-tree-group-${group.id}`,
                children: branches
            };
        })
    );
    const findTreePath = (node, key) => {
        if (!node) return [];
        if (node.key === key) return [node];
        for (const child of node.children || []) {
            const path = findTreePath(child, key);
            if (path.length) return [node, ...path];
        }
        return [];
    };
    const selectedPath = computed(() =>
        findTreePath(
            treeData.value.find(node => node.groupId === activeGroup.value?.id),
            selectedKey.value
        )
    );
    const currentNode = computed(() => selectedPath.value[selectedPath.value.length - 1]);
    const hasNodeEditor = computed(
        () => Boolean(currentNode.value?.editor) || ['nlri', 'field', 'rule'].includes(currentNode.value?.kind)
    );
    const emptyPreview = { rows: [], columns: [], count: 0, range: '' };
    const nlriPreview = shallowRef(emptyPreview);
    const pageActive = ref(true);
    onActivated(() => {
        pageActive.value = true;
    });
    onDeactivated(() => {
        pageActive.value = false;
    });
    watch(
        [() => activeGroup.value?.config, pageActive],
        async ([config, active], _previous, onCleanup) => {
            if (!active || !config) return;
            const controller = new AbortController();
            onCleanup(() => controller.abort());
            const request = { operation: 'preview', config };
            try {
                if (needsRouteAnalysisWorker(request)) nlriPreview.value = { ...emptyPreview, pending: true };
                const result = runRouteAnalysis(request, controller.signal);
                const preview = result instanceof Promise ? await result : result;
                if (!controller.signal.aborted) nlriPreview.value = preview;
            } catch (error) {
                if (!controller.signal.aborted)
                    nlriPreview.value = { ...emptyPreview, error: { message: error.message } };
            }
        },
        { immediate: true }
    );
    const breadcrumb = computed(
        () =>
            selectedPath.value
                .slice(1)
                .map(node => node.title)
                .join(' / ') || '路由组'
    );
    const canAddRule = (entry, group) =>
        !!group &&
        isRouteRuleVisible(entry, group.config) &&
        (entry.repeatable || !getRouteTreeRules(group.config).some(rule => rule.type === entry.type));
    const menuLabel = (label, testId) => () => h('span', { 'data-testid': testId }, label);
    const nodeMenuItems = computed(() => {
        const group = contextGroup.value;
        if (!group) return [];
        const entries = ATTRIBUTE_CATALOG.filter(
            entry =>
                getRuleEditorSection(entry, group.config) === contextMenuKind.value &&
                isRouteRuleVisible(entry, group.config)
        );
        const items = [
            {
                key: 'add',
                label: menuLabel(
                    contextMenuKind.value === 'nlri' ? '添加 NLRI 字段' : '增加属性',
                    `${props.testPrefix}-add-attribute-button`
                ),
                icon: () => h(PlusOutlined),
                disabled: props.disabled || !entries.length,
                children: entries.map(entry => ({
                    key: `add:${entry.type}`,
                    label: menuLabel(entry.label, `${props.testPrefix}-add-attribute-${entry.type}`),
                    disabled: props.disabled || !canAddRule(entry, group),
                    title:
                        !entry.repeatable && getRouteTreeRules(group.config).some(rule => rule.type === entry.type)
                            ? '当前组已有此节点'
                            : entry.description
                }))
            }
        ];
        if (contextNodeKind.value === 'rule' && contextRule.value) {
            items.push(
                { type: 'divider' },
                {
                    key: 'remove-node',
                    label: menuLabel('删除节点', `${props.testPrefix}-remove-attribute-button`),
                    icon: () => h(DeleteOutlined),
                    disabled: props.disabled || isRequiredRule(contextRule.value, group.config),
                    title: isRequiredRule(contextRule.value, group.config) ? '必选节点，不能删除' : undefined
                }
            );
        }
        return items;
    });
    const modeOptions = computed(() =>
        ATTRIBUTE_MODES.filter(option => (selectedCatalog.value.modes || []).includes(option.value))
    );
    const ruleFields = computed(() =>
        (selectedRule.value ? getAttributeRuleFields(selectedRule.value, activeGroup.value.config) : [])
            .filter(field => field.key !== 'mode')
            .map(field => ({
                ...field,
                testId:
                    field.testId ||
                    `${props.testPrefix}-attribute-${field.key}-${field.type === 'select' ? 'select' : field.type === 'switch' ? 'switch' : 'input'}`
            }))
    );
    const ruleSections = computed(() => [{ id: 'attributeRule', fields: ruleFields.value }]);
    const ruleEditorValue = computed(() => {
        const model = selectedCatalog.value?.valueCountValidation
            ? communityEditorValues(selectedRule.value)
            : { ...selectedRule.value };
        const ruleKey = `${activeGroup.value.id}:${selectedRule.value?.id}`;
        ruleFields.value
            .filter(field => field.array)
            .forEach(field => {
                model[field.key] =
                    fieldDrafts.value[ruleKey]?.[field.key] ??
                    (Array.isArray(model[field.key]) ? model[field.key].join('\n') : String(model[field.key] || ''));
            });
        return model;
    });
    const ruleErrors = computed(() =>
        Object.fromEntries(ruleFields.value.map(field => [field.key, ruleFieldError(field.key)]))
    );
    const generationModeHelp = computed(() => getRuleModeHelp(selectedRule.value, activeGroup.value.config));
    const hasRandomGeneration = computed(() => {
        const rule = selectedRule.value;
        return Array.isArray(rule?.segments)
            ? rule.segments.some(segment => segment?.mode === 'random')
            : rule?.mode === 'random';
    });
    const previewValues = computed(() =>
        [0, 1, 2].map(index => {
            try {
                const value = previewAttributeRule(selectedRule.value, index, activeGroup.value.config, true);
                const text = Array.isArray(value)
                    ? value.join(' ')
                    : typeof value === 'object'
                      ? JSON.stringify(value)
                      : String(value ?? '—');
                return {
                    value: text,
                    labels: previewCommunityLabels(selectedRule.value.type, text)
                };
            } catch (error) {
                return { value: error.message || '请完善属性配置', labels: [] };
            }
        })
    );
    const routeCount = computed(() => getGeneratedRouteCount(activeGroup.value.config));
    const updateGroupConfig = (groupId, config) => {
        const targetGroup = props.groups.find(group => group.id === groupId);
        if (props.disabled || !targetGroup) return;
        const normalizedConfig = normalizeRouteRuleSections(config);
        emit(
            'update:groups',
            props.groups.map(group => (group.id === groupId ? { ...group, config: normalizedConfig } : group))
        );
    };
    const updateConfig = config => {
        const previous = activeGroup.value.config;
        updateGroupConfig(
            activeGroup.value.id,
            isLinkStateRoute(config)
                ? normalizeLinkStateChange(previous, config)
                : normalizeQpRouteIpChange(previous, normalizeEvpnRouteTypeChange(previous, config))
        );
    };
    const updateGroupName = name => {
        if (props.disabled) return;
        emit(
            'update:groups',
            props.groups.map(group => (group.id === activeGroup.value.id ? { ...group, name } : group))
        );
    };
    const replaceRule = next => {
        const storageKey = ruleStorageKey(next);
        const rules = activeGroup.value.config[storageKey].map(rule => (rule.id === next.id ? next : rule));
        updateConfig({ ...activeGroup.value.config, [storageKey]: rules });
    };
    const updateRuleField = (key, value) => {
        if (!selectedRule.value || props.disabled) return;
        const field = ruleFields.value.find(item => item.key === key);
        if (field?.array) {
            const ruleKey = `${activeGroup.value.id}:${selectedRule.value.id}`;
            fieldDrafts.value = {
                ...fieldDrafts.value,
                [ruleKey]: { ...fieldDrafts.value[ruleKey], [key]: String(value) }
            };
        }
        const parsedValue = field?.array
            ? String(value)
                  .split(/\r?\n/)
                  .map(item => item.trim())
                  .filter(Boolean)
            : value;
        replaceRule({ ...selectedRule.value, [key]: parsedValue });
    };
    const updateRuleValues = model => {
        const changedKey = Object.keys(model).find(key => model[key] !== ruleEditorValue.value[key]);
        if (changedKey) updateRuleField(changedKey, model[changedKey]);
    };
    const appendCommunity = name => {
        if (!name) return;
        const key = selectedRule.value.mode === 'list' ? 'values' : 'value';
        const current = ruleEditorValue.value[key] ?? '';
        updateRuleField(key, `${current}${current && !/\s$/.test(current) ? ' ' : ''}${name}`);
    };
    const ruleFieldError = key => {
        const storageKey = ruleStorageKey(selectedRule.value);
        return (
            props.errors[`${storageKey}.${selectedRule.value?.id}.${key}`] ||
            props.errors[`${storageKey}.${selectedRule.value?.id}`] ||
            props.errors[`rule:${selectedRule.value?.id}`] ||
            ''
        );
    };
    const handleSelect = (_keys, { node }) => {
        if (props.disabled || !node?.groupId) return;
        selectedNode.value = {
            kind: node.kind,
            ruleId: node.ruleId,
            policyKey: node.policyKey,
            fieldKey: node.fieldKey
        };
        emit('update:activeGroupId', node.groupId);
    };
    const closeContextMenu = () => {
        contextMenuRequest += 1;
        contextMenuRef.value?.close({ reason: 'api' });
        contextMenuOpen.value = false;
    };
    const handleTreeRightClick = async ({ event, node }) => {
        event?.preventDefault?.();
        event?.stopPropagation?.();
        if (props.disabled || !node?.groupId) return;
        closeContextMenu();
        handleSelect(null, { node });
        if (node.kind === 'field' || node.kind === 'srPolicy') return;
        const request = ++contextMenuRequest;
        contextGroupId.value = node.groupId;
        contextNodeKind.value = node.kind;
        contextNodeTitle.value = node.title;
        contextRuleId.value = node.ruleId || null;
        contextMenuKind.value = node.ruleSection || node.kind;
        await nextTick();
        // A shorter editor can reset its scroll position; finish that layout before opening the menu.
        await new Promise(resolve => window.requestAnimationFrame(() => window.requestAnimationFrame(resolve)));
        if (request !== contextMenuRequest || props.disabled || !contextGroup.value) return;
        await contextMenuRef.value?.openAt(event);
    };
    const handleGroupMenuClick = ({ key }) => {
        const groupId = contextGroupId.value;
        if (props.disabled || !contextGroup.value || contextMenuKind.value !== 'group') return;
        if (key === 'remove' && (props.removeGroupDisabled || props.groups.length <= 1)) return;
        if (key === 'withdraw' && (props.removeGroupDisabled || !contextGroupState.value)) return;
        if (key === 'export' && (!props.exportEnabled || props.removeGroupDisabled || !contextGroupState.value)) return;
        closeContextMenu();
        const events = {
            copy: 'copy-group',
            remove: 'remove-group',
            withdraw: 'withdraw-group',
            export: 'export-group',
            refresh: 'refresh-group-state'
        };
        if (events[key]) emit(events[key], groupId);
    };
    const selectAttribute = (
        ruleId,
        rule = treeRules.value.find(item => item.id === ruleId),
        groupId = activeGroup.value.id
    ) => {
        const group = props.groups.find(item => item.id === groupId);
        if (props.disabled || !rule || !group || !isRouteRuleVisible(rule, group.config)) return;
        const section = getRuleEditorSection(rule, group.config);
        selectedNode.value = section === 'nlri' ? { kind: 'nlri' } : { kind: 'rule', ruleId };
        emit('update:activeGroupId', groupId);
        const keys = [`${groupId}:group`, `${groupId}:${section}`];
        expandedKeys.value = [...new Set([...expandedKeys.value, ...keys])];
        if (section === 'nlri')
            nextTick(() => nodeEditor.value?.focus(rule.type === 'addPath' ? 'pathId.mode' : `${rule.type}.mode`));
    };
    const addAttribute = (type, groupId) => {
        const group = props.groups.find(item => item.id === groupId);
        const entry = catalogFor(type);
        if (props.disabled || !canAddRule(entry, group)) return;
        const rule = createAttributeRule(type, group.config.addressFamily, group.config);
        const storageKey = ruleStorageKey(rule);
        updateGroupConfig(groupId, {
            ...group.config,
            [storageKey]: [...(group.config[storageKey] || []), rule]
        });
        selectAttribute(rule.id, rule, groupId);
    };
    const removeAttribute = (groupId, ruleId) => {
        const group = props.groups.find(item => item.id === groupId);
        const rule = group && getRouteTreeRules(group.config).find(item => item.id === ruleId);
        if (props.disabled || !rule || isRequiredRule(rule, group.config)) return;
        const section = getRuleEditorSection(rule, group.config);
        const storageKey = ruleStorageKey(rule);
        updateGroupConfig(groupId, {
            ...group.config,
            [storageKey]: group.config[storageKey].filter(item => item.id !== ruleId)
        });
        selectedNode.value = { kind: section, ruleId: null };
        emit('update:activeGroupId', groupId);
    };
    const handleNodeMenuClick = ({ key }) => {
        if (props.disabled || !contextGroup.value || contextMenuKind.value === 'group') return;
        const groupId = contextGroupId.value;
        if (key.startsWith('add:')) {
            const type = key.slice(4);
            const entry = ATTRIBUTE_CATALOG.find(item => item.type === type);
            if (
                !entry ||
                getRuleEditorSection(entry, contextGroup.value.config) !== contextMenuKind.value ||
                !canAddRule(entry, contextGroup.value)
            )
                return;
            closeContextMenu();
            addAttribute(type, groupId);
        } else if (key === 'remove-node' && contextNodeKind.value === 'rule' && contextRule.value) {
            if (isRequiredRule(contextRule.value, contextGroup.value.config)) return;
            const ruleId = contextRuleId.value;
            closeContextMenu();
            removeAttribute(groupId, ruleId);
        }
    };

    watch(
        () => props.groups.map(group => group.id).join('|'),
        (groupIds, previous) => {
            const ids = groupIds.split('|').filter(Boolean);
            const previousIds = previous?.split('|') || [];
            if (previous && !previousIds.includes(props.activeGroupId)) {
                const replacingWorkspace = !ids.some(id => previousIds.includes(id));
                selectedNode.value = { kind: replacingWorkspace && !isSrPolicy.value ? 'nlri' : 'group' };
            }
            const branches = ['group', 'attributes'];
            const keys = ids.flatMap(id => branches.map(branch => `${id}:${branch}`));
            expandedKeys.value = [...new Set([...expandedKeys.value.filter(key => keys.includes(key)), ...keys])];
        },
        { immediate: true }
    );
    watch(treeRules, rules => {
        if (selectedNode.value.ruleId && !rules.some(rule => rule.id === selectedNode.value.ruleId)) {
            selectedNode.value = { kind: 'nlri', ruleId: null };
        }
    });
    watch(selectedPath, path => {
        if (!path.length && ['srPolicy', 'field'].includes(selectedNode.value.kind))
            selectedNode.value = { kind: 'group' };
    });
    watch(
        () => props.disabled,
        disabled => {
            if (disabled) closeContextMenu();
        }
    );
    watch(contextGroup, group => {
        if (!group) closeContextMenu();
    });
    watch(contextRule, rule => {
        if (contextMenuOpen.value && contextNodeKind.value === 'rule' && !rule) closeContextMenu();
    });
    onDeactivated(closeContextMenu);
    const selectFieldError = async field => {
        if (!field) return;
        if (field.startsWith('rule:')) {
            selectAttribute(field.slice(5));
            if (selectedRule.value?.type === 'srPolicy') {
                await nextTick();
                nodeEditor.value?.focus(Object.keys(tunnelErrors.value)[0]);
            }
            return;
        }
        const patternField = /^(?:srPolicyPatterns|nlriPatterns)\.([^.]+)/.exec(field)?.[1];
        if (
            patternField ||
            inlineRules.value.some(rule => (rule.type === 'addPath' ? 'pathId' : rule.type) === field)
        ) {
            selectedNode.value = { kind: 'nlri' };
            await nextTick();
            nodeEditor.value?.focus(field);
            return;
        }
        const fieldKey = field;
        const section = editorSections.value.find(section =>
            [...section.fields, ...section.childFields].some(entry => entry.key === fieldKey)
        );
        if (section) {
            const child = section.childFields.find(entry => entry.key === fieldKey);
            selectedNode.value = child ? { kind: 'field', fieldKey: child.groupKey || fieldKey } : { kind: section.id };
        } else if (isSrPolicy.value) {
            selectedNode.value = { kind: 'srPolicy', policyKey: 'tunnel' };
        } else return;
        const groupId = activeGroup.value.id;
        expandedKeys.value = [
            ...new Set([...expandedKeys.value, `${groupId}:group`, `${groupId}:${section?.id || 'attributes'}`])
        ];
        await nextTick();
        nodeEditor.value?.focus(field);
    };
    defineExpose({ selectAttribute, selectFieldError });
</script>

<style scoped>
    .bgp-route-tree-workspace {
        --route-tree-width: 330px;
        display: grid;
        grid-template-rows: minmax(0, 1fr);
        min-height: 0;
        min-width: 0;
        height: min(560px, calc(100vh - 350px));
        --preview-width: minmax(0, 1fr);
        grid-template-columns: var(--route-tree-width) minmax(0, 1.1fr) var(--preview-width);
        grid-template-areas: 'tree editor preview';
    }
    .bgp-route-tree-workspace.preview-collapsed {
        --preview-width: 36px;
    }
    .bgp-route-tree-workspace > .route-tree-panel {
        grid-area: tree;
    }
    .bgp-route-tree-workspace > .route-node-editor {
        grid-area: editor;
    }
    .route-preview-panel {
        grid-area: preview;
    }
    .route-tree-panel {
        display: flex;
        flex-direction: column;
        min-width: 0;
        min-height: 0;
        border-right: 1px solid var(--nn-color-border-light);
        background: var(--nn-color-bg-muted);
    }
    .tree-panel-heading {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 9px 12px;
        gap: 8px;
        border-bottom: 1px solid var(--nn-color-border-light);
        font-size: 12px;
    }
    .tree-panel-heading strong {
        color: var(--nn-color-text-strong);
    }
    .tree-panel-hint {
        margin-left: auto;
        color: var(--nn-color-text-secondary);
        font-size: 10px;
        white-space: nowrap;
    }
    .route-tree-scroll {
        flex: 1;
        padding: 8px 6px;
        min-height: 0;
        overflow: auto;
    }
    .route-tree-scroll :deep(.nn-tree-title) {
        flex: 1;
        min-width: 0;
    }
    .route-tree-title {
        display: flex;
        align-items: center;
        gap: 6px;
        min-width: 0;
        width: 100%;
        font-size: 12px;
    }
    .tree-node-name {
        flex: 0 0 auto;
        color: var(--nn-color-text);
    }
    .is-group .tree-node-name {
        font-weight: 600;
    }
    .tree-node-badge {
        flex: 0 0 auto;
        color: var(--nn-color-text-info);
        background: var(--nn-color-bg-selected);
        border-radius: 3px;
        padding: 0 4px;
        font-size: 10px;
        line-height: 18px;
    }
    .tree-node-summary {
        flex: 1 1 0;
        width: 0;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        color: var(--nn-color-text-secondary);
        font-size: 10px;
    }
    .route-node-editor {
        min-width: 0;
        min-height: 0;
        overflow: hidden;
        display: flex;
        flex-direction: column;
    }
    .route-node-scroll {
        flex: 1;
        min-height: 0;
        overflow: auto;
        padding: 0 16px 12px;
    }
    .node-editor-topbar {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: 8px 16px;
        flex-shrink: 0;
        padding: 10px 16px;
        border-bottom: 1px solid var(--nn-color-border-light);
    }
    .node-editor-breadcrumb {
        display: flex;
        align-items: center;
        gap: 7px;
        min-width: 0;
        font-size: 12px;
        color: var(--nn-color-text-secondary);
    }
    .node-editor-breadcrumb > span:first-child {
        max-width: 170px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .node-editor-breadcrumb strong {
        color: var(--nn-color-text-strong);
        font-weight: 600;
    }
    .breadcrumb-separator {
        color: var(--nn-color-border);
    }
    .node-editor-heading {
        margin-bottom: 12px;
    }
    h3 {
        margin: 0;
        color: var(--nn-color-text-strong);
        font-size: 14px;
        font-weight: 600;
        line-height: 22px;
    }
    p {
        margin: 3px 0 0;
        color: var(--nn-color-text-secondary);
        font-size: 12px;
        line-height: 18px;
    }
    .attribute-rule-form :deep(.nn-form-item) {
        margin-bottom: 10px;
    }
    .attribute-rule-form :deep(.nn-form-item-label) {
        padding-bottom: 4px;
        font-size: 12px;
    }
    .attribute-rule-form :deep(.nn-input) {
        height: 28px;
        font-size: 12px;
    }
    .attribute-rule-form :deep(.nn-select) {
        min-height: 28px;
    }
    .generation-fields {
        display: flex;
        flex-wrap: wrap;
        column-gap: 12px;
    }
    .community-picker {
        flex: 1 1 200px;
        min-width: 0;
    }
    .mode-field {
        max-width: 540px;
        min-width: 0;
    }
    .mode-field :deep(.nn-select) {
        width: 190px;
    }
    .generation-mode-help {
        margin-top: 5px;
        color: var(--nn-color-text-secondary);
        font-size: 11px;
    }
    .community-formats {
        width: 100%;
        margin: 10px 0;
        table-layout: fixed;
        border-collapse: collapse;
        font-size: 12px;
        line-height: 1.45;
    }
    .community-formats caption,
    .community-formats th,
    .community-formats td {
        text-align: left;
        vertical-align: top;
        padding: 4px 6px;
    }
    .community-formats caption {
        font-weight: 600;
        caption-side: top;
    }
    .community-formats th:first-child {
        width: 21%;
    }
    .community-formats thead {
        background: var(--nn-color-bg-muted);
    }
    .community-formats tbody tr {
        border-bottom: 1px solid var(--nn-color-border-light);
    }
    .community-formats th {
        font-weight: 500;
    }
    .community-formats code,
    .community-formats small {
        display: block;
        overflow-wrap: anywhere;
    }
    .community-formats small {
        font-size: 11px;
        color: var(--nn-color-text-secondary);
    }
    .attribute-rule-fields {
        display: grid;
        grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr));
        gap: 0 14px;
    }
    .wide-field {
        grid-column: 1 / -1;
    }
    .attribute-rule-fields :deep(.nn-form-item-extra),
    .attribute-rule-fields :deep(.nn-form-item-explain) {
        font-size: 11px;
        line-height: 16px;
    }
    .attribute-preview {
        padding: 10px 12px;
        margin-top: 2px;
        border: 1px solid var(--nn-color-border-light);
        border-radius: 6px;
        background: var(--nn-color-bg-muted);
    }
    .preview-heading {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: 5px;
        font-size: 11px;
        color: var(--nn-color-text-secondary);
    }
    .preview-heading strong {
        color: var(--nn-color-text);
        font-size: 12px;
    }
    .preview-values {
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: 8px;
        margin-top: 8px;
    }
    .preview-value {
        display: flex;
        flex-direction: column;
        gap: 3px;
        min-width: 0;
    }
    .preview-value > span {
        color: var(--nn-color-text-secondary);
        font-size: 10px;
    }
    .preview-value code {
        color: var(--nn-color-text-strong);
        font-size: 12px;
        overflow-wrap: anywhere;
    }
    .community-preview {
        grid-template-columns: 1fr;
    }
    .community-preview .preview-value {
        display: grid;
        grid-template-columns: max-content minmax(0, 1fr);
        column-gap: 8px;
    }
    .community-preview .preview-value > :not(:first-child) {
        grid-column: 2;
    }
    .nlri-heading {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 10px;
        margin-bottom: 10px;
    }
    .nlri-heading > span {
        color: var(--nn-color-text-secondary);
        font-size: 11px;
    }
    .route-name-label {
        display: block;
        color: var(--nn-color-text-secondary);
        font-size: 12px;
        margin-bottom: 4px;
    }
    .route-group-name-input {
        max-width: 260px;
        height: 28px;
        margin-bottom: 8px;
    }
    .nlri-form :deep(.nn-form-item-label) {
        padding-bottom: 3px;
    }
    .node-editor-footer {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: 6px 12px;
        flex-shrink: 0;
        min-height: 40px;
        padding: 8px 16px;
        border-top: 1px solid var(--nn-color-border-light);
        background: var(--nn-color-bg-muted);
    }
    .route-range-preview {
        display: flex;
        flex-wrap: wrap;
        justify-content: flex-end;
        align-items: center;
        gap: 4px 12px;
        color: var(--nn-color-text-secondary);
        font-size: 11px;
    }
    .route-range-preview strong {
        color: var(--nn-color-text);
        font-weight: 600;
    }
    @media (max-width: 1050px) {
        .node-editor-breadcrumb {
            width: 100%;
        }
    }
    @media (max-width: 1000px) {
        .bgp-route-tree-workspace {
            --preview-height: min(35%, 190px);
            grid-template-columns: var(--route-tree-width) minmax(0, 1fr);
            grid-template-rows: minmax(0, 1fr) var(--preview-height);
            grid-template-areas: 'tree editor' 'preview preview';
        }
        .bgp-route-tree-workspace.preview-collapsed {
            --preview-height: 36px;
        }
    }
    @media (max-width: 720px) {
        .bgp-route-tree-workspace {
            grid-template-columns: minmax(0, 1fr);
            --preview-height: min(26%, 150px);
            grid-template-rows: min(25%, 140px) minmax(0, 1fr) var(--preview-height);
            grid-template-areas: 'tree' 'editor' 'preview';
        }
        .route-tree-panel {
            border-right: 0;
            border-bottom: 1px solid var(--nn-color-border-light);
        }
        .route-tree-scroll {
            min-height: 0;
        }
        .preview-values {
            grid-template-columns: 1fr;
        }
    }
</style>
