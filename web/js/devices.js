import { requestJson } from './api.js';
import { get } from './ui.js';

// Only owner-local management of the shared managed Pi runtime.
export function createDevices() {
  const panel = get('protected-runtime');
  const summary = get('pi-runtime-summary');
  const version = get('runtime-version');
  const install = get('runtime-install');
  const list = get('runtime-list');
  const remove = get('runtime-remove');
  const status = get('pi-runtime-status');
  let online = false, busy = false, loaded = false, supported = false, selected;
  let runtimes = [];
  const id = item => item.root.split(/[\\/]/).pop();
  const same = (a, b) => !!a && !!b && a.replaceAll('\\', '/').toLowerCase() === b.replaceAll('\\', '/').toLowerCase();
  const validVersion = value => value === 'latest' || (value.length <= 32 && /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/.test(value));
  function render() {
    const ready = online && loaded && supported && !busy;
    version.disabled = !ready;
    install.disabled = !ready || Boolean(window.lyraDashboard) || !validVersion(version.value.trim());
    list.disabled = !ready;
    const item = runtimes.find(item => id(item) === list.value);
    remove.disabled = !ready || Boolean(window.lyraDashboard) || !item || same(item.root, selected?.root);
    summary.textContent = !loaded ? '—' : !supported ? 'Только Windows' : selected ? 'Pi ' + selected.version : 'Не установлен';
  }
  async function load() {
    if (!online || busy) return;
    busy = true; render();
    try {
      const selection = await requestJson('/devices/runtime/selection');
      const inventory = await requestJson('/devices/runtime');
      if (!online) return;
      supported = selection.supported;
      selected = selection.selected;
      runtimes = inventory.runtimes ?? [];
      list.replaceChildren();
      for (const item of runtimes) {
        const option = document.createElement('option');
        option.value = id(item);
        option.textContent = 'Pi ' + item.version + ' · ' + id(item).slice(-8) + (same(item.root, selected?.root) ? ' (выбран)' : '');
        option.title = item.root;
        list.append(option);
      }
      status.textContent = (inventory.warnings ?? []).join('\n');
      loaded = true;
    } catch (error) {
      loaded = false; status.textContent = error.message;
    } finally { busy = false; render(); }
  }
  async function mutate(path, body) {
    if (busy || !online) return;
    busy = true; render(); status.textContent = 'Выполняется…';
    try {
      await requestJson('/devices/runtime/' + path, body);
      busy = false;
      await load();
    } catch (error) { status.textContent = error.message; }
    finally { busy = false; render(); }
  }
  version.addEventListener('input', render);
  list.addEventListener('change', render);
  panel.addEventListener('toggle', () => { if (panel.open) load(); });
  install.addEventListener('click', () => {
    if (!install.disabled && confirm('Установить и выбрать общий Pi runtime для Lyra?'))
      mutate('install', {version: version.value.trim(), confirmed: true});
  });
  remove.addEventListener('click', () => {
    if (!remove.disabled && confirm('Удалить невыбранную версию Pi runtime?'))
      mutate('remove', {id: list.value, confirmed: true});
  });
  return { setOnline(value) {
    const changed = online !== value;
    online = value;
    if (!value) loaded = false;
    render();
    if (changed && online && panel.open) load();
  }};
}
