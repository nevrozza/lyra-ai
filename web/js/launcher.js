import { get } from './ui.js';
import { requestJson } from './api.js';

export function startLauncher() {
  const panel = get('launcher-panel');
  const actions = [...panel.querySelectorAll('[data-launcher-action]')];
  const indicator = get('launcher-state');
  const feedback = get('launcher-status');
  let state, sending = false, reading = false, accepted;
  let unavailable = false;
  function message(text = '', kind = 'info') {
    feedback.textContent = text;
    feedback.dataset.kind = kind;
    feedback.hidden = !text;
  }
  function render() {
    const pending = sending || Boolean(state?.pending) || Boolean(accepted);
    const ready = Boolean(state?.settings) && !pending;
    actions.forEach(button => button.disabled = !ready);
    indicator.dataset.state = unavailable ? 'offline' : pending ? 'waiting' : ready ? 'ready' : 'waiting';
    indicator.textContent = unavailable ? 'Недоступно' : pending ? 'Ожидание' : ready ? 'Готово' : 'Подключение';
  }
  async function refresh() {
    if (reading || sending) return;
    reading = true;
    try {
      state = await requestJson('/local/launcher');
      if (!state?.settings) throw new Error('Лаунчер недоступен');
      unavailable = false;
      panel.hidden = false;
      if (accepted && state.result?.id === accepted && !state.pending) {
        accepted = undefined;
        // "handled" is not a confirmation that the requested action succeeded.
        message('Запрос обработан в Windows.');
      } else if (state.pending) {
        message('Подтверди действие в локальном окне Windows.');
      } else if (accepted) {
        accepted = undefined;
        message('Запрос больше не ожидает подтверждения. Проверь состояние приложения.');
      } else if (feedback.textContent === 'Лаунчер недоступен.') {
        message();
      } else if (feedback.textContent === 'Подтверди действие в локальном окне Windows.') {
        message('Запрос больше не ожидает подтверждения.');
      }
    } catch {
      state = undefined; unavailable = true;
      if (!panel.hidden) message('Лаунчер недоступен.', 'error');
    } finally { reading = false; render(); }
  }
  async function submit(command) {
    if (sending || state?.pending || accepted || !state?.settings) return;
    sending = true; message('Передаём запрос приложению…'); render();
    try {
      const result = await requestJson('/local/launcher', command);
      accepted = result.id;
      message('Подтверди действие в локальном окне Windows.');
    } catch (e) { message(e.message, 'error'); }
    finally { sending = false; await refresh(); render(); }
  }
  for (const button of actions) button.onclick = () => submit({ action: button.dataset.launcherAction });
  render(); refresh();
  setInterval(refresh, 2000);
}
