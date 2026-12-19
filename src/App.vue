<template>
    <router-view v-if="!session || session.status.value" />

    <!-- 独立服务登录。桌面启动期间继续显示原生启动页。 -->
    <main v-else-if="!session.loading.value" class="signin">
        <form @submit.prevent="signIn">
            <div class="brand">
                <img :src="logo" alt="" />
                NetNexus
            </div>
            <label for="access-code">服务访问码</label>
            <input id="access-code" v-model="code" type="password" autocomplete="off" autofocus required />
            <p v-if="session.loginError.value" class="error" role="alert">{{ session.loginError.value }}</p>
            <nn-button type="primary" html-type="submit" :disabled="!code.trim()">连接服务</nn-button>
            <small>{{ host }}</small>
        </form>
    </main>
</template>

<script setup>
    import { inject, ref } from 'vue';
    import logo from '../electron/assets/logo.png';

    const session = inject('rustSession', null);
    const code = ref('');
    const host = location.host;

    function signIn() {
        const input = code.value.trim();
        code.value = '';
        if (input && !session.loading.value) session.start(input);
    }
</script>

<style scoped>
    .signin {
        height: 100vh;
        display: flex;
        align-items: center;
        justify-content: center;
        color: var(--nn-color-text);
        background: var(--nn-color-bg-layout);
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
    .brand {
        display: flex;
        align-items: center;
        gap: 10px;
        font-size: 16px;
        font-weight: 600;
        color: var(--nn-color-text-strong);
    }
    .brand img {
        width: 28px;
        height: 28px;
    }
    small {
        color: var(--nn-color-text-secondary);
    }
    .error {
        color: var(--nn-color-error);
    }
</style>
