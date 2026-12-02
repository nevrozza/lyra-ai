import { get, element } from './ui.js';
import { requestJson } from './api.js';

export function startLauncher() {
  const panel = get('launcher-panel');
  const devicePanel = get('paired-devices-panel');
  const config = get('launcher-compute-settings');
  const compute = get('launcher-compute');
  const address = get('launcher-address');
  const strata = get('launcher-strata');
  const apply = get('launcher-apply');
  const actions = [...panel.querySelectorAll('[data-launcher-action]')];
  let state, dirty = false, sending = false, reading = false, accepted;
  function message(text) {
    get('launcher-status').textContent = text;
    get('launcher-device-status').textContent = text;
  }
  function render() {
    const ready = Boolean(state?.settings) && !state.pending && !sending;
    compute.disabled = !ready;
    address.disabled = !ready || !compute.checked;
    strata.disabled = !ready || !compute.checked;
    apply.disabled = !ready || !dirty || (compute.checked && !address.value);
    actions.forEach(button => button.disabled = !ready);
  }
  function populate(settings) {
    if (dirty) return;
    compute.checked = Boolean(settings.compute);
    strata.checked = Boolean(settings.start_strata);
    const candidates = Array.isArray(settings.addresses) ? settings.addresses : [];
    address.replaceChildren(...candidates.map(ip => {
      const option = element('option', ip === '127.0.0.1' ? ip + ' · только ПК' : ip);
      option.value = ip;
      return option;
    }));
    address.value = candidates.includes(settings.address) ? settings.address : '';
    get('launcher-mode').textContent = settings.compute ? 'Compute' : 'Local';
    if (!window.lyraDashboard) get('paired-connection').textContent = 'Compute выключен';
  }
  async function refresh() {
    if (reading || sending) return;
    reading = true;
    try {
      state = await requestJson('/local/launcher');
      if (!state?.settings) throw new Error('Лаунчер недоступен');
      panel.hidden = config.hidden = devicePanel.hidden = false;
      populate(state.settings);
      if (accepted && state.result?.id === accepted && !state.pending) {
        accepted = undefined;
        dirty = false;
        populate(state.settings);
        message('Запрос обработан. Если действие отменено, настройки не изменились.');
      }
    } catch (e) {
      state = undefined;
      if (!panel.hidden) message('Лаунчер недоступен. При перезапуске откроется новая панель.');
    } finally { reading = false; render(); }
  }
  async function submit(command) {
    if (sending || state?.pending || !state?.settings) return;
    sending = true; render();
    try {
      const result = await requestJson('/local/launcher', command);
      accepted = result.id;
      message('Подтверди действие в локальном окне Windows.');
    } catch (e) { message(e.message); }
    finally { sending = false; await refresh(); }
  }
  for (const control of [compute, address, strata]) control.addEventListener('change', () => { dirty = true; render(); });
  apply.onclick = () => submit({ action: 'configure', compute: compute.checked, address: address.value, start_strata: strata.checked });
  for (const button of actions) button.onclick = () => submit({ action: button.dataset.launcherAction });
  render(); refresh();
  setInterval(refresh, 2000);
}
