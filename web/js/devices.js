import { requestJson } from './api.js';
import { get, element } from './ui.js';

// Only owner-local management of the shared managed Pi runtime.
export function createDevices() {
  const panel = get('protected-runtime');
  const summary = get('pi-runtime-summary');
  const description = get('runtime-current-description');
  const indicator = get('runtime-state');
  const version = get('runtime-version');
  const install = get('runtime-install');
  const list = get('runtime-list');
  const refresh = get('pi-runtime-refresh');
  const count = get('runtime-count');
  const empty = get('runtime-empty');
  const status = get('pi-runtime-status');
  const owner = !window.lyraDashboard;
  let online = false, busy = false, loaded = false, supported = false, selected, failure = false;
  let runtimes = [], operation = '';
  let removeButtons = [];
  const id = item => item.root.split(/[\\/]/).pop();
  const same = (a, b) => !!a && !!b && a.replaceAll('\\', '/').toLowerCase() === b.replaceAll('\\', '/').toLowerCase();
  const validVersion = value => value === 'latest' || (value.length <= 32 && /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/.test(value));
  function message(text = '', kind = 'info') {
    status.textContent = text;
    status.dataset.kind = kind;
    status.hidden = !text;
  }
  function render() {
    const ready = owner && online && loaded && supported && !busy;
    version.disabled = !ready;
    install.disabled = !ready || !validVersion(version.value.trim());
    refresh.disabled = !owner || !online || busy;
    for (const button of removeButtons) button.disabled = !ready;
    panel.setAttribute('aria-busy', String(busy));
    indicator.dataset.state = !online ? 'offline' : busy ? 'waiting' : failure ? 'error' : !loaded ? 'waiting' : !supported ? 'offline' : selected ? 'ready' : 'waiting';
    indicator.textContent = !online ? 'Нет связи' : busy ? operation || 'Загрузка' : failure ? 'Ошибка' : !loaded ? 'Загрузка' : !supported ? 'Недоступно' : selected ? 'Выбран' : 'Не установлен';
    summary.textContent = !loaded ? '—' : !supported ? 'Только Windows' : selected ? 'Pi ' + selected.version : 'Не установлен';
    description.textContent = !loaded ? 'Данные о версии недоступны.' : !supported ? 'Управляемая установка доступна на Windows.' : selected ? 'Используется для новых запусков.' : 'Установи Pi для выполнения задач.';
    count.textContent = loaded ? String(runtimes.length) : '—';
    empty.hidden = loaded && runtimes.length > 0;
    empty.textContent = !loaded ? (busy ? 'Загружаем версии…' : failure ? 'Не удалось получить список версий.' : 'Нет данных.') : 'Нет установленных версий.';
    list.hidden = !loaded || !runtimes.length;
  }
  function renderInventory() {
    removeButtons = [];
    list.replaceChildren();
    // Distinguish equal versions installed in different generations.
    const ordered = [...runtimes].sort((a,b) => Number(same(b.root, selected?.root)) - Number(same(a.root, selected?.root)));
    for (const item of ordered) {
      const current = same(item.root, selected?.root);
      const row = element('li', '');
      row.className = 'runtime-version-row';
      const identity = element('div', '');
      identity.className = 'runtime-version-info';
      const name = element('strong', 'Pi ' + item.version);
      const generation = element('span', id(item).slice(-8));
      generation.className = 'secondary runtime-generation';
      generation.title = item.root;
      identity.append(name, generation);
      row.append(identity);
      if (current) {
        const marker = element('span', 'Выбрана');
        marker.className = 'runtime-selected-label';
        row.append(marker);
      } else {
        const remove = element('button', 'Удалить');
        remove.type = 'button';
        remove.className = 'unload runtime-remove';
        remove.setAttribute('aria-label', 'Удалить Pi ' + item.version + ' · ' + id(item).slice(-8));
        remove.addEventListener('click', () => {
          if (!remove.disabled && confirm('Удалить Pi ' + item.version + ' (' + id(item).slice(-8) + ')?'))
            void mutate('remove', {id: id(item), confirmed: true});
        });
        row.append(remove);
        removeButtons.push(remove);
      }
      list.append(row);
    }
  }
  async function load(success = '') {
    if (!owner || !online || busy) return;
    busy = true; failure = false; operation = 'Загрузка'; render();
    try {
      const selection = await requestJson('/devices/runtime/selection');
      const inventory = await requestJson('/devices/runtime');
      if (!online) return;
      supported = selection.supported;
      selected = selection.selected;
      runtimes = inventory.runtimes ?? [];
      loaded = true;
      renderInventory();
      const warnings = (inventory.warnings ?? []).join('\n');
      message([success, warnings].filter(Boolean).join('\n'), warnings ? 'warning' : 'info');
    } catch (error) {
      loaded = false; failure = true;
      message([success, 'Не удалось обновить список: ' + error.message].filter(Boolean).join('\n'), 'error');
    } finally { busy = false; operation = ''; render(); }
  }
  async function mutate(path, body) {
    if (!owner || busy || !online || !loaded || !supported) return;
    busy = true; failure = false;
    operation = path === 'install' ? 'Установка' : 'Удаление';
    message(path === 'install' ? 'Устанавливаем Pi Runtime…' : 'Удаляем версию…');
    render();
    let result;
    try {
      result = await requestJson('/devices/runtime/' + path, body);
    } catch (error) {
      failure = true; loaded = false; message(error.message, 'error');
    } finally { busy = false; operation = ''; render(); }
    if (!failure && result) {
      const installed = result.runtime?.version;
      await load(path === 'install' ? (installed ? 'Pi ' + installed + ' установлен и выбран.' : 'Установка завершена.') : 'Версия удалена.');
    }
  }
  version.addEventListener('input', render);
  refresh.addEventListener('click', () => void load());
  get('runtime-install-form').addEventListener('submit', event => {
    event.preventDefault();
    if (!install.disabled && confirm('Установить и выбрать общий Pi runtime для Lyra?'))
      void mutate('install', {version: version.value.trim(), confirmed: true});
  });
  return { setOnline(value) {
    const changed = online !== value;
    online = value;
    if (!value) loaded = false;
    render();
    if (changed && online && owner) void load();
  }};
}
