import { get, element } from './ui.js';

export function startPairedDevices(api) {
  let state, busy = false, expiry = 0, polling = false, dirty = false;
  const toggle = get('remote-access-enabled');
  const address = get('remote-access-endpoint');
  const device = get('project-device');
  const remoteError = get('remote-access-error');
  get('paired-devices-panel').hidden = false;
  get('paired-only-settings').hidden = false;
  device.onchange = () => {
    if (device.value === 'client' && state?.dashboard_epoch) location.assign('/client-dashboard');
    else device.value = 'local';
  };
  function error(message = '') {
    get('paired-error').hidden = !message;
    get('paired-error').textContent = message;
  }
  function hide() {
    expiry = 0;
    get('paired-bundle').value = '';
    get('paired-offer').hidden = true;
  }
  function render() {
    const online = Boolean(state?.dashboard_epoch);
    get('paired-connection').textContent = !state ? 'Недоступно' : !state.enabled ? 'Доступ выключен' : online ? 'Подключено' :
      state.transport === 'authenticating' ? 'Авторизация' : 'Ожидает подключения';
    get('remote-access-state').textContent = state?.enabled ? 'Включён' : state ? 'Выключен' : '—';
    if (state?.error) remoteError.textContent = state.error;
    toggle.disabled = busy || !state || (!state.enabled && !address.value.trim());
    address.disabled = busy || !state || Boolean(state.enabled);
    device.hidden = !online;
    device.value = 'local';
    if (!busy) {
      toggle.checked = Boolean(state?.enabled);
      if ((!dirty || state?.enabled) && state?.endpoint) { address.value = state.endpoint; dirty = false; }
      get('paired-engine').checked = Boolean(state?.engine_control);
      toggle.disabled = !state || (!state.enabled && !address.value.trim());
    }
    get('paired-endpoint').textContent = state?.endpoint ?? '—';
    get('paired-detail').textContent = state?.blocked ? 'Доступ заблокирован' :
      state?.paired ? (online ? 'Сопряжено · в сети' : 'Сопряжено · вне сети') : 'Устройство не сопряжено';
    get('paired-pair').disabled = busy || !state?.enabled || state.paired || state.blocked;
    get('paired-pair').hidden = Boolean(state?.paired);
    get('paired-revoke').hidden = !state || (!state.paired && !state.blocked && !expiry);
    get('paired-revoke').disabled = busy;
    get('paired-engine').disabled = busy || !state?.paired || state.blocked;
    get('client-dashboard-link').hidden = !online;
    if (state?.paired || state?.blocked || !state?.enabled) hide();
    if (expiry) {
      const seconds = Math.max(0, Math.ceil((expiry - Date.now()) / 1000));
      if (!seconds) hide();
      else get('paired-expiry').textContent = 'Осталось ' + Math.floor(seconds/60) + ':' + String(seconds%60).padStart(2,'0');
    }
  }
  async function refresh() {
    if (polling || busy) return;
    polling = true;
    try { state = await api('/local/status'); }
    catch (e) { state = null; remoteError.textContent = e.message; }
    finally { polling = false; render(); }
  }
  async function mutate(action, body, done) {
    if (busy) return;
    busy = true; error(); render();
    try { done?.(await api('/local/' + action, body)); }
    catch (e) { if (action === 'remote-access') remoteError.textContent = e.message; else error(e.message); }
    finally { busy = false; await refresh(); render(); }
  }
  function configure(enabled) {
    if (state?.dashboard_epoch && (!enabled || address.value.trim() !== state.endpoint)
        && !confirm('Отключить текущего клиента? Его активные задачи будут остановлены. Локальная Lyra продолжит работу.')) {
      render(); return;
    }
    remoteError.textContent = '';
    // Disabling always uses the persisted endpoint, even if a stale field
    // value is still visible. The server validates and owns the listener.
    const endpoint = enabled ? address.value.trim() : state?.endpoint;
    mutate('remote-access', { enabled, endpoint }, next => {
      state = next; dirty = false; hide();
    });
  }
  toggle.onchange = () => configure(toggle.checked);
  address.oninput = () => { dirty = true; render(); };
  get('paired-pair').onclick = () => mutate('pair', {}, offer => {
    get('paired-bundle').value = offer.bundle;
    expiry = Date.now() + offer.expires_seconds * 1000;
    get('paired-offer').hidden = false;
  });
  get('paired-revoke').onclick = () => {
    if (confirm('Отозвать сопряжение? Активная работа клиента будет остановлена.')) mutate('revoke', {}, hide);
  };
  get('paired-engine').onchange = event => mutate('engine-control', { enabled: event.target.checked });
  get('paired-hide').onclick = hide;
  get('paired-copy').onclick = async () => {
    try { await navigator.clipboard.writeText(get('paired-bundle').value); }
    catch { get('paired-bundle').select(); error('Скопируй выделенный код вручную.'); }
  };
  startNetworkDashboard(api);
  render(); refresh();
  setInterval(refresh, 1500);
  setInterval(render, 1000);
}

function startNetworkDashboard(api) {
  const toggle = get('network-dashboard-enabled');
  const details = get('network-dashboard-details');
  const link = get('network-dashboard-url');
  const fingerprint = get('network-dashboard-fingerprint');
  const error = get('network-dashboard-error');
  let state, busy = false, reading = false;
  function render() {
    toggle.disabled = busy || !state || !state.available;
    toggle.checked = Boolean(state?.enabled);
    details.hidden = !state?.enabled;
    link.value = state?.url ?? '';
    fingerprint.value = state?.fingerprint ?? '';
    if (!state?.enabled) {
      link.type = 'password';
      get('network-dashboard-reveal').textContent = 'Показать';
    }
    if (state && !state.available) error.textContent = 'Включи удалённые подключения на приватном LAN IPv4 для сетевой панели.';
    else if (state?.available && error.textContent.startsWith('Включи удалённые подключения')) error.textContent = '';
  }
  async function refresh() {
    if (reading || busy) return;
    reading = true;
    try { state = await api('/local/network-dashboard'); }
    catch (e) { state = undefined; error.textContent = e.message; }
    finally { reading = false; render(); }
  }
  toggle.onchange = async () => {
    const enabled = toggle.checked;
    if (enabled && !confirm('Открыть HTTPS-панель для просмотра ресурсов и разрешённых клиентских проектов? Ссылка с ключом даёт доступ к этим данным.')) { render(); return; }
    busy = true; render(); error.textContent = '';
    try { state = await api('/local/network-dashboard', { enabled }); }
    catch (e) { error.textContent = e.message; }
    finally { busy = false; await refresh(); render(); }
  };
  get('network-dashboard-copy').onclick = async () => {
    try { await navigator.clipboard.writeText(link.value); }
    catch { link.type = 'text'; link.select(); error.textContent = 'Скопируй ссылку вручную.'; }
  };
  get('network-dashboard-reveal').onclick = () => {
    link.type = link.type === 'password' ? 'text' : 'password';
    get('network-dashboard-reveal').textContent = link.type === 'password' ? 'Показать' : 'Скрыть';
  };
  get('network-dashboard-cert').onclick = () => {
    if (!state?.certificate_der) return;
    const bytes = Uint8Array.from(atob(state.certificate_der), value => value.charCodeAt(0));
    const url = URL.createObjectURL(new Blob([bytes], {type:'application/pkix-cert'}));
    const a = element('a', '');
    a.href = url; a.download = 'lyra-network-dashboard.cer';
    a.click(); setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  render(); refresh();
  setInterval(refresh, 2000);
}
