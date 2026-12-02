import { get, element } from './ui.js';

export function startPairedDevices(api, initial) {
  let state = initial, busy = false, expiry = 0, polling = false;
  const selector = get('project-device');
  const inactive = get('inactive-project-catalog');
  const split = document.querySelector('.project-split');
  const sidebarToggle = get('project-sidebar-toggle');
  const scope = window.lyraDashboard.scope;
  selector.hidden = false;
  selector.value = scope;
  const clientOption = selector.querySelector('[value="client"]');
  clientOption.disabled = scope !== 'client' && !state?.paired;
  const localButton = get('activate-local-projects');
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
    const online = state?.transport === 'authenticated' && state?.dashboard_scope === 'client' && !state?.blocked;
    get('paired-connection').textContent = !state ? 'Недоступно' : !state.client_enabled ? 'Клиент приостановлен' : online ? 'Подключено' :
      state.transport === 'authenticating' ? 'Авторизация' : 'Ожидает подключения';
    get('paired-endpoint').textContent = state?.endpoint ?? '—';
    get('paired-detail').textContent = state?.blocked ? 'Доступ заблокирован' :
      state?.paired ? (online ? 'Сопряжено · в сети' : 'Сопряжено · вне сети') : 'Устройство не сопряжено';
    get('paired-pair').disabled = busy || !state || state.paired || state.blocked;
    get('paired-pair').hidden = Boolean(state?.paired);
    get('paired-revoke').hidden = !state || (!state.paired && !state.blocked && !expiry);
    get('paired-revoke').disabled = busy;
    get('paired-enabled').disabled = busy || !state;
    get('paired-engine').disabled = busy || !state?.paired || state.blocked;
    localButton.disabled = busy || !state || !state.client_enabled;
    clientOption.disabled = scope !== 'client' && (!state?.paired || busy);
    if (!busy) {
      get('paired-engine').checked = Boolean(state?.engine_control);
      get('paired-enabled').checked = Boolean(state?.client_enabled);
    }
    if (state?.paired || state?.blocked) hide();
    if (expiry) {
      const seconds = Math.max(0, Math.ceil((expiry - Date.now()) / 1000));
      if (!seconds) hide();
      else get('paired-expiry').textContent = 'Осталось ' + Math.floor(seconds/60) + ':' + String(seconds%60).padStart(2,'0');
    }
  }
  async function refresh() {
    if (polling) return;
    polling = true;
    try {
      const next = await api('/local/status');
      if (next.dashboard_epoch && next.dashboard_epoch !== window.lyraDashboard.epoch) {
        // A new execution scope requires a new page and state. No stale
        // project/session IDs or request bodies are replayed.
        location.reload();
        return;
      }
      state = next;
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
  get('paired-pair').onclick = () => mutate('pair', {}, offer => {
    get('paired-bundle').value = offer.bundle;
    expiry = Date.now() + offer.expires_seconds * 1000;
    get('paired-offer').hidden = false;
  });
  get('paired-revoke').onclick = () => {
    if (confirm('Отозвать сопряжение? Активная работа клиента будет остановлена.')) mutate('revoke', {}, hide);
  };
  get('paired-engine').onchange = event => mutate('engine-control', { enabled: event.target.checked });
  get('paired-enabled').onchange = event => mutate('client-enabled', { enabled: event.target.checked });
  localButton.onclick = async () => {
    const message = get('project-device-error');
    message.hidden = true;
    if (busy) return;
    busy = true; render();
    try { await api('/local/client-enabled', { enabled: false }); }
    catch (e) { message.textContent = e.message; message.hidden = false; }
    finally { busy = false; await refresh(); render(); }
  };
  get('paired-hide').onclick = hide;
  get('paired-copy').onclick = async () => {
    try { await navigator.clipboard.writeText(get('paired-bundle').value); }
    catch { get('paired-bundle').select(); error('Скопируй выделенный код вручную.'); }
  };
  selector.onchange = async () => {
    if (scope === 'local' && selector.value === 'client') {
      selector.value = 'local';
      await mutate('client-enabled', { enabled: true });
      return;
    }
    const preview = scope === 'client' && selector.value === 'local';
    inactive.hidden = !preview;
    split.hidden = preview;
    sidebarToggle.hidden = preview;
    if (!preview) return;
    const list = get('inactive-project-list');
    list.replaceChildren(element('li', 'Загрузка…'));
    try {
      const response = await fetch('/dashboard/local-projects');
      if (!response.ok) throw new Error('Не удалось получить локальные проекты.');
      const catalog = await response.json();
      if (selector.value !== 'local') return;
      list.replaceChildren(...(catalog.projects?.length ? catalog.projects.map(project =>
        element('li', project.name + ' · чатов: ' + project.sessions.length + (project.archived ? ' · архив' : '')))
        : [element('li', 'Нет локальных проектов')]));
    } catch (e) { list.replaceChildren(element('li', e.message)); }
  };
  startNetworkDashboard(api);
  render();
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
    if (state && !state.available) error.textContent = 'Для сетевой панели выбери приватный LAN IPv4 вместо loopback.';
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
