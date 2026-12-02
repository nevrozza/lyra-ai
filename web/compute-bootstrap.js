// Owner-only view pinned to an enrollment, not a disposable connection.
const nativeFetch = window.fetch.bind(window);
async function status(signal) {
  const response = await nativeFetch('/local/status', { cache: 'no-store', signal });
  if (!response.ok) throw new Error('Устройство недоступно.');
  return response.json();
}
function unavailable(message) {
  const p = document.createElement('p'); p.textContent = message;
  const a = document.createElement('a'); a.href = '/'; a.textContent = 'Открыть локальную Lyra';
  document.body.replaceChildren(p, a);
}
function validDevice(value) { return typeof value === 'string' && /^[a-f0-9]{64}$/.test(value); }
const historyPath = path => path === '/projects' || /^\/projects\/\d+\/sessions\/\d+$/.test(path);

try {
  const url = new URL(location.href);
  let deviceId = url.searchParams.get('device');
  if (!validDevice(deviceId)) {
    const initial = await status();
    deviceId = initial.device_id;
    if (!validDevice(deviceId)) throw new Error('Нет сопряжённого клиента.');
    url.searchParams.set('device', deviceId);
    history.replaceState(null, '', url);
  }

  let epoch, writable = false, readable = true, deviceName = 'Lyra Client';
  const picker = document.getElementById('project-device');
  const banner = document.getElementById('project-device-notice');
  picker.hidden = false;
  picker.value = 'client';
  picker.onchange = () => { if (picker.value === 'local') location.assign('/'); };
  document.querySelector('.identity').setAttribute('title', 'Проекты сопряжённого клиента');

  function showState(label, online) {
    picker.options[1].textContent = deviceName + ' · ' + label;
    banner.hidden = online;
    banner.textContent = readable ? 'Клиент не в сети. Сохранённые чаты доступны для чтения; отправка сообщений отключена.' :
      'Сопряжение изменилось. Выбери другое устройство; эта вкладка не будет переключена на новый клиент автоматически.';
  }
  function offline() {
    epoch = undefined;
    writable = false;
    showState(readable ? 'не в сети' : 'недоступен', false);
  }
  const scope = {
    scope: 'client', device: deviceId,
    get readable() { return readable; },
    get epoch() { return epoch; },
    offline,
    async synchronize(signal, onStatus) {
      const current = await status(signal);
      if (signal?.aborted) throw new DOMException('Aborted', 'AbortError');
      onStatus?.(current);
      readable = current.device_id === deviceId;
      if (readable) deviceName = current.device_name || 'Lyra Client';
      if (!readable || !current.dashboard_epoch) { offline(); return false; }
      if (epoch !== current.dashboard_epoch) {
        epoch = current.dashboard_epoch;
        writable = false;
      }
      return true;
    },
    activate(expected) {
      if (!readable || !epoch || epoch !== expected) return false;
      writable = true;
      showState('в сети', true);
      return true;
    },
  };
  window.lyraDashboard = Object.freeze(scope);
  showState('подключение', false);

  window.fetch = async (input, init) => {
    const request = new Request(input, init);
    const url = new URL(request.url);
    if (url.origin !== location.origin) return nativeFetch(input, init);
    const scoped = url.pathname === '/dashboard/snapshot' ||
      ['/projects', '/sessions', '/commands'].some(path => url.pathname === path || url.pathname.startsWith(path + '/'));
    const read = request.method === 'GET' || request.method === 'HEAD';
    if (!scoped) {
      if (read) return nativeFetch(request);
      return new Response('Глобальные настройки доступны в локальной Lyra', { status: 403 });
    }
    const selectedEpoch = epoch;
    if (!readable) return new Response('Сопряжение изменилось', { status: 403 });
    if (!read && (!selectedEpoch || !writable)) return new Response('Клиент не в сети. История доступна только для чтения.', { status: 403 });
    const headers = new Headers(request.headers);
    const options = { method: request.method, headers, cache: 'no-store', redirect: 'error', signal: request.signal };
    if (!selectedEpoch) {
      if (request.method !== 'GET' || !historyPath(url.pathname)) return new Response('Клиент не в сети', { status: 503 });
      headers.set('X-Lyra-Dashboard-Device', deviceId);
      return nativeFetch('/local/client-history' + url.pathname + url.search, options);
    }
    headers.set('X-Lyra-Dashboard-Epoch', selectedEpoch);
    if (!read) {
      options.body = await request.arrayBuffer();
      // Never replay a mutation on a replacement epoch.
      if (epoch !== selectedEpoch || !writable) return new Response('Соединение изменилось; повтори действие вручную.', { status: 409 });
    }
    return nativeFetch('/client-api' + url.pathname + url.search, options);
  };
  await import('./app.js');
} catch (error) { unavailable(error.message); }
