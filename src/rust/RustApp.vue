<template>
    <main v-if="!status" class="signin">
        <form @submit.prevent="signIn">
            <div class="brand">
                <img :src="logo" alt="" />
                NetNexus
            </div>
            <p v-if="loading" role="status">正在连接服务…</p>
            <template v-else>
                <label for="access-code">服务访问码</label>
                <input id="access-code" v-model="code" type="password" autocomplete="off" autofocus required />
                <p v-if="loginError" class="error" role="alert">{{ loginError }}</p>
                <nn-button type="primary" html-type="submit" :disabled="!code.trim()">连接服务</nn-button>
                <small>{{ host }}</small>
            </template>
        </form>
    </main>
    <div v-else class="workspace">
        <aside v-if="!monitor" aria-label="主导航">
            <div class="brand">
                <img :src="logo" alt="" />
                NetNexus
            </div>
            <nav>
                <router-link to="/syslog/syslog-config">
                    <FileTextOutlined />
                    Syslog
                </router-link>
                <router-link to="/bmp/sample">
                    <ClusterOutlined />
                    BMP 样例
                </router-link>
            </nav>
            <nav>
                <router-link to="/settings">
                    <SettingOutlined />
                    设置
                </router-link>
                <router-link to="/about">
                    <InfoCircleOutlined />
                    关于
                </router-link>
            </nav>
        </aside>
        <main class="nn-main-container">
            <header>
                <strong>{{ route.name }}</strong>
                <small>{{ status.mode === 'desktop' ? '桌面版' : '服务器' }} · {{ host }}</small>
                <span role="status" :class="{ error: !online }" data-testid="connection-status">
                    {{ online ? '实时连接正常' : '连接中断，正在重连…' }}
                </span>
            </header>
            <div class="content-container">
                <router-view />
            </div>
        </main>
    </div>
</template>

<script setup>
    import { computed, inject, nextTick, onBeforeUnmount, ref, watch } from 'vue';
    import { useRoute } from 'vue-router';
    import { ClusterOutlined, FileTextOutlined, InfoCircleOutlined, SettingOutlined } from 'netnexus-ui/icons';
    import logo from '../../electron/assets/logo.png';
    import { monitorPath } from './session';

    const { status, loading, online, loginError, start, connect, disconnect } = inject('rustSession');
    const code = ref('');
    const host = location.host;
    const route = useRoute();
    const monitor = computed(() => route.path === monitorPath);

    function signIn() {
        const input = code.value.trim();
        code.value = '';
        if (input && !loading.value) start(input);
    }

    watch(
        () => route.name,
        name => {
            document.title = name + ' - NetNexus';
        },
        { immediate: true }
    );

    watch(monitor, () => {
        if (status.value) connect();
    });

    let painted = false;
    watch(status, async info => {
        if (!info || painted) return;
        await nextTick();
        // A hidden WebView may suspend animation frames until the splash has closed.
        const ready = () => {
            if (painted) return;
            painted = true;
            clearTimeout(fallback);
            window.dispatchEvent(new Event('netnexus:ready'));
        };
        const fallback = setTimeout(ready, 500);
        requestAnimationFrame(() => requestAnimationFrame(ready));
    });
    onBeforeUnmount(disconnect);
</script>

<style scoped>
    .signin,
    .workspace {
        height: 100vh;
        display: flex;
        color: var(--nn-color-text);
        background: var(--nn-color-bg-layout);
    }
    .signin {
        align-items: center;
        justify-content: center;
    }
    form {
        display: grid;
        gap: 14px;
        width: min(360px, 90vw);
        padding: 24px;
        border: 1px solid var(--nn-color-border);
        background: var(--nn-color-bg-surface);
    }
    input {
        width: 100%;
        padding: 8px;
        border-radius: 3px;
        color: var(--nn-color-text);
        border: 1px solid var(--nn-color-border);
        background: var(--nn-color-bg-surface);
    }
    aside {
        display: flex;
        flex-direction: column;
        flex: 0 0 158px;
        border-right: 1px solid var(--nn-color-border);
        background: var(--nn-color-bg-muted);
    }
    .brand,
    header,
    nav a {
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 0 14px;
    }
    .brand {
        font-size: 16px;
        font-weight: 600;
        color: var(--nn-color-text-strong);
    }
    .brand img {
        width: 28px;
        height: 28px;
    }
    aside .brand,
    header {
        height: 50px;
        flex-shrink: 0;
        border-bottom: 1px solid var(--nn-color-border);
        background: var(--nn-color-bg-surface);
    }
    nav {
        padding: 8px 6px;
    }
    nav:last-child {
        margin-top: auto;
        border-top: 1px solid var(--nn-color-border);
    }
    nav a {
        min-height: 40px;
        color: var(--nn-color-text-secondary);
        font-size: 14px;
        text-decoration: none;
        border-inline-start: 3px solid transparent;
        border-radius: 2px;
    }
    nav a:hover {
        background: var(--nn-color-bg-hover);
    }
    nav a.router-link-active {
        color: var(--nn-color-text-info);
        background: var(--nn-color-bg-selected);
        border-inline-start-color: currentColor;
    }
    .nn-main-container {
        flex: 1;
        min-width: 0;
    }
    header strong {
        margin-right: auto;
        font-size: 15px;
    }
    small,
    header span {
        font-size: 12px;
        color: var(--nn-color-text-secondary);
    }
    header span {
        color: var(--nn-color-text-success);
    }
    .error {
        color: var(--nn-color-error);
    }
    @media (max-width: 840px) {
        aside {
            flex-basis: 112px;
        }
        nav a,
        .brand {
            padding-inline: 4px;
            gap: 5px;
        }
        .brand {
            font-size: 13px;
        }
        .brand img {
            width: 20px;
            height: 20px;
        }
        header small {
            display: none;
        }
    }
</style>
