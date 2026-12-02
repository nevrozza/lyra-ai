// Same dashboard UI, authenticated owner transport on the Compute origin.
// Authorization never travels in URLs or port-agnostic cookies.
import { startPairedDevices } from './js/paired-devices.js';
const nativeFetch = window.fetch.bind(window);
const fragment = location.hash.slice(1);
if (/^[A-Za-z0-9_-]{43}$/.test(fragment)) {
  sessionStorage.setItem('lyra-owner-token', fragment);
  history.replaceState(null, '', location.pathname + location.search);
}
const token = sessionStorage.getItem('lyra-owner-token');
const panel = document.getElementById('paired-devices-panel');
panel.hidden = false;
document.getElementById('paired-only-settings').hidden = false;
document.getElementById('compute-runtime-note').hidden = false;

async function ownerApi(path, body) {
  if (!token) throw new Error('Открой панель Compute из трея Lyra.');
  const headers = { Authorization: 'Bearer ' + token };
  const options = { headers, cache: 'no-store', redirect: 'error' };
  if (body !== undefined) {
    options.method = 'POST';
    headers['Content-Type'] = 'application/json';
    options.body = JSON.stringify(body);
  }
  const response = await nativeFetch(path, options);
  if (!response.ok) throw new Error(response.status === 401
    ? 'Ссылка владельца устарела. Открой панель Compute из трея.' : await response.text() || 'Ошибка сервера');
  return response.status === 204 ? null : response.json();
}

try {
  let state = await ownerApi('/local/status');
  // During a scope transition no dashboard request may target a catalog.
  while (!state.dashboard_epoch) {
    await new Promise(resolve => setTimeout(resolve, 500));
    state = await ownerApi('/local/status');
  }
  window.lyraDashboard = Object.freeze({ epoch: state.dashboard_epoch, scope: state.dashboard_scope });
  window.fetch = (input, init) => {
    const request = new Request(input, init);
    if (new URL(request.url).origin !== location.origin) return nativeFetch(input, init);
    const headers = new Headers(request.headers);
    headers.set('Authorization', 'Bearer ' + token);
    headers.set('X-Lyra-Dashboard-Epoch', window.lyraDashboard.epoch);
    return nativeFetch(new Request(request, { headers, cache: 'no-store', redirect: 'error' }));
  };
  startPairedDevices(ownerApi, state);
  const log = document.getElementById('compute-log-open');
  const logDialog = document.getElementById('compute-log-dialog');
  document.querySelector('.startup-link').hidden = true;
  log.hidden = false;
  log.onclick = async () => {
    const output = document.getElementById('compute-log-text');
    output.textContent = 'Загрузка…';
    logDialog.showModal();
    try {
      const response = await fetch('/startup-log/text');
      if (!response.ok) throw new Error('Журнал недоступен');
      output.textContent = await response.text();
    } catch (e) { output.textContent = e.message; }
  };
  document.getElementById('compute-log-close').onclick = () => logDialog.close();
  await import('./app.js');
} catch (error) {
  const message = document.getElementById('paired-error');
  message.hidden = false;
  message.textContent = error.message;
  document.getElementById('paired-connection').textContent = 'Недоступно';
}
