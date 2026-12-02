// The owner dashboard forbids framing (X-Frame-Options: DENY).
// Fetch the existing text endpoint instead; never interpret log content as HTML.
const output = document.getElementById('startup-log-output');
const status = document.getElementById('startup-log-status');
const refresh = document.getElementById('startup-log-refresh');
const copy = document.getElementById('startup-log-copy');
let loading = false;
let snapshot;

function setStatus(text, state) {
  status.textContent = text;
  status.dataset.state = state;
}

async function load() {
  if (loading) return;
  loading = true;
  refresh.disabled = true;
  setStatus('Загружаем журнал…', 'waiting');
  try {
    const response = await fetch('/startup-log/text', { cache: 'no-store', credentials: 'same-origin' });
    const text = await response.text();
    if (!response.ok) {
      // Preserve the last successful snapshot during a transient read failure.
      if (snapshot === undefined) output.textContent = text || 'Журнал недоступен.';
      setStatus('Журнал недоступен · HTTP ' + response.status, 'error');
      return;
    }
    const atBottom = snapshot === undefined || output.scrollHeight - output.scrollTop - output.clientHeight < 24;
    if (snapshot !== text) {
      snapshot = text;
      output.textContent = text || 'Журнал пока пуст.';
      if (atBottom) output.scrollTop = output.scrollHeight;
    }
    setStatus(text ? 'Журнал обновлён' : 'Журнал пока пуст', 'ready');
  } catch {
    if (snapshot === undefined) output.textContent = 'Не удалось подключиться к Lyra. Попробуй обновить журнал.';
    setStatus('Нет связи с Lyra', 'error');
  } finally {
    loading = false;
    refresh.disabled = false;
    copy.disabled = !snapshot;
  }
}
refresh.onclick = () => void load();
copy.onclick = async () => {
  if (!snapshot) return;
  try {
    await navigator.clipboard.writeText(snapshot);
    setStatus('Скопировано', 'ready');
  } catch {
    const range = document.createRange();
    range.selectNodeContents(output);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    setStatus('Выделено · скопируй вручную', 'waiting');
  }
};
void load();
