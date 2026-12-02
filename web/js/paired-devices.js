import { get } from './ui.js';

function setStatus(node, label, kind = 'offline') {
  if (node.textContent !== label) node.textContent = label;
  node.dataset.state = kind;
}

function feedback(node, message = '') {
  if (node.textContent !== message) node.textContent = message;
  node.hidden = !message;
}

export function startPairedDevices(api, onStatus = () => {}) {
  let state, busy = false, reading, revision = 0;
  let offer, offerSource, offerVisible = true, accessError = '', clientError = '';
  const toggle = get('remote-access-enabled');
  const address = get('remote-access-endpoint');
  const addressMode = get('remote-address-mode');
  const addressInterface = get('remote-address-interface');
  const customAddress = get('remote-address-custom');
  const addressPort = get('remote-address-port');
  const addressSettings = get('remote-address-settings');
  const addressCopy = get('remote-address-copy');
  const preferenceKey = 'lyra.remote-address.v1';
  const defaultPort = 8789;
  let preference, networkAddresses = [], recommendedAddress = '', networkLoaded = false, networkReading = false, optionsKey;
  function privateIPv4(value) {
    const parts = value.split('.');
    if (parts.length !== 4 || parts.some(part => !/^(0|[1-9]\d{0,2})$/.test(part) || Number(part) > 255)) return false;
    const [a,b] = parts.map(Number);
    return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
  }
  function validHost(value) { return value === '127.0.0.1' || privateIPv4(value); }
  function validPort(value) { return /^\d+$/.test(String(value)) && Number(value) >= 1 && Number(value) <= 65535; }
  function readPreference() {
    try {
      const saved = JSON.parse(localStorage.getItem(preferenceKey));
      if (saved && ['auto','manual'].includes(saved.mode) &&
          typeof saved.host === 'string' && validPort(saved.port)) {
        return { mode: saved.mode, host: saved.host, port: Number(saved.port) };
      }
    } catch {}
  }
  function initPreference() {
    if (preference || !state) return;
    preference = readPreference();
    if (preference) return;
    const [host, port] = (state.endpoint || '').split(':');
    // Preserve an existing explicit/legacy bind, including a nondefault port.
    // Fresh installations use Auto, not the server's loopback placeholder.
    preference = validHost(host) && validPort(port) && (host !== '127.0.0.1' || Number(port) !== defaultPort) ?
      { mode: 'manual', host, port: Number(port) } : { mode: 'auto', host: '', port: defaultPort };
  }
  function savePreference() {
    try { localStorage.setItem(preferenceKey, JSON.stringify(preference)); } catch {}
  }
  function selectedEndpoint() {
    if (!preference) return '';
    const host = preference.mode === 'auto' ? recommendedAddress : preference.host;
    const port = preference.mode === 'auto' ? defaultPort : preference.port;
    return validHost(host) && validPort(port) ? host + ':' + Number(port) : '';
  }
  function renderAddress(enabled) {
    initPreference();
    const mode = preference?.mode ?? 'auto';
    const host = preference?.host ?? '';
    const manual = mode === 'manual';
    const locked = busy || !state || enabled;
    addressMode.value = mode;
    addressMode.disabled = locked;
    const options = [...networkAddresses, { address: '127.0.0.1', name: 'Только этот компьютер' }];
    const key = JSON.stringify(options);
    if (key !== optionsKey) {
      optionsKey = key;
      addressInterface.replaceChildren(new Option('Ввести IPv4 вручную', 'custom'),
        ...options.map(item => new Option(item.name + ' · ' + item.address, item.address)));
    }
    const listed = options.some(item => item.address === host);
    addressInterface.value = listed ? host : 'custom';
    addressInterface.disabled = locked || !manual;
    customAddress.disabled = locked || !manual;
    if (customAddress.value !== host) customAddress.value = host;
    addressPort.disabled = locked || !manual;
    if (addressPort.value !== String(preference?.port ?? defaultPort)) addressPort.value = String(preference?.port ?? defaultPort);
    get('remote-address-manual').hidden = !manual;
    get('remote-address-custom-fields').hidden = listed;
    get('remote-address-mode-summary').textContent = manual ? 'Вручную' : 'Авто';
    const endpoint = enabled ? state?.endpoint ?? '' : selectedEndpoint();
    address.value = endpoint;
    address.placeholder = !networkLoaded && !manual ? 'Определяем адрес…' : 'Адрес не выбран';
    addressCopy.disabled = busy || !endpoint;
    get('remote-access-hint').textContent = enabled ?
      'Чтобы изменить адрес, сначала отключи удалённый доступ.' :
      manual ? (endpoint ? 'Используется выбранный интерфейс и порт.' : 'Укажи приватный IPv4 и корректный порт.') :
      recommendedAddress ? 'Локальный IPv4 определён автоматически.' :
      networkLoaded ? 'Не найден подходящий Ethernet / Wi-Fi. Выбери интерфейс вручную.' : 'Определяем локальный IPv4…';
    return endpoint;
  }
  async function refreshAddresses() {
    if (networkReading) return;
    networkReading = true;
    try {
      const response = await api('/local/launcher');
      const settings = response?.settings;
      networkAddresses = (Array.isArray(settings?.network_addresses) ? settings.network_addresses : [])
        .filter(item => typeof item?.address === 'string' && privateIPv4(item.address) && typeof item.name === 'string');
      // Older launchers expose only addresses, without reliable ranking.
      if (!Array.isArray(settings?.network_addresses) && Array.isArray(settings?.addresses)) {
        networkAddresses = settings.addresses.filter(ip => typeof ip === 'string' && privateIPv4(ip))
          .map(ip => ({ address: ip, name: 'Локальный интерфейс' }));
      }
      recommendedAddress = networkAddresses.some(item => item.address === settings?.recommended_address && item.priority < 2) ?
        settings.recommended_address : '';
    } catch {
      networkAddresses = []; recommendedAddress = '';
    } finally { networkLoaded = true; networkReading = false; render(); }
  }
  function editPreference(change) {
    if (!preference || busy || !state || state.enabled) return;
    Object.assign(preference, change);
    if (validPort(preference.port)) savePreference();
    if (accessErrorKind === 'action') { accessError = ''; accessErrorKind = ''; }
    render();
  }
  const device = get('project-device');
  const remoteError = get('remote-access-error');
  const pairError = get('paired-error');
  const pair = get('paired-pair');
  const revoke = get('paired-revoke');
  const permissions = get('paired-permissions');
  const engine = get('paired-engine');
  const codeInput = get('paired-bundle');
  const offerPanel = get('paired-offer');
  get('paired-devices-panel').hidden = false;
  get('paired-only-settings').hidden = false;
  function clientUrl() {
    return state?.device_id ? '/client-dashboard?device=' + encodeURIComponent(state.device_id) : '';
  }
  device.onchange = () => {
    const url = clientUrl();
    if (device.value === 'client' && url) location.assign(url);
    else device.value = 'local';
  };

  function clearOffer() {
    offer = undefined;
    offerVisible = false;
    codeInput.value = '';
    offerPanel.hidden = true;
  }
  function render() {
    const enabled = Boolean(state?.enabled);
    const online = Boolean(state?.dashboard_epoch);
    const paired = Boolean(state?.paired);
    const blocked = Boolean(state?.blocked);
    const authenticating = enabled && ['authenticating', 'authenticated'].includes(state?.transport) && !online;
    const available = Boolean(state);
    if (!busy) {
      toggle.checked = enabled;
      engine.checked = Boolean(state?.engine_control);
    }
    const remoteOffer = state?.pairing_code;
    if (remoteOffer?.code && remoteOffer.expires_seconds > 0) {
      if (offerSource !== remoteOffer) {
        offerSource = remoteOffer;
        if (offer?.code !== remoteOffer.code) offerVisible = true;
        offer = { code: remoteOffer.code, expiresAt: Date.now() + remoteOffer.expires_seconds * 1000, attempts: remoteOffer.attempts };
      }
    } else if (!busy) { offerSource = undefined; clearOffer(); }
    const remaining = offer ? Math.max(0, Math.ceil((offer.expiresAt - Date.now()) / 1000)) : 0;
    if (offer && (!remaining || paired || blocked || !enabled)) clearOffer();
    setStatus(get('paired-connection'), busy ? 'Обновление…' : !available ? 'Недоступно' :
      online ? 'Клиент в сети' : enabled ? 'Доступ включён' : 'Локальный режим',
      busy ? 'waiting' : !available ? 'error' : online ? 'ready' : enabled ? 'waiting' : 'offline');
    setStatus(get('remote-access-state'), !available ? 'Нет связи' : enabled ? 'Включён' : 'Выключен', enabled ? 'ready' : 'offline');
    const endpoint = renderAddress(enabled);
    toggle.disabled = busy || !available || (!enabled && !endpoint);
    feedback(remoteError, accessError || state?.error || '');
    device.hidden = !state?.device_id;
    const clientName = state?.device_name || 'Lyra Client';
    get('device-client-title').textContent = clientName;
    device.options[1].textContent = clientName + (online ? ' · в сети' : ' · не в сети');
    device.value = 'local';

    const clientLabel = !available ? 'Нет данных' : blocked ? 'Заблокирован' : online ? 'В сети' :
      authenticating ? 'Подключение' : paired ? 'Вне сети' : offer ? 'Ожидание' : 'Не подключён';
    setStatus(get('paired-client-state'), clientLabel, blocked ? 'error' : online ? 'ready' :
      authenticating || offer ? 'waiting' : 'offline');
    get('paired-detail').textContent = !available ? 'Статус сопряжения недоступен' : blocked ? 'Сопряжение заблокировано' :
      paired ? 'Доверенное устройство' : 'Устройство не сопряжено';
    get('paired-client-hint').textContent = !available ? 'Не удалось получить состояние подключения.' :
      blocked ? 'Отзови старое сопряжение, чтобы подключить устройство заново.' :
      online ? 'Задачи клиента выполняются на этом ПК.' :
      authenticating ? 'Проверяем подключение и готовим рабочую сессию.' :
      paired ? (enabled ? 'Клиент сможет подключиться снова без нового кода.' : 'Сопряжение сохранено. Включи удалённый доступ для подключения.') :
      enabled ? (offer ? 'Открой Lyra Client, проверь адрес и введи код.' : 'Создай одноразовый код для подключения ноутбука.') :
      'Сначала включи удалённые подключения на этом ПК.';
    pair.hidden = paired || blocked;
    pair.disabled = busy || !enabled || paired || blocked;
    get('paired-pair-label').textContent = offer ? (offerVisible ? 'Обновить код' : 'Показать код') : 'Создать код';
    revoke.hidden = !available || (!paired && !blocked && !offer);
    revoke.disabled = busy;
    revoke.textContent = offer && !paired && !blocked ? 'Отозвать код' : 'Отозвать доступ';
    permissions.hidden = !paired || blocked;
    engine.disabled = busy || !paired || blocked;
    const clientLink = get('client-dashboard-link');
    clientLink.hidden = !state?.device_id;
    if (state?.device_id) clientLink.href = clientUrl();
    offerPanel.hidden = !offer || !offerVisible;
    if (offer) {
      codeInput.value = offerVisible ? offer.code : '';
      get('paired-attempts').textContent = 'Осталось попыток: ' + offer.attempts;
      get('paired-expiry').textContent = Math.floor(remaining / 60) + ':' + String(remaining % 60).padStart(2, '0');
      get('paired-copy').disabled = busy;
      get('paired-hide').disabled = busy;
    }
    feedback(pairError, clientError);
  }

  function refresh() {
    if (busy) return Promise.resolve();
    if (reading) return reading;
    const ticket = revision;
    reading = (async () => {
      try {
        const next = await api('/local/status');
        if (ticket !== revision) return;
        state = next;
        onStatus(next);
        if (accessErrorKind === 'read') { accessError = ''; accessErrorKind = ''; }
      } catch (e) {
        if (ticket !== revision) return;
        state = undefined;
        accessError = e.message;
        accessErrorKind = 'read';
      } finally { reading = undefined; render(); }
    })();
    return reading;
  }
  let accessErrorKind = '';
  async function mutate(action, body, done) {
    if (busy || !state) return;
    revision++;
    busy = true;
    clientError = '';
    if (action === 'remote-access') { accessError = ''; accessErrorKind = ''; }
    render();
    try { const result = await api('/local/' + action, body); done?.(result); }
    catch (e) {
      if (action === 'remote-access') { accessError = e.message; accessErrorKind = 'action'; }
      else clientError = e.message;
    } finally {
      // Ignore a read that began before the action; fetch fresh state after it.
      if (reading) await reading;
      busy = false;
      await refresh();
      render();
    }
  }
  function configure(enabled) {
    if (!state || busy) { render(); return; }
    if (state.dashboard_epoch && !enabled &&
        !confirm('Отключить текущего клиента? Его активные задачи будут остановлены. Локальная Lyra продолжит работу.')) {
      render(); return;
    }
    const endpoint = enabled ? selectedEndpoint() : state.endpoint;
    if (!endpoint) { render(); return; }
    if (enabled && state.paired && endpoint !== state.endpoint &&
        !confirm('Адрес изменился. Возможно, потребуется обновить адрес подключения в Lyra Client. Продолжить?')) {
      render(); return;
    }
    void mutate('remote-access', { enabled, endpoint }, next => {
      state = next; savePreference(); clearOffer();
    });
  }
  toggle.onchange = () => configure(toggle.checked);
  addressMode.onchange = () => {
    const mode = addressMode.value;
    editPreference(mode === 'manual' && !preference?.host ?
      { mode, host: recommendedAddress, port: defaultPort } :
      { mode, port: validPort(preference?.port) ? preference.port : defaultPort });
  };
  addressInterface.onchange = () => editPreference({ host: addressInterface.value === 'custom' ? '' : addressInterface.value });
  customAddress.oninput = () => editPreference({ host: customAddress.value });
  addressPort.oninput = () => editPreference({ port: addressPort.value });
  addressCopy.onclick = async () => {
    if (!address.value) return;
    try { await navigator.clipboard.writeText(address.value); }
    catch { address.select(); }
  };
  addressSettings.addEventListener('toggle', () => { if (addressSettings.open) void refreshAddresses(); });
  pair.onclick = () => {
    if (pair.disabled) return;
    if (offer && !offerVisible) { offerVisible = true; render(); return; }
    void mutate('pair', {}, next => {
      state = { ...state, pairing_code: next };
      offerVisible = true;
    });
  };
  revoke.onclick = () => {
    if (revoke.disabled) return;
    const message = offer && !state?.paired && !state?.blocked ?
      'Отозвать одноразовый код подключения?' :
      'Отозвать сопряжение? Активная работа клиента будет остановлена.';
    if (confirm(message)) void mutate(offer && !state?.paired && !state?.blocked ? 'pair/cancel' : 'revoke', {}, () => {
      state = { ...state, pairing_code: null }; offerSource = undefined; clearOffer();
    });
  };
  engine.onchange = event => void mutate('engine-control', { enabled: event.target.checked });
  get('paired-hide').onclick = () => { offerVisible = false; codeInput.value = ''; render(); };
  get('paired-copy').onclick = async () => {
    if (!offer || !offerVisible || !codeInput.value) return;
    try { await navigator.clipboard.writeText(codeInput.value); }
    catch { codeInput.select(); clientError = 'Скопируй выделенный код вручную.'; render(); }
  };
  startNetworkDashboard(api);
  render(); void refresh(); void refreshAddresses();
  setInterval(refresh, 1500);
  setInterval(render, 1000);
  setInterval(refreshAddresses, 5000);
}

function startNetworkDashboard(api) {
  const toggle = get('network-dashboard-enabled');
  const details = get('network-dashboard-details');
  const error = get('network-dashboard-error');
  let state, busy = false, reading, revision = 0, message = '', readError = false;
  function render() {
    const enabled = Boolean(state?.enabled);
    toggle.disabled = busy || !state?.available;
    if (!busy) toggle.checked = enabled;
    details.hidden = !enabled;
    setStatus(get('network-dashboard-state'), busy ? 'Обновление…' : !state?.available ? 'Недоступен' :
      !enabled ? 'Выключен' : state.connected ? 'Доступен клиенту' : 'Ожидает клиента',
      busy || enabled && !state?.connected ? 'waiting' : enabled ? 'ready' : 'offline');
    get('network-dashboard-hint').textContent = state?.available ?
      'Только через сопряжённый Lyra Client. Без доступа к локальным настройкам и терминалу.' :
      'Сначала включи удалённые подключения.';
    feedback(error, message);
  }
  function refresh() {
    if (busy) return Promise.resolve();
    if (reading) return reading;
    const ticket = revision;
    reading = (async () => {
      try {
        const next = await api('/local/network-dashboard');
        if (ticket !== revision) return;
        state = next;
        if (readError) { message = ''; readError = false; }
      } catch (e) {
        if (ticket !== revision) return;
        state = undefined; message = e.message; readError = true;
      } finally { reading = undefined; render(); }
    })();
    return reading;
  }
  toggle.onchange = async () => {
    const enabled = toggle.checked;
    if (busy || !state?.available) { render(); return; }
    revision++; busy = true; message = ''; readError = false; render();
    try { state = await api('/local/network-dashboard', { enabled }); }
    catch (e) { message = e.message; }
    finally {
      if (reading) await reading;
      busy = false; await refresh(); render();
    }
  };
  render(); void refresh();
  setInterval(refresh, 2000);
}
