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
    const headers = new Headers(request.headers);
    headers.set('X-Lyra-Dashboard-Epoch', window.lyraDashboard.epoch);
    const options = { method: request.method, headers, cache: 'no-store', redirect: 'error', signal: request.signal };
    if (request.method !== 'GET' && request.method !== 'HEAD') options.body = await request.arrayBuffer();
    return nativeFetch('/client-api' + url.pathname + url.search, options);
  };
  const banner = document.createElement('p');
  banner.textContent = 'Проекты подключённого клиента · ';
  const back = document.createElement('a'); back.href = '/'; back.textContent = 'Локальная Lyra';
  banner.append(back); document.body.prepend(banner);
  document.getElementById('compute-runtime-note').hidden = false;
  await import('./app.js');
  const timer = setInterval(async () => {
    try {
      if ((await status()).dashboard_epoch !== window.lyraDashboard.epoch) {
        clearInterval(timer); location.replace('/');
      }
    } catch { /* A transient status failure must not retarget any request. */ }
  }, 1500);
} catch (error) { unavailable(error.message); }
