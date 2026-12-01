import { requestJson } from './api.js';
import { get } from './ui.js';

const CODEX_CONFIG = '[mcp_servers.lyra]\nurl = "http://127.0.0.1:8788/mcp"\nbearer_token_env_var = "LYRA_COMPUTE_TOKEN"\ntool_timeout_sec = 3600';
const validAlias = alias => /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/.test(alias);
// JSON field order differs between typed Rust structs and JSON values.
// Compare saved settings by value, not object insertion order.
const canonicalJson = value => JSON.stringify(value, (_, item) =>
  item && typeof item === 'object' && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]]))
    : item);
const sameSettings = (a, b) => canonicalJson(a) === canonicalJson(b);
function request(path, body) {
  return requestJson('/devices/' + path, body, {
    cache: 'no-store', errorMessage: response => 'Lyra: HTTP ' + response.status,
  });
}

export function createDevices() {
  const dialog = get('device-dialog');
  const form = get('device-form');
  const open = get('device-open');
  const alias = get('device-alias');
  const root = get('device-root');
  const tunnel = get('device-tunnel-alias');
  const runtime = get('device-runtime');
  const entry = get('device-entry');
  const runtimeSettings = get('device-runtime-settings');
  const tunnelSettings = get('device-tunnel-settings');
  const runtimeInstaller = get('device-runtime-installer');
  const runtimeVersion = get('device-runtime-version');
  const runtimeInstall = get('device-runtime-install');
  const runtimeReuse = get('device-runtime-reuse');
  const runtimeList = get('device-runtime-installed');
  const runtimeRemove = get('device-runtime-remove');
  const runtimeWarnings = get('device-runtime-warnings');
  const runtimeStatus = get('device-runtime-status');
  let runtimeSupported = false;
  let preparedRuntime = null;
  let installedRuntimes = [];
  let inventoryLoaded = false;
  const runtimeId = item => item.root.split(/[\\/]/).pop();
  const sameRuntime = (left, right) => Boolean(left && right && left.replaceAll('\\', '/').toLowerCase() === right.replaceAll('\\', '/').toLowerCase());
  function renderRuntimeInventory(preferred = '') {
    runtimeList.replaceChildren();
    for (const item of installedRuntimes) {
      const option = document.createElement('option');
      option.value = runtimeId(item);
      option.textContent = 'Pi ' + item.version + ' · ' + option.value.slice(-8) +
        (sameRuntime(item.root, profile?.pi_runtime) ? ' (сохранён)' : '');
      option.title = item.root;
      runtimeList.append(option);
    }
    const selected = installedRuntimes.find(item => runtimeId(item) === preferred)
      ?? installedRuntimes.find(item => sameRuntime(item.root, runtime.value))
      ?? installedRuntimes[0];
    runtimeList.value = selected ? runtimeId(selected) : '';
    preparedRuntime = selected ?? null;
    update();
  }
  async function refreshRuntimeInventory(current, preferred = '') {
    inventoryLoaded = false;
    update();
    try {
      const result = await request('runtime');
      if (!current()) return;
      installedRuntimes = result.runtimes ?? [];
      inventoryLoaded = true;
      runtimeWarnings.textContent = (result.warnings ?? []).join('\n');
      runtimeWarnings.hidden = !runtimeWarnings.textContent;
      renderRuntimeInventory(preferred);
    } catch (error) {
      if (!current()) return;
      installedRuntimes = [];
      runtimeWarnings.textContent = 'Не удалось прочитать список runtime: ' + error.message;
      runtimeWarnings.hidden = false;
      renderRuntimeInventory();
    }
  }
  function validRuntimeVersion(value) {
    return value === 'latest' || (value.length <= 32 && /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/.test(value));
  }
  function selectPreparedRuntime() {
    if (!preparedRuntime) return;
    runtime.value = preparedRuntime.root;
    entry.value = preparedRuntime.entry;
    runtimeSettings.open = false;
    runtimeStatus.textContent = 'Pi ' + preparedRuntime.version + ' выбран. Сохрани профиль для применения.';
    update();
  }
  const strata = get('device-start-strata');
  const autoTunnel = get('device-auto-tunnel');
  const probe = get('device-probe');
  const save = get('device-save');
  const status = get('device-status');
  const reveal = get('device-reveal');
  const tokenRow = get('device-token-row');
  const launch = get('device-launch');
  const commandPanel = get('node-command-panel');
  const commandLink = get('node-command-link');
  commandLink.addEventListener('click', () => {
    const panel = commandPanel.closest('[data-collapse]');
    if (panel?.dataset.collapsed === 'true') panel.querySelector('.panel-collapse')?.click();
    commandPanel.scrollIntoView({ block: 'center', behavior: 'smooth' });
  });
  const commandList = get('node-command-list');
  const commandFeedback = get('node-command-feedback');
  const accessPanel = get('node-access-panel');
  const legacySettings = get('legacy-device-settings');
  const accessStatus = get('node-access-status');
  const accessFeedback = get('node-access-feedback');
  const accessBlock = get('node-access-block');
  const accessEnable = get('node-access-enable');
  let accessBlocked = null;
  let accessBusy = false;
  let accessRevision = 0;
  function renderAccess() {
    // Keep an active or unconfirmed legacy grant immediately visible.
    if (online && (accessBlocked === false || (accessBlocked === null && !accessFeedback.hidden))) legacySettings.open = true;
    accessPanel.dataset.blocked = String(accessBlocked === true);
    accessStatus.textContent = !online ? 'Нет связи с локальной Lyra'
      : accessBlocked === true ? 'Удалённый доступ заблокирован'
      : accessBlocked === false ? 'Разрешён только настроенный доступ Node'
      : 'Состояние не подтверждено';
    accessBlock.hidden = accessBlocked === true;
    accessBlock.disabled = !online || accessBusy;
    accessEnable.hidden = accessBlocked !== true;
    accessEnable.disabled = !online || accessBusy || accessBlocked !== true;
  }
  async function refreshAccess(epoch) {
    if (!online || accessBusy || epoch !== commandEpoch) return;
    const revision = accessRevision;
    try {
      const result = await request('node/access');
      if (!online || epoch !== commandEpoch || revision !== accessRevision) return;
      accessBlocked = typeof result.blocked === 'boolean' ? result.blocked : null;
    } catch (error) {
      if (!online || epoch !== commandEpoch || revision !== accessRevision) return;
      accessBlocked = null;
      accessFeedback.textContent = error.message;
      accessFeedback.hidden = false;
    }
    renderAccess();
  }
  async function changeAccess(blocked) {
    if (!online || accessBusy || (!blocked && accessBlocked !== true)) return;
    if (!blocked && !window.confirm('Разрешить новые подключения Node? Старые сессии не восстановятся, но ожидающие задачи смогут создать новые.')) return;
    accessBusy = true;
    accessRevision++;
    const epoch = commandEpoch;
    accessFeedback.hidden = false;
    accessFeedback.textContent = blocked ? 'Отзываем доступ…' : 'Разрешаем новые подключения…';
    renderAccess();
    try {
      const result = await request('node/access', { blocked });
      if (!online || epoch !== commandEpoch) return;
      if (result.blocked !== blocked) throw new Error('Состояние доступа не подтверждено');
      accessBlocked = result.blocked;
      accessFeedback.textContent = blocked
        ? 'Блокировка сохранена. Ожидающие команды отменяются; остановка уже запущенных процессов не мгновенная.'
        : 'Новые подключения разрешены. Старые сессии остаются отозванными.';
    } catch (error) {
      if (online && epoch === commandEpoch) {
        accessBlocked = null;
        accessFeedback.textContent = 'Не удалось подтвердить изменение: ' + error.message;
      }
    } finally {
      accessBusy = false;
      renderAccess();
      if (online) refreshAccess(commandEpoch);
    }
  }
  accessBlock.addEventListener('click', () => changeAccess(true));
  accessEnable.addEventListener('click', () => changeAccess(false));
  let commandTimer;
  let commandEpoch = 0;
  let commandBusy = false;
  let commandFingerprint = '';
  let commandFresh = false;
  function renderCommands(items) {
    const fingerprint = JSON.stringify([items, commandBusy, commandFresh]);
    if (fingerprint === commandFingerprint) return;
    commandFingerprint = fingerprint;
    commandPanel.hidden = !items.length;
    commandLink.hidden = !items.length;
    commandLink.textContent = items.some(item => !item.running) ? 'Node: нужно подтверждение' : 'Node: выполняется команда';
    commandList.replaceChildren();
    for (const item of items) {
      const row = document.createElement('div');
      row.className = 'device-fields';
      const title = document.createElement('strong');
      title.textContent = item.running ? (item.stopping ? 'Останавливаем…' : 'Выполняется') : 'Требуется подтверждение';
      const scope = document.createElement('span');
      scope.className = 'secondary';
      scope.textContent = item.workspace + ' · ' + item.backend + (item.review ? ' · Ревью' : '');
      const permissions = document.createElement('span');
      permissions.className = 'secondary';
      permissions.textContent = item.output_dirs?.length
        ? 'Запись: ' + item.output_dirs.join(', ') + '; сеть запрещена'
        : 'Только чтение проекта; сеть запрещена';
      const code = document.createElement('pre');
      code.dir = 'ltr';
      // Make invisible control and direction-changing characters visible,
      // rather than letting an untrusted shell string disguise the preview.
      code.textContent = item.command.replace(/[\p{Cc}\p{Cf}]/gu, char => char === '\n' ? char : '\\u{' + char.codePointAt(0).toString(16) + '}');
      const actions = document.createElement('div');
      actions.className = 'model-actions';
      function button(title, decision) {
        const control = document.createElement('button');
        control.type = 'button';
        control.className = 'unload';
        control.textContent = title;
        control.disabled = commandBusy || !commandFresh || item.stopping;
        control.addEventListener('click', () => decideCommand(item.id, decision));
        actions.append(control);
      }
      if (item.running) button('Остановить', 'stop');
      else { button('Разрешить один раз', 'allow'); button('Отклонить', 'deny'); }
      row.append(title, scope, permissions, code, actions);
      commandList.append(row);
    }
  }
  async function refreshCommands(epoch = commandEpoch) {
    if (!online || epoch !== commandEpoch) return;
    clearTimeout(commandTimer);
    try {
      const [result] = await Promise.all([request('node/approvals'), refreshAccess(epoch)]);
      if (!online || epoch !== commandEpoch) return;
      commandFresh = true;
      renderCommands(result.pending ?? []);
    } catch (error) {
      if (epoch === commandEpoch && online) {
        commandFresh = false;
        commandFingerprint = '';
        for (const button of commandList.querySelectorAll('button')) button.disabled = true;
        commandFeedback.textContent = error.message;
      }
    } finally {
      if (online && epoch === commandEpoch) commandTimer = setTimeout(() => refreshCommands(epoch), 1500);
    }
  }
  async function decideCommand(id, decision) {
    if (!online || commandBusy || !commandFresh) return;
    commandBusy = true;
    commandFresh = false;
    const epoch = ++commandEpoch;
    clearTimeout(commandTimer);
    for (const button of commandList.querySelectorAll('button')) button.disabled = true;
    try {
      await request('node/approvals/' + id + (decision === 'stop' ? '/stop' : ''), decision === 'stop' ? {} : decision);
      if (epoch === commandEpoch) commandFeedback.textContent = decision === 'stop' ? 'Запрошена остановка' : 'Решение отправлено';
    } catch (error) {
      if (epoch === commandEpoch) commandFeedback.textContent = error.message;
    } finally {
      commandBusy = false;
      if (online) {
        commandFingerprint = '';
        commandEpoch++;
        refreshCommands();
      }
    }
  }
  let online = false;
  let busy = false;
  let roleReady = false;
  let profile = null;
  let tokenReady = false;
  const rotate = get('device-rotate');
  let observed = null;
  let epoch = 0;
  let pairing = null;
  let pairingLoaded = false;
  let pinned = false;
  const pairHost = get('device-pair-host');
  const pairPort = get('device-pair-port');
  const pairUser = get('device-pair-user');
  const pairExe = get('device-pair-exe');
  const pairKey = get('device-pair-host-key');
  const pairTrust = get('device-pair-trust');
  const pairGenerate = get('device-pair-generate');
  const pairUse = get('device-pair-use');
  const pairRotate = get('device-pair-rotate');
  const pairStatus = get('device-pair-status');
  const nodeBundle = get('device-node-pair-bundle');
  const nodeConfirm = get('device-node-pair-confirm');
  const nodeAuthorize = get('device-node-pair-authorize');
  const nodeRevoke = get('device-node-pair-revoke');
  const nodePairStatus = get('device-node-pair-status');
  let nodePairSupported = false;
  const pairFields = [pairHost, pairPort, pairUser, pairExe, pairKey, pairTrust];
  function renderPairing() {
    get('device-pair-inputs').hidden = Boolean(pairing) || pinned;
    get('device-pair-result').hidden = !pairing;
    get('device-pair-target').textContent = pairing ? pairing.user + '@' + pairing.host + ':' + pairing.port : '';
    get('device-pair-keys').textContent = pairing?.authorized_keys ?? '';
    get('device-pair-bundle').textContent = pairing ? JSON.stringify(pairing.bundle) : '';
    get('device-pair-previous').hidden = !pairing?.previous_bundle;
    get('device-pair-previous-bundle').textContent = pairing?.previous_bundle ? JSON.stringify(pairing.previous_bundle) : '';
    if (pinned && !pairing) pairStatus.textContent = 'Существующий каталог привязан к прежнему SSH-профилю. Автоматическая замена устройства запрещена.';
  }
  let role = 'compute';
  let nodeProfile = null;
  let nodeBackend = null;
  const nodeRoot = get('device-node-root');
  const nodeChecks = get('device-node-checks');
  const nodeApproval = get('device-node-approval');
  const nodeOutputs = get('device-node-outputs');
  const nodeSave = get('device-node-save');
  const nodeStatus = get('device-node-status');
  const extraList = get('device-node-projects');
  const extraAdd = get('device-node-project-add');
  const remoteList = get('device-remote-projects');
  let additional = [];
  let selectedRoots = [];
  function renderExtras() {
    extraList.replaceChildren();
    for (const project of additional) {
      const row = document.createElement('div');
      row.className = 'device-fields device-security';
      function field(label, value, change, multiline = false) {
        const wrapper = document.createElement('label');
        wrapper.className = 'device-fields';
        const title = document.createElement('span');
        title.textContent = label;
        const input = document.createElement(multiline ? 'textarea' : 'input');
        input.value = value;
        input.spellcheck = false;
        if (multiline) input.rows = 2;
        input.addEventListener('input', () => { change(input.value); update(); });
        wrapper.append(title, input);
        row.append(wrapper);
        return input;
      }
      field('Название', project.name, value => { project.name = value; });
      const folder = field('Абсолютная папка', project.root, value => { project.root = value; });
      // Existing workspace identity cannot be assigned a different path in the UI.
      folder.readOnly = (nodeProfile?.additional ?? []).some(saved => saved.id === project.id);
      const checkLabel = document.createElement('label');
      checkLabel.className = 'pin';
      const checks = document.createElement('input');
      checks.type = 'checkbox';
      checks.checked = project.native_checks;
      checks.dataset.extraChecks = '';
      checkLabel.append(checks, document.createTextNode(' Нативные проверки'));
      row.append(checkLabel);
      const approvalLabel = document.createElement('label');
      approvalLabel.className = 'device-fields';
      approvalLabel.textContent = 'Подтверждение команд';
      const approval = document.createElement('select');
      for (const [value, title] of [['ask', 'Спрашивать всегда'], ['allow_sandboxed', 'Разрешать в песочнице']]) {
        const option = document.createElement('option');
        option.value = value;
        option.textContent = title;
        approval.append(option);
      }
      approval.value = project.command_approval ?? 'ask';
      approval.dataset.extraApproval = '';
      approval.addEventListener('change', () => { project.command_approval = approval.value; update(); });
      approvalLabel.append(approval);
      row.append(approvalLabel);
      const outputs = field('Каталоги сборки (по одному на строку)', project.output_dirs.join('\n'), value => {
        project.output_dirs = value.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
      }, true);
      outputs.dataset.extraOutputs = '';
      checks.addEventListener('change', () => {
        project.native_checks = checks.checked;
        outputs.disabled = !checks.checked;
        update();
      });
      const remove = document.createElement('button');
      remove.className = 'unload';
      remove.type = 'button';
      const saved = (nodeProfile?.additional ?? []).some(entry => entry.id === project.id);
      remove.textContent = !saved ? 'Убрать' : project.enabled ? 'Отключить доступ' : 'Разрешить доступ';
      if (!project.enabled) {
        row.dataset.disabledProject = '';
        const note = document.createElement('span');
        note.className = 'secondary';
        note.textContent = 'Доступ отключён. Идентификатор и настройки сохранены.';
        row.append(note);
      }
      remove.addEventListener('click', () => {
        if (saved) {
          if (project.enabled && !window.confirm('Отключить доступ к проекту? Его файлы и история не удаляются.')) return;
          project.enabled = !project.enabled;
        } else additional = additional.filter(entry => entry.id !== project.id);
        renderExtras();
        update();
      });
      row.append(remove);
      extraList.append(row);
    }
  }
  function renderRemoteRoots() {
    remoteList.replaceChildren();
    const available = observed?.workspaces ?? selectedRoots;
    if (!available.length) {
      remoteList.textContent = 'Проверь подключение Node для получения списка проектов.';
      return;
    }
    for (const project of available) {
      const label = document.createElement('label');
      label.className = 'pin device-project-choice';
      const checkbox = document.createElement('input');
      checkbox.type = 'checkbox';
      checkbox.checked = project.id === "primary" || selectedRoots.some(item => item.id === project.id && item.root === project.root);
      checkbox.dataset.primary = String(project.id === 'primary');
      const detail = document.createElement('span');
      detail.textContent = project.name + ' · ' + project.root;
      checkbox.addEventListener('change', () => {
        selectedRoots = selectedRoots.filter(item => item.id !== project.id);
        if (checkbox.checked) selectedRoots.push(project);
        // Keep selections in the offered order so persisted comparisons are stable.
        selectedRoots = available.filter(item => selectedRoots.some(selected => selected.id === item.id && selected.root === item.root));
        update();
      });
      label.append(checkbox, detail);
      remoteList.append(label);
    }
  }
  const nodeDraft = () => ({
    root: nodeRoot.value.trim(), native_checks: nodeChecks.checked, command_approval: nodeApproval.value,
    output_dirs: nodeChecks.checked ? nodeOutputs.value.split(/\r?\n/).map(line => line.trim()).filter(Boolean) : [],
    additional: additional.map(project => ({
      id: project.id, name: project.name.trim(), enabled: project.enabled, root: project.root.trim(), native_checks: project.native_checks,
      command_approval: project.command_approval ?? "ask",
      output_dirs: project.native_checks ? project.output_dirs : [],
    })),
  });

  const say = (text, error = false) => {
    const target = role === 'compute' ? status : nodeStatus;
    target.textContent = text;
    target.dataset.state = error ? 'error' : 'ok';
  };
  const draft = () => ({
    alias: alias.value.trim(), root: root.value,
    pi_runtime: runtime.value.trim(), pi_entry: entry.value.trim(),
    start_rustingstrata: strata.checked, tunnel_alias: tunnel.value.trim(), auto_tunnel: autoTunnel.checked,
    workspaces: selectedRoots,
  });
  function hideToken() {
    get('device-token').textContent = '';
    tokenRow.hidden = true;
    reveal.textContent = 'Показать токен доступа';
  }
  function update() {
    open.disabled = !online || busy;
    get('device-role-compute').disabled = busy || !online;
    get('device-role-node').disabled = busy || !online;
    const unavailable = !online || busy || !roleReady;
    const nodeMode = role === 'node';
    const nodeSettings = nodeDraft();
    const canManageKeys = !unavailable && nodeMode && nodePairSupported;
    const canAuthorize = canManageKeys && Boolean(nodeProfile);
    nodeBundle.disabled = !canManageKeys;
    nodeConfirm.disabled = !canManageKeys;
    nodeAuthorize.disabled = !canAuthorize || !nodeConfirm.checked || !nodeBundle.value.trim();
    nodeRevoke.disabled = !canManageKeys || !nodeConfirm.checked || !nodeBundle.value.trim();
    const canPair = !unavailable && !nodeMode && pairingLoaded && !pairing && !pinned;
    for (const field of pairFields) field.disabled = !canPair;
    pairGenerate.disabled = !canPair || !pairTrust.checked || !pairHost.value.trim()
      || !pairUser.value.trim() || !pairExe.value.trim() || !pairKey.value.trim()
      || !Number.isInteger(Number(pairPort.value)) || Number(pairPort.value) < 1 || Number(pairPort.value) > 65535;
    pairUse.disabled = unavailable || nodeMode || !pairingLoaded || !pairing;
    pairRotate.disabled = unavailable || nodeMode || !pairingLoaded || !pairing;
    const managed = alias.value.trim() === 'lyra-paired-node';
    tunnelSettings.hidden = managed;
    nodeRoot.disabled = unavailable || !nodeMode;
    nodeChecks.disabled = unavailable || !nodeMode || (!nodeBackend && !nodeChecks.checked);
    nodeOutputs.disabled = unavailable || !nodeMode || !nodeChecks.checked;
    nodeApproval.disabled = unavailable || !nodeMode || !nodeChecks.checked;
    extraAdd.disabled = unavailable || !nodeMode || additional.length >= 63;
    for (const [index, row] of Array.from(extraList.children).entries()) {
      for (const input of row.querySelectorAll('input, textarea, button, select')) {
        input.disabled = unavailable || !nodeMode
          || (input.hasAttribute('data-extra-checks') && !nodeBackend && !additional[index].native_checks)
          || ((input.hasAttribute('data-extra-outputs') || input.hasAttribute('data-extra-approval')) && !additional[index].native_checks);
      }
    }
    for (const checkbox of remoteList.querySelectorAll('input')) {
      checkbox.disabled = unavailable || nodeMode || checkbox.dataset.primary === 'true';
    }
    nodeSave.disabled = unavailable || !nodeMode || !nodeRoot.value.trim()
      || (nodeChecks.checked && !nodeBackend) || nodeSettings.output_dirs.length > 16
      || additional.some(project => !project.name.trim() || !project.root.trim()
        || (project.enabled && project.native_checks && (!nodeBackend || project.output_dirs.length > 16)));
    get('device-node-launch').hidden = !roleReady || !nodeProfile || !sameSettings(nodeSettings, nodeProfile);
    for (const field of [alias, tunnel, runtime, entry, strata, autoTunnel]) field.disabled = unavailable || nodeMode;
    runtimeInstaller.hidden = !runtimeSupported || nodeMode;
    runtimeVersion.disabled = unavailable || nodeMode || !runtimeSupported;
    runtimeInstall.disabled = runtimeVersion.disabled || !validRuntimeVersion(runtimeVersion.value.trim());
    runtimeList.disabled = runtimeVersion.disabled || !inventoryLoaded || !installedRuntimes.length;
    runtimeReuse.disabled = runtimeList.disabled || !preparedRuntime;
    runtimeRemove.disabled = runtimeReuse.disabled || sameRuntime(preparedRuntime?.root, profile?.pi_runtime)
      || sameRuntime(preparedRuntime?.root, runtime.value.trim());
    if (managed) {
      tunnel.value = 'lyra-paired-tunnel';
      autoTunnel.checked = true;
      tunnel.disabled = true;
      autoTunnel.disabled = true;
    }
    probe.disabled = unavailable || nodeMode || !validAlias(alias.value.trim());
    save.disabled = unavailable || nodeMode || !validAlias(alias.value.trim()) ||
      !validAlias(tunnel.value.trim()) || tunnel.value.trim() === alias.value.trim() ||
      !root.value || !runtime.value.trim() || !entry.value.trim();
    reveal.disabled = unavailable || nodeMode || !profile || !tokenReady;
    rotate.disabled = unavailable || nodeMode || !profile;
    const matches = profile && sameSettings(profile, draft());
    launch.hidden = !roleReady || !matches;
    if (!roleReady || !matches || nodeMode) hideToken();
  }
  function renderObserved(info) {
    get('device-capabilities').hidden = !info;
    if (!info) return;
    get('device-platform').textContent = [info.os, info.arch].filter(Boolean).join(' · ') || 'Node';
    const capabilities = Array.isArray(info.capabilities) ? info.capabilities : [];
    const checks = capabilities.includes('run_sandboxed_check');
    const builds = capabilities.includes('run_sandboxed_build');
    get('device-sandbox').textContent = checks ? 'Нативные проверки: ' + (info.sandbox_backend || 'неизвестный backend') + (info.command_approval === 'ask' ? ' · с подтверждением на Node' : '') : 'Только файловые операции, команды отключены';
    get('device-output-dirs').textContent = builds && Array.isArray(info.output_dirs)
      ? 'Разрешена запись при сборках: ' + info.output_dirs.join(', ')
      : 'Сборки с постоянной записью: запрещены';
  }
  function accept(snapshot) {
    profile = snapshot.profile;
    runtimeSupported = snapshot.runtime_install_supported === true;
    runtimeStatus.textContent = snapshot.managed_runtime ? 'Последний подготовленный Pi: ' + snapshot.managed_runtime.version : 'Выбери или подготовь отдельный runtime.';
    pinned = Boolean(snapshot.binding);
    renderPairing();
    tokenReady = snapshot.token_ready;
    get('device-summary').textContent = profile ? 'Профиль сохранён · ' + profile.alias : 'Нет сохранённого профиля';
    alias.value = profile?.alias ?? snapshot.binding?.alias ?? '';
    root.value = profile?.root ?? snapshot.binding?.root ?? '';
    selectedRoots = profile?.workspaces ?? [];
    tunnel.value = profile?.tunnel_alias ?? '';
    runtime.value = profile?.pi_runtime ?? '';
    entry.value = profile?.pi_entry ?? '';
    runtimeSettings.open = !runtimeSupported || Boolean(profile && !installedRuntimes.some(item => sameRuntime(profile.pi_runtime, item.root) && profile.pi_entry === item.entry));
    tunnelSettings.open = alias.value !== 'lyra-paired-node';
    get('device-manual-launch').open = !runtimeSupported || !profile?.auto_tunnel;
    strata.checked = profile?.start_rustingstrata ?? false;
    autoTunnel.checked = profile?.auto_tunnel ?? false;
    get('device-binding').hidden = !snapshot.binding;
    get('device-binding').textContent = snapshot.binding ? 'Каталог задач привязан к ' + snapshot.binding.alias + ' · ' + snapshot.binding.root + '. Перенос задач на другой компьютер автоматически запрещён.' : '';
    if (profile) {
      get('device-tunnel-row').hidden = profile.auto_tunnel;
      get('device-tunnel-note').textContent = profile.auto_tunnel
        ? 'Lyra запустит обратный туннель автоматически. Проверь SSH-ключ хоста и дождись готовности подключения.'
        : 'В отдельном терминале ПК запусти обратный туннель. Оба SSH-профиля должны указывать на проверенный ноутбук; не пробрасывай порт 8787.';
      get('device-tunnel-command').textContent = 'ssh -N -T -o BatchMode=yes -o StrictHostKeyChecking=yes -o ExitOnForwardFailure=yes -o ForwardAgent=no -o ForwardX11=no -o ControlMaster=no -o ControlPath=none -o PermitLocalCommand=no -o ForkAfterAuthentication=no -o ClearAllForwardings=no -R 127.0.0.1:8788:127.0.0.1:8788 -- ' + profile.tunnel_alias;
      get('device-codex-config').textContent = CODEX_CONFIG;
    }
    if (observed && observed.root !== root.value) observed = null;
    renderRuntimeInventory(runtimeList.value);
    renderRemoteRoots();
    renderObserved(observed);
    hideToken();
    update();
  }
  function acceptNode(snapshot) {
    nodeProfile = snapshot.profile;
    const info = snapshot.pairing_info ?? {};
    nodePairSupported = Boolean(info.supported && info.host_key && info.node_executable);
    get('device-node-pairing').hidden = !info.supported;
    get('device-node-pair-user').textContent = info.user ?? '';
    get('device-node-pair-exe').textContent = info.node_executable ?? '';
    get('device-node-pair-key').textContent = info.host_key ?? '';
    get('device-node-pair-note').textContent = info.host_key
      ? 'Публичный ключ локального SSH-хоста. Передавай его только после проверки, что это нужный ноутбук.'
      : 'Публичный ключ SSH-хоста не найден или недоступен. Проверь Remote Login и конфигурацию SSH.';
    nodeBackend = snapshot.native_backend;
    nodeRoot.value = nodeProfile?.root ?? '';
    nodeChecks.checked = nodeProfile?.native_checks ?? false;
    nodeApproval.value = nodeProfile?.command_approval ?? "ask";
    nodeOutputs.value = (nodeProfile?.output_dirs ?? []).join('\n');
    additional = (nodeProfile?.additional ?? []).map(project => ({ ...project, output_dirs: [...project.output_dirs] }));
    renderExtras();
    get('device-node-backend').textContent = nodeBackend
      ? 'Backend: ' + nodeBackend + ' (наличие, не проверка изоляции)'
      : 'Нативная песочница недоступна на этом устройстве. Разрешены только файловые инструменты.';
    update();
  }
  function selectRole(next) {
    roleReady = false;
    role = next;
    get('device-role-compute').setAttribute('aria-pressed', String(role === 'compute'));
    get('device-role-node').setAttribute('aria-pressed', String(role === 'node'));
    get('device-compute-fields').hidden = role !== 'compute';
    get('device-node-fields').hidden = role !== 'node';
    hideToken();
    update();
  }
  async function reloadRole(current) {
    roleReady = false;
    const snapshot = await request(role === 'compute' ? 'setup' : 'node');
    if (!current()) return;
    if (role === 'compute') {
      accept(snapshot);
      if (runtimeSupported) {
        await refreshRuntimeInventory(current);
        if (!current()) return;
        runtimeSettings.open = Boolean(profile && !installedRuntimes.some(item => sameRuntime(profile.pi_runtime, item.root) && profile.pi_entry === item.entry));
      }
      pairingLoaded = false;
      pairing = null;
      renderPairing();
      pairStatus.textContent = 'Загружаем данные сопряжения…';
      try {
        const response = await request('pairing');
        if (!current()) return;
        pairing = response.pairing;
        pairingLoaded = true;
        pairStatus.textContent = '';
        renderPairing();
      } catch (error) {
        if (current()) pairStatus.textContent = error.message;
      }
    } else acceptNode(snapshot);
    if (!current()) return;
    roleReady = true;
    say('');
  }
  async function action(fn) {
    if (!online || busy) return;
    busy = true;
    update();
    const current = epoch;
    try {
      await fn(() => current === epoch && dialog.open);
    } catch (error) {
      if (current === epoch && dialog.open) say(error.message, true);
    } finally {
      busy = false;
      update();
    }
  }
  open.addEventListener('click', () => {
    if (!online || busy) return;
    epoch++;
    observed = null;
    renderObserved(null);
    renderRemoteRoots();
    hideToken();
    selectRole(role);
    say('Загружаем настройки…');
    dialog.showModal();
    action(reloadRole);
  });
  get('device-close').addEventListener('click', () => dialog.close());
  get('device-node-close').addEventListener('click', () => dialog.close());
  for (const next of ['compute', 'node']) {
    get('device-role-' + next).addEventListener('click', () => {
      if (busy || !online || (role === next && roleReady)) return;
      selectRole(next);
      say('Загружаем настройки…');
      action(reloadRole);
    });
  }
  for (const field of [nodeRoot, nodeChecks, nodeOutputs, nodeApproval]) field.addEventListener('input', update);
  extraAdd.addEventListener('click', () => {
    if (extraAdd.disabled) return;
    additional.push({ id: crypto.randomUUID(), name: '', enabled: true, root: '', native_checks: false, command_approval: 'ask', output_dirs: [] });
    renderExtras();
    update();
    extraList.lastElementChild?.querySelector('input')?.focus();
  });
  nodeSave.addEventListener('click', () => {
    if (nodeSave.disabled) return;
    action(async current => {
      say('Проверяем папку и сохраняем политику…');
      const snapshot = await request('node', nodeDraft());
      if (!current()) return;
      acceptNode(snapshot);
      say('Сохранено. Старые сессии отозваны; новые соединения Node используют эту политику.');
    });
  });
  dialog.addEventListener('close', () => {
    epoch++;
    roleReady = false;
    hideToken();
    pairTrust.checked = false;
    nodeBundle.value = '';
    nodeConfirm.checked = false;
    pairingLoaded = false;
    observed = null;
    renderObserved(null);
  });
  nodeBundle.addEventListener('input', () => { nodeConfirm.checked = false; update(); });
  nodeConfirm.addEventListener('input', update);
  nodeAuthorize.addEventListener('click', () => {
    if (nodeAuthorize.disabled) return;
    action(async current => {
      nodePairStatus.textContent = 'Проверяем публичные ключи и локальные разрешения…';
      try {
        const bundle = JSON.parse(nodeBundle.value);
        const result = await request('pairing/authorize', { bundle, confirmed: nodeConfirm.checked });
        if (!current()) return;
        nodePairStatus.textContent = result.added
          ? 'Авторизовано ключей: ' + result.added + '. Теперь проверь подключение на ПК.'
          : 'Оба ключа уже авторизованы с требуемыми ограничениями.';
        nodeBundle.value = '';
        nodeConfirm.checked = false;
      } catch (error) {
        if (current()) nodePairStatus.textContent = error.message;
      }
    });
  });
  nodeRevoke.addEventListener('click', () => {
    if (nodeRevoke.disabled || !window.confirm('Отозвать эти SSH-ключи и заблокировать все Node-сессии? Открытый SSH-туннель нужно остановить отдельно.')) return;
    action(async current => {
      nodePairStatus.textContent = 'Отзываем ключи…';
      accessRevision++;
      try {
        const bundle = JSON.parse(nodeBundle.value);
        const result = await request('pairing/revoke', { bundle, confirmed: nodeConfirm.checked });
        if (!current()) return;
        nodePairStatus.textContent = 'Удалено записей: ' + result.removed + '. Доступ Node заблокирован. Разреши новые подключения только после проверки ключей.';
        nodeBundle.value = '';
        nodeConfirm.checked = false;
      } catch (error) {
        if (current()) nodePairStatus.textContent = error.message;
      } finally {
        if (online) refreshAccess(commandEpoch);
      }
    });
  });
  pairRotate.addEventListener('click', () => {
    if (pairRotate.disabled || !window.confirm('Заменить ключи для этого же SSH-хоста? Сохрани предыдущий пакет для отзыва. Новые ключи нужно вручную авторизовать на ноутбуке.')) return;
    action(async current => {
      pairStatus.textContent = 'Создаём новую пару ключей…';
      try {
        const response = await request('pairing/rotate', { bundle: pairing.bundle, confirmed: true });
        if (!current()) return;
        pairing = response.pairing;
        observed = null;
        renderPairing();
        renderObserved(null);
        pairStatus.textContent = 'Ключи заменены. Отзови предыдущий пакет, авторизуй новый и проверь Node.' +
          (response.cleanup_errors?.length ? ' Не удалось удалить старые приватные файлы: ' + response.cleanup_errors.join('; ') : '');
      } catch (error) {
        if (current()) pairStatus.textContent = error.message;
      }
    });
  });
  for (const field of pairFields) field.addEventListener('input', update);
  for (const field of [pairHost, pairPort, pairUser, pairExe, pairKey]) field.addEventListener('input', () => {
    pairTrust.checked = false;
    update();
  });
  pairGenerate.addEventListener('click', () => action(async current => {
    if (!pairTrust.checked || pairing || pinned) return;
    pairStatus.textContent = 'Создаём отдельные SSH-ключи…';
    try {
      const response = await request('pairing', {
        host: pairHost.value.trim(), port: Number(pairPort.value),
        user: pairUser.value.trim(), host_key: pairKey.value.trim(),
        node_executable: pairExe.value.trim(),
      });
      if (!current()) return;
      pairing = response.pairing;
      renderPairing();
      pairStatus.textContent = 'Пара создана. Авторизуй публичные ключи на ноутбуке.';
      pairTrust.checked = false;
    } catch (error) {
      if (current()) pairStatus.textContent = error.message;
    }
  }));
  pairUse.addEventListener('click', () => {
    if (!pairing || pairUse.disabled) return;
    alias.value = pairing.node_alias;
    tunnel.value = pairing.tunnel_alias;
    autoTunnel.checked = true;
    root.value = '';
    selectedRoots = [];
    observed = null;
    renderRemoteRoots();
    renderObserved(null);
    pairStatus.textContent = 'Выбрано сопряжение. Проверь Node после добавления ключей.';
    update();
  });
  alias.addEventListener('input', () => {
    observed = null;
    root.value = profile?.alias === alias.value.trim() ? profile.root : '';
    selectedRoots = profile?.alias === alias.value.trim() ? (profile.workspaces ?? []) : [];
    renderRemoteRoots();
    renderObserved(null);
    update();
  });
  for (const field of [tunnel, runtime, entry, strata, autoTunnel, runtimeVersion]) field.addEventListener('input', update);
  runtimeList.addEventListener('change', () => {
    preparedRuntime = installedRuntimes.find(item => runtimeId(item) === runtimeList.value) ?? null;
    update();
  });
  runtimeRemove.addEventListener('click', () => {
    if (runtimeRemove.disabled || !preparedRuntime) return;
    const target = preparedRuntime;
    if (!window.confirm('Удалить отдельный runtime Pi ' + target.version + ' (' + runtimeId(target) + ')? Убедись, что он не используется вручную за пределами Lyra.')) return;
    action(async current => {
      try {
        await request('runtime/remove', {id: runtimeId(target), confirmed: true});
        if (!current()) return;
        runtimeStatus.textContent = 'Runtime удалён.';
      } catch (error) {
        if (current()) runtimeStatus.textContent = 'Удаление не подтверждено: ' + error.message;
      } finally {
        if (current()) await refreshRuntimeInventory(current);
      }
    });
  });
  runtimeReuse.addEventListener('click', () => {
    if (!runtimeReuse.disabled) selectPreparedRuntime();
  });
  runtimeInstall.addEventListener('click', () => {
    if (runtimeInstall.disabled) return;
    const version = runtimeVersion.value.trim();
    if (!window.confirm('Скачать официальный Pi (' + version + ') и зависимости из npm registry? Для подготовки будет использован доверенный установленный Node.js. Установка выполняется на этом ПК.')) return;
    action(async current => {
      runtimeStatus.textContent = 'Подготовка Node.js и установка Pi…';
      say('Устанавливаем отдельный runtime. Не переключай режим Lyra во время установки.');
      try {
        const response = await request('runtime/install', {version, confirmed: true});
        if (!current()) return;
        preparedRuntime = response.runtime;
        selectPreparedRuntime();
        await refreshRuntimeInventory(current, runtimeId(response.runtime));
        if (!current()) return;
        say('Runtime подготовлен. Проверь настройки и сохрани профиль.');
      } catch (error) {
        runtimeStatus.textContent = 'Не удалось подготовить runtime: ' + error.message;
        throw error;
      }
    });
  });
  probe.addEventListener('click', () => action(async current => {
    const target = alias.value.trim();
    say('Проверяем SSH и возможности Node…');
    root.value = '';
    observed = null;
    renderRemoteRoots();
    renderObserved(null);
    const info = await request('probe', { alias: target });
    if (!current()) return;
    observed = info;
    root.value = info.root;
    const previouslySelected = selectedRoots;
    selectedRoots = (info.workspaces ?? []).filter(project => project.id === 'primary' ||
      previouslySelected.some(selected => selected.id === project.id && selected.root === project.root));
    renderRemoteRoots();
    if (!tunnel.value) tunnel.value = target + '-tunnel';
    renderObserved(info);
    say('Node ответил. Проверь рабочую папку и выданные разрешения.');
  }));
  form.addEventListener('submit', event => {
    event.preventDefault();
    if (role !== 'compute' || save.disabled) return;
    action(async current => {
      const next = draft();
      say('Повторная проверка Node и сохранение…');
      const snapshot = await request('setup', next);
      if (!current()) return;
      accept(snapshot);
      say('Сохранено. Профиль будет применён при следующем запуске Compute-only.');
    });
  });
  rotate.addEventListener('click', () => {
    if (rotate.disabled || !window.confirm('Заменить токен Compute-only? Старый токен больше не подойдёт при следующем запуске.')) return;
    action(async current => {
      hideToken();
      const snapshot = await request('token/rotate', {});
      if (!current()) return;
      accept(snapshot);
      say('Токен заменён. Передай новый токен своему ноутбуку.');
    });
  });
  reveal.addEventListener('click', () => {
    if (!tokenRow.hidden) { hideToken(); return; }
    action(async current => {
      const result = await request('token', {});
      if (!current()) return;
      get('device-token').textContent = result.token;
      tokenRow.hidden = false;
      reveal.textContent = 'Скрыть токен';
      say('Токен предоставляет доступ к удалённой работе. Не передавай его посторонним.');
    });
  });
  for (const button of dialog.querySelectorAll('[data-device-copy]')) {
    button.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(get(button.dataset.deviceCopy).textContent);
        say('Скопировано');
      } catch {
        say('Буфер обмена недоступен. Скопируй текст вручную.', true);
      }
    });
  }
  return {
    setOnline(value) {
      if (online === value) return;
      online = value;
      commandEpoch++;
      commandFresh = false;
      accessRevision++;
      accessBlocked = null;
      renderAccess();
      clearTimeout(commandTimer);
      if (online) refreshCommands();
      else { commandFingerprint = ''; renderCommands([]); commandFeedback.textContent = ''; }
      if (!online) {
        epoch++;
        roleReady = false;
        pairingLoaded = false;
        observed = null;
        renderObserved(null);
        hideToken();
        if (dialog.open) say('Нет соединения с локальной Lyra', true);
      } else if (dialog.open) {
        // Do not silently overwrite an unsaved policy draft after reconnect.
        say('Связь восстановлена. Выбери роль повторно, чтобы загрузить актуальные настройки. Несохранённые изменения будут сброшены.', true);
      } else {
        const connection = epoch;
        request('setup').then(snapshot => {
          if (!online || dialog.open || connection !== epoch) return;
          get('device-summary').textContent = snapshot.profile ? 'Профиль сохранён · ' + snapshot.profile.alias : 'Нет сохранённого профиля';
        }).catch(() => { if (online && !dialog.open && connection === epoch) get('device-summary').textContent = 'Не удалось прочитать профиль'; });
      }
      update();
    },
  };
}
