// The optional client-project view is on the SAME owner-only loopback
// origin. Local projects/MCP never change scope when a laptop connects.
import { requestJson } from './js/api.js';
const nativeFetch = window.fetch.bind(window);

try {
  const state = await requestJson('/local/status');
  if (!state.client_ready || !state.dashboard_epoch) {
    location.replace('/');
  } else {
    window.lyraDashboard = Object.freeze({ epoch: state.dashboard_epoch, scope: 'client' });
    window.fetch = async (input, init) => {
      const request = new Request(input, init);
      const url = new URL(request.url);
      const path = url.pathname;
      const scoped = path === '/dashboard/snapshot' ||
        ['/projects', '/sessions', '/commands'].some(prefix => path === prefix || path.startsWith(prefix + '/'));
      if (url.origin !== location.origin || !scoped) return nativeFetch(request);
      url.pathname = '/client-api' + path;
      const headers = new Headers(request.headers);
      headers.set('X-Lyra-Dashboard-Epoch', window.lyraDashboard.epoch);
      const body = ['GET', 'HEAD'].includes(request.method) ? undefined : await request.arrayBuffer();
      return nativeFetch(url, { method: request.method, headers, body,
        signal: request.signal, credentials: 'same-origin', cache: 'no-store', redirect: 'error' });
    };
    // This view owns remote projects only. Engine controls, local tools,
    // settings and launcher actions remain in the main dashboard.
    document.getElementById('dashboard-layout').style.display = 'none';
    await import('./app.js');
  }
} catch (error) {
  console.error('Client view unavailable:', error.message);
  location.replace('/');
}
