import { get, element } from './ui.js';

export function startPairedDevices(api) {
  let state, busy = false, expiry = 0, polling = false, dirtyAddress = false;
  const selector = get('project-device');
  const remoteView = window.lyraDashboard?.scope === 'client';
  const clientOption = selector.querySelector('[value="client"]');
  const toggle = get('remote-access-enabled');
  const endpoint = get('remote-access-endpoint');
  const accessError = get('remote-access-error');
  get('paired-devices-panel').hidden = false;
  get('paired-only-settings').hidden = false;
  selector.hidden = false;
  selector.value = remoteView ? 'client' : 'local';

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
    const enabled = Boolean(state?.enabled);
    const online = enabled && state?.client_ready && !state?.blocked;
    toggle.checked = enabled;
    toggle.disabled = busy || !state;
    endpoint.disabled = busy || !state || enabled;
    if (!dirtyAddress || enabled) endpoint.value = state?.endpoint ?? '';
    get('remote-access-state').textContent = enabled ? 'Включено' : 'Выключено';
    get('paired-connection').textContent = !state ? 'Недоступно' : !enabled ? 'Удалённый доступ выключен' : online ? 'Подключено' :
      state.transport === 'authenticating' || state.transport === 'authenticated' ? 'Подключение клиента' : 'Ожидает подключения';
    get('paired-endpoint').textContent = state?.endpoint ?? '—';
    get('paired-detail').textContent = state?.blocked ? 'Доступ заблокирован' :
      state?.paired ? (online ? 'Сопряжено · в сети' : 'Сопряжено · вне сети') : 'Устройство не сопряжено';
    get('paired-pair').disabled = busy || !enabled || state?.paired || state?.blocked;
    get('paired-pair').hidden = Boolean(state?.paired);
    get('paired-revoke').hidden = !state || (!state.paired && !state.blocked && !expiry);
    get('paired-revoke').disabled = busy;
    get('paired-engine').disabled = busy || !state?.paired || state.blocked;
    clientOption.disabled = !remoteView && !online;
    if (!busy) get('paired-engine').checked = Boolean(state?.engine_control);
    if (!enabled || state?.paired || state?.blocked) hide();
    if (expiry) {
      const seconds = Math.max(0, Math.ceil((expiry - Date.now()) / 1000));
      if (!seconds) hide();
      else get('paired-expiry').textContent = 'Осталось ' + Math.floor(seconds/60) + ':' + String(seconds%60).padStart(2,'0');
    }
  }
  async function refresh() {
    if (polling || busy) return;
    polling = true;
    try {
      const next = await api('/local/status');
      if (remoteView && next.dashboard_epoch !== window.lyraDashboard.epoch) {
        location.replace('/');
        return;
      }
      state = next;
      accessError.textContent = next.error ?? '';
    } catch (e) { state = null; error(e.message); }
    finally { polling = false; render(); }
  }
  async function mutate(action, body, done) {
    if (busy) return;
    busy = true; error(); render();
    try { done?.(await api('/local/' + action, body)); }
    catch (e) { error(e.message); }
    finally { busy = false; await refresh(); render(); }
  }
  endpoint.oninput = () => { dirtyAddress = true; };
  toggle.onchange = async () => {
    const enabled = toggle.checked;
    const value = enabled ? endpoint.value.trim() : state?.endpoint;
    if (!value) { error('Укажи IPv4 и порт.'); render(); return; }
    if (!enabled && state?.client_ready && !confirm('Отключить удалённые подключения? Задачи клиента будут остановлены, локальные задачи продолжатся.')) {
      render(); return;
    }
    await mutate('remote-access', { enabled, endpoint: value }, next => {
      dirtyAddress = false; state = next; hide();
    });
  };
  // Windows supplies actual interface suggestions. Manual IPv4 input also
  // works without a tray or on another supported host platform.
  api('/local/launcher').then(result => {
    const addresses = result?.settings?.addresses ?? [];
    get('remote-access-addresses').replaceChildren(...addresses.map(ip => {
      const option = element('option', ip === '127.0.0.1' ? 'Только этот ПК' : ip);
      option.value = ip + ':8789'; return option;
    }));
  }).catch(() => {});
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
  selector.onchange = () => {
    if (selector.value === 'client' && !remoteView && state?.client_ready) location.assign('/client-dashboard');
    else if (selector.value === 'local' && remoteView) location.assign('/');
    else selector.value = remoteView ? 'client' : 'local';
  };
  if (!remoteView) startNetworkDashboard(api);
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
