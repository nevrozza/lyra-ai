import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const context = vm.createContext({});
const source = readFileSync(new URL('../js/projects.js', import.meta.url), 'utf8');
vm.runInContext(source.replace(/^import .*;\s*$/gm, '').replace(/export function /g, 'function '), context);

test('new top-level chats and groups appear first, steps stay in ascending order', () => {
  const chats = [
    { id: 2 }, { id: 10, group: { id: 3 } }, { id: 4, group: { id: 3 } },
    { id: 8 }, { id: 7, group: { id: 6 } }, { id: 12, group: { id: 6 } },
  ];
  assert.deepEqual(chats.sort(context.compareTreeChats).map(chat => chat.id), [8, 7, 12, 4, 10, 2]);
});

test('creation target is independent of the selected chat and includes group only when needed', () => {
  assert.equal(JSON.stringify(context.projectCreationTarget({ id: 12 })), '{"project_id":12}');
  assert.equal(JSON.stringify(context.projectCreationTarget({ id: 22 }, { id: 9 })), '{"project_id":22,"group_id":9}');
});

test('project header toggles its own branch without changing selection', () => {
  const body = source.match(/heading\.onclick = \(\) => \{([^]*?)\n      \};/)[1];
  const collapsedProjects = new Set();
  const project = { id: 22 };
  let applied = 0, updated = 0;
  const click = new Function('collapsedProjects', 'project', 'chats', 'applyProjectCollapsed', 'updateControls', body);
  const toggle = chats => click(collapsedProjects, project, chats, () => applied++, () => updated++);
  toggle([{}]);
  assert.equal(collapsedProjects.has(22), true);
  toggle([{}]);
  assert.equal(collapsedProjects.has(22), false);
  toggle([]);
  assert.equal(applied, 2);
  assert.equal(updated, 2);
  assert.doesNotMatch(body, /\bselect\(|\bprojectId\b|\bchatId\b/);
  assert.match(source, /heading\.setAttribute\('aria-expanded', String\(!closed\)\)/);
  assert.match(source, /branch\.inert = closed/);
});

test('project and group menus own creation; archive view cannot create', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  assert.doesNotMatch(html, /id="new-project-(chat|task)"/);
  assert.doesNotMatch(source, /get\('new-project-(chat|task)'\)/);
  const actions = source.match(/if \(!project\.archived && !archived\) \{([^]*?)\n      \}/)[1];
  const visible = (chat, group, archiveView, models) => {
    const entries = [];
    const add = (label, handler, disabled = false) => entries.push({ label, handler, disabled });
    const calls = [];
    new Function('chat', 'group', 'archiveView', 'project', 'installedModels', 'run', 'add', 'openChatForm', 'openTaskForm', 'busy', actions)(
      chat, group, archiveView, { id: 22 }, models, undefined, add,
      (_chat, project, group) => calls.push(context.projectCreationTarget(project, group)),
      (project, group) => calls.push(context.projectCreationTarget(project, group)), false,
    );
    const creation = entries.filter(e => e.label === 'Новый чат' || e.label === 'Новая задача');
    for (const item of creation) if (!item.disabled) item.handler();
    return { creation, calls };
  };
  const root = visible(undefined, undefined, false, ['model']);
  assert.equal(root.creation.length, 2);
  assert.equal(JSON.stringify(root.calls), '[{"project_id":22},{"project_id":22}]');
  const grouped = visible(undefined, { id: 9 }, false, ['model']);
  assert.equal(JSON.stringify(grouped.calls), '[{"project_id":22,"group_id":9},{"project_id":22,"group_id":9}]');
  assert.equal(visible(undefined, undefined, false, []).creation[1].disabled, true);
  assert.equal(visible(undefined, undefined, true, ['model']).creation.length, 0);
  assert.equal(visible({ id: 42 }, undefined, false, ['model']).creation.length, 0);
  assert.match(source, /save\('\/projects\/tasks', \{\s*\.\.\.projectCreationTarget\(project, group\)/);
  assert.match(source, /project_session_id: chat\.id \} : projectCreationTarget\(project, group\)/);
});

test('task diagnostics only display recorded evidence', () => {
  assert.equal(context.taskDetailLines({}).length, 0);
  const lines=context.taskDetailLines({
    model_reason:'Fits scope',
    dispatch:{reason:'resident_model_preference',context_tokens:8192,context_source:'manual'},
    diagnostics:{stop_reason:'length',truncated:true,work:{confirmation:'unconfirmed',confirmed_mutations:2,context:{last_input:7000,observed:8192,elapsed_ms:2000}}}
  }).join('\n');
  assert.match(lines,/Fits scope/);
  assert.match(lines,/8192/);
  assert.match(lines,/length/);
  assert.match(lines,/7000/);
  assert.match(lines,/unconfirmed/);
});

test('recovery targets original task and never retries cancelled or archived work', () => {
  const project={id:1};
  const owner={id:2,job:{status:'interrupted',chat_session_id:9}};
  assert.equal(JSON.stringify(context.recoveryTarget(project,owner,'  finish  ')),JSON.stringify({project_id:1,project_session_id:2,fresh_chat:true,prompt:'finish'}));
  for(const status of ['cancelled','running','completed','blocked','failed']) {
    assert.equal(context.recoveryTarget(project,{...owner,job:{status}},'finish'),null);
  }
  assert.equal(context.recoveryTarget({...project,archived:true},owner,'finish'),null);
  assert.equal(context.recoveryTarget(project,owner,'  '),null);
});

test('chat progress only claims model output after generation starts', () => {
  for (const phase of [undefined, 'preparing', 'preparing_provider', 'connecting_workspace', 'preparing_pi', 'starting_pi', 'awaiting_provider', 'awaiting_first_token', 'finishing']) {
    assert.notEqual(context.delegationProgress(phase), 'Модель отвечает…');
  }
  assert.equal(context.delegationProgress('generating'), 'Модель отвечает…');
  assert.match(context.delegationProgress('connecting_workspace'), /клиента/);
  assert.match(context.delegationProgress('awaiting_first_token'), /первый токен/);
});
