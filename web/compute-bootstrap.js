// Explicit owner-only tab for the current client epoch. Never retarget local requests.
const nativeFetch = window.fetch.bind(window);
async function status() {
  const response = await nativeFetch('/local/status', { cache: 'no-store' });
  if (!response.ok) throw new Error('Устройство недоступно.');
  return response.json();
}
function unavailable(message) {
  const p = document.createElement('p'); p.textContent = message;
  const a = document.createElement('a'); a.href = '/'; a.textContent = 'Открыть локальную Lyra';
  document.body.replaceChildren(p, a);
}
try {
  const state = await status();
  if (!state.dashboard_epoch) throw new Error('Нет подключённого клиента.');
  window.lyraDashboard = Object.freeze({ epoch: state.dashboard_epoch, scope: 'client' });
  window.fetch = async (input, init) => {
    const request = new Request(input, init);
    const url = new URL(request.url);
    if (url.origin !== location.origin) return nativeFetch(input, init);
    // Shared engine/model data remains readable through the ordinary owner
    // endpoints. Project, session and command traffic stays in this epoch.
    const scoped = url.pathname === '/dashboard/snapshot' ||
      ['/projects', '/sessions', '/commands'].some(path => url.pathname === path || url.pathname.startsWith(path + '/'));
    if (!scoped) {
      if (request.method === 'GET' || request.method === 'HEAD') return nativeFetch(request);
      return new Response('Глобальные настройки доступны в локальной Lyra', { status: 403 });
    }
    const headers = new Headers(request.headers);
    headers.set('X-Lyra-Dashboard-Epoch', window.lyraDashboard.epoch);
    const options = { method: request.method, headers, cache: 'no-store', redirect: 'error', signal: request.signal };
    if (request.method !== 'GET' && request.method !== 'HEAD') options.body = await request.arrayBuffer();
    return nativeFetch('/client-api' + url.pathname + url.search, options);
  };
  const device = document.getElementById('project-device');
  device.hidden = false;
  device.value = 'client';
  device.onchange = () => { if (device.value === 'local') location.assign('/'); };
  document.querySelector('.identity').setAttribute('title', 'Проекты подключённого клиента');
  await import('./app.js');
  const timer = setInterval(async () => {
    try {
      if ((await status()).dashboard_epoch !== window.lyraDashboard.epoch) {
        clearInterval(timer); location.replace('/');
      }
    } catch { /* A transient status failure must not retarget any request. */ }
  }, 1500);
} catch (error) { unavailable(error.message); }
