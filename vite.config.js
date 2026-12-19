import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, transformWithEsbuild } from 'vite';
import vue from '@vitejs/plugin-vue';
import localUiSource from './scripts/local-ui-source.js';

const projectRoot = dirname(fileURLToPath(import.meta.url));
const rustRuntime = process.env.VITE_NETNEXUS_RUNTIME === 'rust';
const { LOCAL_UI_OPTIMIZE_EXCLUDES, createLocalUiAliases, resolveLocalUiRoot } = localUiSource;
const localUiRoot = resolveLocalUiRoot(projectRoot, process.env.NETNEXUS_UI_SOURCE);
const localUiAliases = createLocalUiAliases(localUiRoot);

const bgpSharedHelpers = () => ({
    name: 'bgp-shared-helpers',
    enforce: 'pre',
    transform(code, id) {
        const filename = id.split('?')[0];
        if (
            [
                '/shared/bgpNlriSequence.js',
                '/shared/bgpUnreachability.js',
                '/shared/bgpLs.js',
                '/shared/bgpLsFields.js',
                '/shared/bgpLsPolicy.js',
                '/shared/bgpEvpnSrv6.js',
                '/shared/bgpCommunityRules.js'
            ].some(path => filename.endsWith(path))
        ) {
            // Expose static CommonJS imports to Vite's module graph in both dev and production.
            return code
                .replace(/^const (\w+) = require\(('.*?')\);$/gm, 'import $1 from $2;')
                .replace(/^module\.exports = /m, 'export default ');
        }
        if (
            [
                '/shared/bgpExtendedCommunities.js',
                '/shared/bgpConfederation.js',
                '/shared/bgpAsPath.js',
                '/shared/bgpCommunityParser.js',
                '/shared/bgpNlriPrefix.js',
                '/shared/bgpLsPrefix.js',
                '/shared/bgpMvpnKey.js',
                '/shared/bgpRouteDistinguisher.js',
                '/shared/bgpRouterIdentifiers.js',
                '/shared/bgpAttributeConditions.js',
                '/shared/bgpSrPolicy.js',
                '/shared/logSettings.js'
            ].some(path => filename.endsWith(path))
        ) {
            return transformWithEsbuild(code, id, { format: 'esm', loader: 'js' });
        }
    }
});

// Vite配置文档: https://vitejs.dev/config/
export default defineConfig({
    root: rustRuntime ? `${projectRoot}/src/rust` : projectRoot,
    plugins: [vue(), bgpSharedHelpers()],
    worker: { plugins: [bgpSharedHelpers()] },
    base: './', // 必须设置为相对路径
    resolve: {
        alias: localUiAliases,
        dedupe: ['vue', '@lucide/vue']
    },
    ...(localUiRoot
        ? {
              optimizeDeps: {
                  exclude: [...LOCAL_UI_OPTIMIZE_EXCLUDES]
              }
          }
        : {}),
    build: {
        ...(rustRuntime ? { outDir: `${projectRoot}/dist-rust`, emptyOutDir: true } : {}),
        chunkSizeWarningLimit: 1000,
        rollupOptions: {
            output: {
                manualChunks(id) {
                    if (!id.includes('node_modules')) {
                        return undefined;
                    }
                    if (id.includes('/node_modules/@vue/') || id.includes('/node_modules/vue')) {
                        return 'vue-vendor';
                    }
                    if (id.includes('/node_modules/@lucide/vue')) {
                        return 'lucide-icons';
                    }
                    return 'vendor';
                }
            }
        }
    },
    server: {
        host: '127.0.0.1',
        port: 3000,
        strictPort: true,
        ...(localUiRoot
            ? {
                  fs: {
                      allow: [projectRoot, localUiRoot]
                  }
              }
            : {})
    }
});
