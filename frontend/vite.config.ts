import { defineConfig } from 'vite';
import { fileURLToPath } from 'node:url';

// Read-only migration preview. Do not rewrite Origin or forward mutations.
export default defineConfig({
  server: {
    host: '127.0.0.1', port: 5173, strictPort: true, cors: false,
    fs: { allow: [fileURLToPath(new URL('..', import.meta.url))] },
    proxy: Object.fromEntries(
      ['^/events$', '^/metrics$', '^/ram$', '^/model(?:/|$)', '^/projects(?:/|$)', '^/skills(?:/|$)', '^/commands$', '^/sessions(?:\\?|$)', '^/settings/mcp-servers$', '^/local/engine-startup$', '^/local/status '^/local/launcher$', '^/local/network-dashboard$', '^/devices/runtime(?:/|$)', '^/lyra.svg$']
        .map(path => [path, { target: 'http://127.0.0.1:8787', changeOrigin: true,
          bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  base: '/',
  build: { target: 'es2022', assetsDir: 'ui-assets', sourcemap: false, rollupOptions: { input: {
    dashboard: fileURLToPath(new URL('./index.html', import.meta.url)),
    client: fileURLToPath(new URL('./client.html', import.meta.url)),
  } } },
});
, '^/local/client-view '^/local/launcher$', '^/local/network-dashboard$', '^/devices/runtime(?:/|$)', '^/lyra.svg$']
        .map(path => [path, { target: 'http://127.0.0.1:8787', changeOrigin: true,
          bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  base: '/',
  build: { target: 'es2022', assetsDir: 'ui-assets', sourcemap: false, rollupOptions: { input: {
    dashboard: fileURLToPath(new URL('./index.html', import.meta.url)),
    client: fileURLToPath(new URL('./client.html', import.meta.url)),
  } } },
});
, '^/local/launcher$', '^/local/network-dashboard$', '^/devices/runtime(?:/|$)', '^/lyra.svg$']
        .map(path => [path, { target: 'http://127.0.0.1:8787', changeOrigin: true,
          bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  base: '/',
  build: { target: 'es2022', assetsDir: 'ui-assets', sourcemap: false, rollupOptions: { input: {
    dashboard: fileURLToPath(new URL('./index.html', import.meta.url)),
    client: fileURLToPath(new URL('./client.html', import.meta.url)),
  } } },
});
