import { get } from './ui.js';
import { requestJson } from './api.js';

// Only actual application lifecycle actions belong to the launcher.
// Remote access is controlled directly by the running Lyra process.
export function startLauncher() {
  const panel = get('launcher-panel');
  const actions = [...panel.querySelectorAll('[data-launcher-action]')];
  let state, sending = false, reading = false, accepted;
  function message(text) { get('launcher-status').textContent = text; }
  function render() {
    const ready = Boolean(state?.settings) && !state.pending && !sending;
    actions.forEach(button => button.disabled = !ready);
  }
  async function refresh() {
    if (reading || sending) return;
    reading = true;
    try {
      state = await requestJson('/local/launcher');
      if (!state?.settings) throw new Error('Лаунчер недоступен');
      panel.hidden = false;
      if (accepted && state.result?.id === accepted && !state.pending) {
        accepted = undefined;
        message('Запрос обработан.');
      }
    } catch (e) {
      state = undefined;
      if (!panel.hidden) message('Лаунчер недоступен.');
    } finally { reading = false; render(); }
  }
  async function submit(action) {
    if (sending || state?.pending || !state?.settings) return;
    sending = true; render();
    try {
      const result = await requestJson('/local/launcher', { action });
      accepted = result.id;
      message('Подтверди действие в локальном окне Windows.');
    } catch (e) { message(e.message); }
    finally { sending = false; await refresh(); }
  }
  for (const button of actions) button.onclick = () => submit(button.dataset.launcherAction);
  render(); refresh();
  setInterval(refresh, 2000);
}
