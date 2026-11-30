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
  let structureKey;

  function render(names, loaded, selectedModel, live, provider = 'Ollama', sections) {
    const installed = names ?? [];
    const key = JSON.stringify([installed, sections?.map(section => [section.title, section.names, section.live === null ? 'offline' : section.live === undefined ? 'loading' : 'online'])]);
    if (structureKey !== key) {
      structureKey = key;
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
      if (sections) {
        modelList.replaceChildren(...sections.flatMap(section => {
          const heading = element('li', '');
          heading.className = 'model-list-section';
          const status = section.live === null ? (section.names.length ? 'Нет связи · кэш' : 'Нет связи') : section.live === undefined ? 'Загрузка…' : section.names.length ? String(section.names.length) : 'Нет моделей';
          const detail = element('span', status);
          detail.className = 'secondary';
          heading.append(element('span', section.title), detail);
          return [heading, ...section.names.map(name => modelRows.get(name).row)];
        }));
      } else {
        modelList.replaceChildren(...Array.from(modelRows.values(), ({ row }) => row));
      }
    }
    for (const [name, { button, modelName, dot, status, pin, detail, robot, robotTitle, roles }] of modelRows) {
      modelName.textContent = labelFor(name);
      const roleLabel = rolesFor(name).join(' · ');
      if (roles.textContent !== roleLabel) roles.textContent = roleLabel;
      roles.hidden = !roleLabel;
      const selected = name === selectedModel;
      const view = statusFor(name, loaded);
      button.title = [labelFor(name), roleLabel, view.label, view.detail].filter(Boolean).join(' · ');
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
    modelList.hidden = !sections && installed.length === 0;
    const message = get('model-list-message');
    message.hidden = Boolean(sections) || (live !== null && installed.length > 0);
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
    refreshCountdown(names, loaded, selectedModel, live, provider, sections) {
      if ([...modelRows.values()].some(({ dot, detail }) => dot.dataset.state === 'resident' && !detail.hidden)) {
        render(names, loaded, selectedModel, live, provider, sections);
      }
    },
  };
}
