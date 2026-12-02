import { get, element, iconButton } from './ui.js';

const LOSS_DELAY = 1500;
const TOAST_DURATION = 5000;

// Keep transport failures and authoritative device observations separate.
// Unknown/unreachable status is not evidence that a device disconnected.
export function createConnectionMonitor({ showLoss, hideLoss, showDevice, schedule = setTimeout, cancel = clearTimeout }) {
  let knownDevice, knownName, lossTimer, lost = false, stopped = false;
  function hostUnavailable(isStopped = false) {
    const newlyStopped = isStopped && !stopped;
    if (isStopped) stopped = true;
    if (lost) {
      if (newlyStopped) showLoss(true);
      return;
    }
    if (stopped) {
      cancel(lossTimer); lossTimer = undefined;
      lost = true;
      showLoss(true);
      return;
    }
    if (lossTimer !== undefined) return;
    lossTimer = schedule(() => {
      lossTimer = undefined;
      lost = true;
      showLoss(stopped);
    }, LOSS_DELAY);
  }
  function hostAvailable() {
    cancel(lossTimer); lossTimer = undefined;
    if (lost) hideLoss();
    lost = false;
    stopped = false;
  }
  function observeDevice(status) {
    if (!status || typeof status.client_ready !== 'boolean') return;
    if (status.client_ready && !status.device_id) return;
    const next = status.client_ready ? status.device_id : null;
    if (knownDevice !== undefined && knownDevice !== next) {
      if (knownDevice !== null) showDevice(false, knownName);
      if (next !== null) showDevice(true, status.device_name);
    }
    knownDevice = next;
    if (next !== null) knownName = status.device_name || 'Lyra Client';
  }
  return { hostUnavailable, hostAvailable, observeDevice };
}

export function createDashboardNotifications({ retry }) {
  const region = get('device-notifications');
  const dialog = get('lyra-disconnected-dialog');
  const title = get('lyra-disconnected-title');
  const detail = get('lyra-disconnected-detail');
  const retryButton = get('lyra-disconnected-retry');
  const timers = new Map();

  function removeToast(node) {
    clearTimeout(timers.get(node));
    timers.delete(node);
    node.remove();
  }
  function showDevice(online, name = 'Lyra Client') {
    // At most two cards; repeated transitions must not fill the viewport.
    while (region.children.length >= 2) removeToast(region.firstElementChild);
    const card = element('div', '');
    card.className = 'device-toast';
    card.dataset.state = online ? 'connected' : 'disconnected';
    const mark = get(online ? 'device-toast-connected-icon' : 'device-toast-disconnected-icon').content.cloneNode(true);
    const body = element('div', '');
    body.className = 'device-toast-copy';
    body.append(element('strong', online ? 'Устройство подключено' : 'Устройство отключено'),
      element('p', online ? `${name} · готово к работе.` : `${name} · не в сети. История чатов сохранена.`));
    const close = iconButton('Закрыть уведомление', 'M6 6l12 12M18 6 6 18');
    close.className = 'device-toast-close';
    close.onclick = () => removeToast(card);
    card.append(mark, body, close);
    region.append(card);
    timers.set(card, setTimeout(() => removeToast(card), TOAST_DURATION));
  }

  // This is a connection-state dialog, not a dismissible settings dialog.
  // Leave the page and its open chat mounted while waiting for Lyra.
  dialog.addEventListener('cancel', event => event.preventDefault());
  retryButton.onclick = retry;
  const showLoss = stopped => {
    title.textContent = stopped ? 'Lyra остановлена' : 'Соединение с Lyra потеряно';
    detail.textContent = stopped ? 'Запусти Lyra снова. Дашборд подключится автоматически.' :
      'Дашборд не получает данные от Lyra. Проверь, что приложение запущено.';
    if (!dialog.open) dialog.showModal();
  };
  return createConnectionMonitor({ showDevice, showLoss, hideLoss: () => { if (dialog.open) dialog.close(); } });
}
