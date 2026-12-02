import { defineConfig } from 'vite';
import { fileURLToPath } from 'node:url';

// Migration preview only. Bind to loopback and forward only existing read
// endpoints. Never rewrite browser Origin to authorize a mutation.
const target = 'http://127.0.0.1:8787';
export default defineConfig({
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    cors: false,
    fs: { allow: [fileURLToPath(new URL('..', import.meta.url))] },
    proxy: Object.fromEntries(
      ['^/events, '^/projects(?:/|$)', '^/local/status$', '^/local/client-history/', '^/client-api/', '^/lyra.svg$']
        .map(path => [path, { target, changeOrigin: true, bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  build: { target: 'es2022', sourcemap: false },
});
, '^/metrics, '^/projects(?:/|$)', '^/local/status$', '^/local/client-history/', '^/client-api/', '^/lyra.svg$']
        .map(path => [path, { target, changeOrigin: true, bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  build: { target: 'es2022', sourcemap: false },
});
, '^/model/', '^/local/engine-startup, '^/projects(?:/|$)', '^/local/status$', '^/local/client-history/', '^/client-api/', '^/lyra.svg$']
        .map(path => [path, { target, changeOrigin: true, bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  build: { target: 'es2022', sourcemap: false },
});
, '^/projects(?:/|$)', '^/local/status$', '^/local/client-history/', '^/client-api/', '^/lyra.svg$']
        .map(path => [path, { target, changeOrigin: true, bypass: (req: { method?: string }) => req.method === 'GET' ? undefined : false }])
    ),
  },
  build: { target: 'es2022', sourcemap: false },
});
