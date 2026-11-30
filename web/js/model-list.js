import { element, get } from './ui.js';

const aiActionLabels = {
  load: 'ИИ загрузил модель',
  pin: 'ИИ закрепил модель в памяти',
  unpin: 'ИИ снял закрепление',
  unload: 'ИИ выгрузил модель',
  request: 'ИИ отправил запрос модели',
  description: 'ИИ изменил описание модели',
};

export function createModelList({ selectModel, statusFor, labelFor = name => name, rolesFor = () => [] }) {
  const modelList = get('model-list');
  let modelRows = new Map();

  function render(names, loaded, selectedModel, live, provider = 'Ollama') {
    const installed = names ?? [];
    if (installed.length !== modelRows.size || installed.some((name, index) => name !== [...modelRows.keys()][index])) {
      modelRows = new Map(installed.map((name) => {
        const row = element('li', '');
        const button = element('button', '');
        const modelName = element('span', labelFor(name));
        modelName.className = 'list-model-name';
        const identity = element('span', '');
        identity.className = 'list-model-identity';
        const robot = get('model-ai-icon').content.firstElementChild.cloneNode(true);
        const robotTitle = robot.querySelector('title');
        const badge = element('span', '');
        badge.className = 'list-model-status';
        const statusLine = element('span', '');
        statusLine.className = 'list-model-state';
        const dot = element('span', '');
        dot.className = 'model-dot';
        dot.setAttribute('aria-hidden', 'true');
        const status = element('span', '');
        const pin = get('model-pin-icon').content.firstElementChild.cloneNode(true);
        const detail = element('span', '');
        detail.className = 'list-model-detail';
        button.type = 'button';
        statusLine.append(dot, status, pin);
        badge.append(statusLine, detail);
        const roles = element('span', '');
        roles.className = 'list-model-roles';
        identity.append(modelName, robot, roles);
        button.append(identity, badge);
        button.addEventListener('click', () => selectModel(name));
        row.append(button);
        return [name, { row, button, modelName, dot, status, pin, detail, robot, robotTitle, roles }];
      }));
      modelList.replaceChildren(...Array.from(modelRows.values(), ({ row }) => row));
    }
    for (const [name, { button, modelName, dot, status, pin, detail, robot, robotTitle, roles }] of modelRows) {
      modelName.textContent = labelFor(name);
      const roleLabel = rolesFor(name).join(' · ');
      if (roles.textContent !== roleLabel) roles.textContent = roleLabel;
      roles.hidden = !roleLabel;
      button.title = [labelFor(name), roleLabel, statusFor(name, loaded).detail].filter(Boolean).join(' · ');
      const selected = name === selectedModel;
      const view = statusFor(name, loaded);
      button.setAttribute('aria-pressed', String(selected));
      dot.dataset.state = view.mode;
      if (status.textContent !== view.label) status.textContent = view.label;
      pin.toggleAttribute('hidden', view.mode !== 'resident' || !view.pinned);
      const aiLabel = Object.hasOwn(aiActionLabels, view.aiAction) ? aiActionLabels[view.aiAction] : '';
      robot.toggleAttribute('hidden', !aiLabel);
      if (robotTitle.textContent !== aiLabel) {
        robotTitle.textContent = aiLabel;
        robot.setAttribute('aria-label', aiLabel);
      }
      detail.hidden = !view.detail;
      if (detail.textContent !== view.detail) detail.textContent = view.detail;
    }
    modelList.hidden = installed.length === 0;
    const message = get('model-list-message');
    message.hidden = live !== null && installed.length > 0;
    message.dataset.state = live === undefined ? 'loading' : live === null ? 'error' : 'empty';
    get('model-list-message-title').textContent = live === undefined ? 'Загружаем модели' : live === null ? `${provider} недоступна` : 'Нет локальных моделей';
    get('model-list-message-text').textContent = live === undefined ? `Ожидаем данные ${provider}.` :
      live === null ? `Проверь, запущена ли ${provider}.` : provider === 'Ollama' ? 'Добавь модель с помощью ollama pull.' : 'Подключи GGUF в настройках движка.';
  }

  return {
    render,
    setDisabled(disabled) {
      for (const { button } of modelRows.values()) button.disabled = disabled;
    },
    refreshCountdown(names, loaded, selectedModel, live, provider) {
      if ([...modelRows.values()].some(({ dot, detail }) => dot.dataset.state === 'resident' && !detail.hidden)) {
        render(names, loaded, selectedModel, live, provider);
      }
    },
  };
}
