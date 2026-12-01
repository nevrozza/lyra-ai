// Saved history rendering and disclosure/scroll state. No network or chat selection here.
import { copyButton, element, oneDecimal, whole } from './ui.js';
import { renderMarkdown } from './markdown.js';
import { renderSavedTool } from './tool-preview.js';

// Group tool calls and intermediate reasoning, but keep skill notices and
// visible messages as chronological boundaries. Reasoning alone is not a tool batch.
export function groupChatHistory(entries) {
  const blocks = [];
  let activity = [];
  const flush = () => {
    if (activity.length > 1 && activity.some(message => message.tool)) {
      blocks.push({ kind: 'activity', entries: activity });
    } else {
      for (const message of activity) blocks.push({ kind: message.tool ? 'tool' : 'message', message });
    }
    activity = [];
  };
  for (const message of entries) {
    if (message.tool || (message.role === 'assistant' && !message.text?.trim() && message.thinking)) {
      activity.push(message);
    } else {
      flush();
      blocks.push({ kind: 'message', message });
    }
  }
  flush();
  return blocks;
}

export function activityOpen(active, manual) {
  return manual ?? active;
}

export function createProjectHistory({ messages, empty, chatScroll, modelLabel }) {
  const expandedDetails = new Set();
  const activityOverrides = new Map();
  let renderedChatId;
  let animateNextHistory = false;

  function detail(key, className, summary) {
    const node = element('details', '');
    node.className = className;
    node.dataset.detailKey = key;
    node.append(summary);
    node.open = expandedDetails.has(key);
    return node;
  }

  function thinkingDetail(message, key) {
    const summary = element('summary', message.model ? `Размышления · ${modelLabel(message.model)}` : 'Размышления модели');
    const node = detail(key, 'project-thinking', summary);
    node.append(element('p', message.thinking));
    if (!message.text?.trim()) appendUsage(node, message);
    return node;
  }

  function toolDetail(message) {
    const tool = message.tool;
    const summary = element('summary', '');
    const label = element('span', '');
    label.className = 'project-tool-label';
    const name = element('span', tool.name);
    name.className = 'project-tool-name';
    label.append(name);
    if (tool.target) {
      const target = element('span', tool.target);
      target.className = 'project-tool-target';
      target.title = tool.target;
      label.append(target);
    }
    const statuses = {
      pending: ['…', 'Ожидает результата'], ok: ['✓', 'Готово'],
      error: ['×', 'Ошибка'], cancelled: ['–', 'Остановлено'], unknown: ['?', 'Неизвестно'],
    };
    const [mark, status] = statuses[tool.status] ?? statuses.unknown;
    const indicator = element('span', mark);
    indicator.className = 'project-tool-indicator';
    indicator.title = status;
    indicator.setAttribute('aria-label', status);
    indicator.setAttribute('role', 'img');
    summary.append(label);
    const elapsed = Number.isFinite(tool.finished_at) && Number.isFinite(message.timestamp) ? tool.finished_at - message.timestamp : null;
    if (elapsed != null && elapsed >= 0) {
      const timing = element('span', elapsed < 1000 ? elapsed + ' мс' : oneDecimal.format(elapsed / 1000) + ' с');
      timing.className = 'project-tool-duration';
      timing.title = 'От записи вызова до результата';
      summary.append(timing);
    }
    summary.append(indicator);
    const node = detail('tool:' + tool.id, 'project-tool', summary);
    node.dataset.status = tool.status;
    // Do not create large argument/result DOM nodes until this action is opened.
    const populate = () => {
      if (!node.open || node.querySelector('.project-tool-body')) return;
      const body = element('div', '');
      body.className = 'project-tool-body';
      appendMessageTime(body, message);
      appendUsage(body, message);
      renderSavedTool(body, tool, (summary) => detail('technical:' + tool.id, 'tool-technical', summary));
      node.append(body);
    };
    node.addEventListener('toggle', populate);
    populate();
    return node;
  }

  function renderActivity(block, active) {
    const item = element('li', '');
    item.dataset.role = 'activity';
    const entries = block.entries;
    const tools = entries.filter(message => message.tool);
    const count = entries.length;
    const key = 'activity:' + tools[0].tool.id;
    item.dataset.historyKey = key;
    item.dataset.historyContent = JSON.stringify([entries, entries.map(message => modelLabel(message.model))]);
    const summary = element('summary', '');
    const name = element('span', `Действия · ${count}`);
    name.className = 'project-activity-label';
    summary.append(name);
    const pending = tools.filter(entry => entry.tool.status === 'pending').length;
    const errors = tools.filter(entry => entry.tool.status === 'error').length;
    if (pending || errors || tools.length) {
      const status = element('span', [pending && `В работе: ${pending}`, errors && `Ошибки: ${errors}`, !pending && !errors && `${tools.length} инструментов`].filter(Boolean).join(' · '));
      status.className = 'project-activity-status';
      if (errors) status.dataset.error = 'true';
      summary.append(status);
    }
    const node = detail(key, 'project-activity', summary);
    node.open = activityOpen(active, activityOverrides.get(key));
    node.dataset.initialOpen = String(node.open);
    const rows = element('div', '');
    rows.className = 'project-activity-rows';
    for (const [index, message] of entries.entries()) {
      if (message.tool) rows.append(toolDetail(message));
      else rows.append(thinkingDetail(message, key + ':thinking:' + index));
    }
    node.append(rows);
    item.append(node);
    return item;
  }

  function renderHistory({ chatId, entries, working, emptyText, scrollToEnd = false }) {
    empty.hidden = entries.length > 0 || working;
    empty.textContent = emptyText;
    messages.hidden = !entries.length;
    // Snapshot open states before replacing history. Keep the outer and inner
    // disclosures independent even while tool results stream in.
    expandedDetails.clear();
    const switched = renderedChatId !== chatId;
    if (switched) animateNextHistory = true;
    const previousItems = new Map();
    if (!switched) {
      for (const item of messages.children) {
        if (item.dataset.historyKey) previousItems.set(item.dataset.historyKey, item);
      }
      for (const node of messages.querySelectorAll('details[data-detail-key]')) {
        const key = node.dataset.detailKey;
        if (node.classList.contains('project-activity')) {
          // Only a user change becomes an override; an automatic open
          // must not keep a finished batch expanded on the next render.
          if (String(node.open) !== node.dataset.initialOpen) activityOverrides.set(key, node.open);
        } else if (node.open) expandedDetails.add(key);
      }
    } else {
      activityOverrides.clear();
    }
    renderedChatId = chatId;
    const blocks = groupChatHistory(entries);
    const nextItems = blocks.map((block, index) => {
      if (block.kind === 'activity') return renderActivity(block, working && index === blocks.length - 1);
      const message = block.message;
      const item = element('li', '');
      if (block.kind === 'tool') {
        item.dataset.role = 'tool';
        item.dataset.historyKey = 'activity:' + message.tool.id;
        item.dataset.historyContent = JSON.stringify([message]);
        item.append(toolDetail(message));
        return item;
      }
      if (message.role === 'assistant' && !message.text?.trim() && message.thinking) {
        item.dataset.role = 'thinking';
        item.dataset.historyKey = `thinking:${message.timestamp ?? 'unknown'}:${index}`;
        item.dataset.historyContent = JSON.stringify([message, modelLabel(message.model)]);
        item.append(thinkingDetail(message, item.dataset.historyKey));
        return item;
      }
      item.dataset.role = message.role;
      item.dataset.origin = message.origin ?? '';
      item.dataset.historyKey = message.request_id ? 'request:' + message.request_id
        : `message:${message.role}:${message.timestamp ?? 'unknown'}:${index}`;
      item.dataset.historyContent = JSON.stringify([message, modelLabel(message.model)]);
      appendMessageTime(item, message);
      const label = message.role === 'assistant' ? (modelLabel(message.model) || 'Lyra')
        : { orchestrator: 'Оркестратор', lyra: 'Lyra · Следующий шаг' }[message.origin] ?? '';
      if (label) item.append(element('strong', label));
      if (message.thinking) {
        item.append(thinkingDetail(message, `message:${message.timestamp ?? 'unknown'}:${index}`));
      }
      if (message.text) {
        item.append(message.role === 'assistant' || message.role === 'user'
          ? renderMarkdown(message.text) : element('p', message.text));
        if (message.role === 'assistant') appendUsage(item, message);
        if (message.role === 'assistant' || message.role === 'user') item.append(copyButton(() => message.text));
      }
      return item;
    });
    const enteringChat = animateNextHistory && nextItems.length > 0;
    if (enteringChat) animateNextHistory = false;
    const reconciled = nextItems.map(next => {
      const previous = previousItems.get(next.dataset.historyKey);
      if (!previous) {
        if (!enteringChat && !switched) next.classList.add('project-message-enter');
        return next;
      }
      const oldActivity = previous.querySelector(':scope > .project-activity');
      const newActivity = next.querySelector(':scope > .project-activity');
      if (oldActivity && newActivity) {
        // Keep the disclosure itself mounted so automatic close/open can
        // animate even when a new result changes its children.
        if (previous.dataset.historyContent !== next.dataset.historyContent) {
          oldActivity.replaceChildren(...newActivity.children);
          previous.dataset.historyContent = next.dataset.historyContent;
        }
        oldActivity.dataset.initialOpen = newActivity.dataset.initialOpen;
        if (oldActivity.open !== newActivity.open) oldActivity.open = newActivity.open;
        return previous;
      }
      return previous.dataset.historyContent === next.dataset.historyContent ? previous : next;
    });
    // Reconcile in place; appending all existing nodes would restart CSS
    // animations and discard focus on every history poll.
    for (const [index, item] of reconciled.entries()) {
      if (messages.children[index] !== item) messages.insertBefore(item, messages.children[index] ?? null);
    }
    while (messages.children.length > reconciled.length) messages.lastElementChild.remove();
    if (enteringChat) {
      messages.classList.remove('project-chat-enter');
      void messages.offsetWidth;
      messages.classList.add('project-chat-enter');
    }
    if (scrollToEnd || switched || enteringChat) chatScroll.goToEnd();
    else chatScroll.changed();
  }

  return renderHistory;
}

export function usageLabel(usage) {
  if (!usage) return '';
  return [
    Number.isFinite(usage.input_tokens) ? 'Вход: ' + whole.format(usage.input_tokens) : '',
    Number.isFinite(usage.output_tokens) ? 'Выход: ' + whole.format(usage.output_tokens) : '',
  ].filter(Boolean).join(' · ');
}

function appendUsage(item, message) {
  const label = usageLabel(message.usage);
  if (!label) return;
  const node = element('small', label + ' ток.');
  node.className = 'project-message-usage';
  node.title = 'По отчёту модели за одну генерацию; вход включает кэшированные токены.';
  item.append(node);
}

function appendMessageTime(item, message) {
  if (message.timestamp == null) return;
  const date = new Date(message.timestamp);
  if (Number.isNaN(date.getTime())) return;
  const time = element('time', date.toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' }));
  time.className = 'project-message-time';
  time.dateTime = date.toISOString();
  const full = date.toLocaleString('ru-RU');
  const end = message.tool?.finished_at == null ? null : new Date(message.tool.finished_at);
  time.title = end && !Number.isNaN(end.getTime())
    ? `Вызов: ${full}\nРезультат: ${end.toLocaleString('ru-RU')}`
    : full;
  time.setAttribute('aria-label', time.title);
  item.append(time);
}

