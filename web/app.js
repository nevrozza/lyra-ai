import { createSessions } from './js/sessions.js';
import { createDevices } from './js/devices.js';
import { startLauncher } from './js/launcher.js';
import { startPairedDevices } from './js/paired-devices.js';
import { requestJson } from './js/api.js';
import { createCommands } from './js/commands.js';
import { createSkills } from './js/skills.js';
import { createMcpServers } from './js/mcp-servers.js';
import { createProjects } from './js/projects.js';
import { initLayout } from './js/layout.js';
import { createModels } from './js/models.js';
import { initRustingStrataModels } from './js/rustingstrata.js';
import { createTelemetry } from './js/telemetry.js';
import { get, initDialogDismissal } from './js/ui.js';
import { createDashboardNotifications } from './js/connection-notifications.js';

initDialogDismissal();

const session = { closed: false, online: false, run: undefined, metrics: undefined };
const uiRevision = document.querySelector('meta[name="lyra-ui-revision"]').content;
const connection = get('connection');
const connectionLabel = document.createTextNode('Подключение');
connection.lastChild.replaceWith(connectionLabel);
let stream;
let needsResync = true;
const notifications = createDashboardNotifications({ retry: () => {
  disconnect();
  connect();
} });

const models = createModels(session, {
  requestMetrics: () => telemetry.scheduleMetrics(0),
});
const sessions = createSessions();
const devices = createDevices();
const commands = createCommands({ openChat: owner => projects.openCommandChat(owner) });
const skills = createSkills();
const mcpServers = createMcpServers();
const projects = createProjects({ onSelection: commands.setSelection });
const telemetry = createTelemetry(session, {
  beginSample: models.beginMemorySample,
  onSample(sample) {
    models.acceptMemorySample(sample);
    models.render(session.metrics.models);
    projects.update(session.online && !session.closed, session.run, session.metrics.inference_models ?? session.metrics.installed_models, session.metrics.inference_model_labels);
  },
});
initRustingStrataModels(() => telemetry.scheduleMetrics(0), models.setLocalModels);

function updateControls(renderModels = true) {
  if (renderModels) models.updateControls();
  telemetry.updateControls();
  commands.setOnline(session.online && !session.closed);
  devices.setOnline(session.online && !session.closed);
  skills.setOnline(session.online && !session.closed, Boolean(session.run?.delegated_model || session.run?.model_action || session.run?.benchmark_running));
  mcpServers.setOnline(session.online && !session.closed);
  projects.update(session.online && !session.closed, session.run, session.metrics?.inference_models ?? session.metrics?.installed_models, session.metrics?.inference_model_labels);
}

function connectionState(value, label, render = true) {
  session.online = value === 'online';
  connection.dataset.state = value;
  connectionLabel.textContent = label;
  if (render) updateControls();
}

function receiveRun(next) {
  const resync = needsResync;
  needsResync = false;
  const wasChanging = models.isMemoryChanging();
  const sessionsUpdated = resync || session.run?.sessions_revision !== next.sessions_revision;
  const commandsUpdated = resync || session.run?.commands_revision !== next.commands_revision;
  const projectsUpdated = resync || session.run?.projects_revision !== next.projects_revision;
  const skillsUpdated = resync || session.run?.skills_revision !== next.skills_revision;
  const mcpServersUpdated = resync || session.run?.mcp_servers_revision !== next.mcp_servers_revision;
  const benchmarkUpdated = resync || session.run?.benchmark_revision !== next.benchmark_revision;
  const metricsUpdated = resync || session.run?.metrics_revision !== next.metrics_revision;
  const delegationChanged = session.run?.delegated_model !== next.delegated_model;
  models.acceptRun(next);
  session.run = next;
  if (metricsUpdated || (wasChanging && !models.isMemoryChanging())) {
    models.refreshMemoryWarning();
  } else if (benchmarkUpdated || delegationChanged) {
    telemetry.scheduleMetrics(0);
  }
  models.render(session.metrics?.models, benchmarkUpdated);
  updateControls(false);
  if (sessionsUpdated) sessions.refresh();
  if (commandsUpdated) commands.refresh();
  if (projectsUpdated) projects.refresh();
  if (resync) skills.refresh();
  else if (skillsUpdated) skills.refreshCatalog();
  if (mcpServersUpdated) mcpServers.refresh();
}

function showClosed() {
  session.closed = true;
  notifications.hostUnavailable(true);
  commands.clear();
  telemetry.showClosed();
  connectionState('closed', 'Остановлена');
  models.showClosed();
  if (document.hidden) disconnect();
}

function connect() {
  if (window.lyraDashboard) {
    // Only the explicit client-project view uses epoch-scoped polling.
    // The permanent local dashboard keeps its ordinary event stream.
    const controller = new AbortController();
    stream = { close: () => controller.abort() };
    (async () => {
      let previous, previousEpoch, offlineReadAt = 0, offlineShown = false, previousReadable;
      const scope = window.lyraDashboard;
      const enterOffline = hostReachable => {
        scope.offline();
        previous = previousEpoch = undefined;
        needsResync = true;
        if (!offlineShown || previousReadable !== scope.readable) {
          offlineShown = true;
          previousReadable = scope.readable;
          offlineReadAt = 0;
          session.run = undefined;
          session.closed = false;
          connectionState('waiting', scope.readable ? 'Клиент не в сети' : 'Сопряжение изменилось');
        }
        if (hostReachable && scope.readable && Date.now() >= offlineReadAt) {
          offlineReadAt = Date.now() + 3000;
          void projects.refresh();
        } else if (hostReachable && !scope.readable) projects.clearDeviceHistory();
      };
      while (!controller.signal.aborted) {
        let hostReachable = false;
        // Bound each poll so a half-open connection cannot leave the modal
        // waiting forever. Cancelling a view also cancels its pending read.
        const poll = new AbortController();
        const abort = () => poll.abort();
        controller.signal.addEventListener('abort', abort, { once: true });
        const deadline = setTimeout(abort, 6000);
        try {
          const connected = await scope.synchronize(poll.signal, status => {
            if (controller.signal.aborted) return;
            hostReachable = true;
            notifications.hostAvailable();
            notifications.observeDevice(status);
          });
          if (controller.signal.aborted) break;
          if (!connected) {
            enterOffline(true);
          } else {
            const epoch = scope.epoch;
            if (previousEpoch !== epoch) {
              needsResync = true;
              session.run = undefined;
              connectionState('waiting', 'Подключение клиента');
            }
            const response = await fetch('/dashboard/snapshot', { signal: poll.signal });
            if (!response.ok) throw new Error('Dashboard unavailable');
            const body = await response.text();
            if (controller.signal.aborted) break;
            const next = JSON.parse(body);
            if (next.closed || !scope.activate(epoch)) throw new Error('Client disconnected');
            offlineShown = false;
            if (body !== previous || previousEpoch !== epoch || !session.online) {
              previous = body;
              previousEpoch = epoch;
              acceptSnapshot(next);
            }
          }
        } catch {
          if (!controller.signal.aborted) {
            if (!hostReachable) notifications.hostUnavailable();
            enterOffline(hostReachable);
          }
        } finally {
          clearTimeout(deadline);
          controller.signal.removeEventListener('abort', abort);
        }
        if (!controller.signal.aborted) await new Promise(resolve => setTimeout(resolve, 500));
      }
    })();
    return;
  }
  stream = new EventSource('/events');
  stream.onopen = () => {
    if (!session.closed) {
      // Refresh catalogs against the first authoritative event, not twice
      // (on open and on the initial revision snapshot).
      needsResync = true;
      // Do not enable actions using the previous connection's snapshot.
      connectionState('waiting', 'Подключение');
    }
  };
  stream.onerror = () => {
    notifications.hostUnavailable(session.closed);
    if (!session.closed) connectionState('waiting', 'Переподключение');
  };
  stream.onmessage = event => acceptSnapshot(JSON.parse(event.data));
}

function acceptSnapshot(next) {
    if (next.closed) {
      showClosed();
      return;
    }
    if (next.ui_revision && next.ui_revision !== uiRevision) {
      disconnect();
      window.location.reload();
      return;
    }
    notifications.hostAvailable();
    const restarted = session.closed;
    session.closed = false;
    if (restarted || !session.online) {
      needsResync = true;
      connectionState('online', 'Подключено', false);
    }
    receiveRun(next);
    if (restarted) telemetry.resume();
}

function disconnect() {
  stream?.close();
  stream = undefined;
}

document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    // Keep the event stream open until Quit, even with telemetry polling paused.
    if (session.closed) disconnect();
    telemetry.pause();
  } else {
    if (!stream) connect();
    if (session.online && !session.closed) commands.refresh();
    telemetry.resume();
  }
});

setInterval(() => {
  if (session.closed || document.hidden) return;
  models.tick();
  if (session.online) sessions.tick();
}, 1_000);

initLayout();
if (!window.lyraDashboard) { startLauncher(); startPairedDevices(requestJson, notifications.observeDevice); }
connect();
telemetry.scheduleMetrics(0);
