import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const read = path => readFileSync(new URL('../../' + path, import.meta.url), 'utf8');
const client = 'crates/lyra-client/src/paired-client/';
const html = read(client + 'index.html');
const js = read(client + 'app.js');

class Node {
  constructor(tag = 'div') { this.tag = tag; this.children = []; this.dataset = {}; this.value = ''; this.hidden = false; this.attributes = {}; this.scrollTop = 0; this.textContent = ''; }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  get lastChild() { return this.children.at(-1); }
  setAttribute(name, value) { this.attributes[name] = value; }
  querySelectorAll(selector) {
    return this.children.flatMap(child => [
      ...(selector === '.model-catalog' && child.className === 'model-catalog' ? [child] : []),
      ...child.querySelectorAll(selector)
    ]);
  }
}
function fixture(saved) {
  const elements = new Map([...html.matchAll(/\bid="([^"]+)"/g)].map(m => [m[1], new Node()]));
  const get = id => { assert.ok(elements.has(id), 'Missing element: ' + id); return elements.get(id); };
  get('pairing-port').value = '8789';
  const shell = new Node();
  const tabs = ['projects','system','connection','overview'].map(view => {
    const node = new Node('button'); node.dataset.clientTab = view; return node;
  });
  const engines = ['ollama','rusting_strata'].flatMap(engine => ['start','stop'].map(action => {
    const node = new Node('button'); node.dataset = {engine,action}; return node;
  }));
  const document = { createElement: tag => new Node(tag), querySelector: () => shell, querySelectorAll: selector => selector === '[data-client-tab]' ? tabs : engines };
  const ctx = vm.createContext({document, $: get, error() {}, statusPoll: () => async () => {}, sessionStorage: {getItem: () => saved, setItem() {}}});
  vm.runInContext(js, ctx);
  return {ctx, get, shell, tabs, engines};
}
const state = (overrides = {}) => ({transport:'not_paired', endpoint:'http://127.0.0.1:8787/mcp', access:false, projects:[], synced:{}, project_approvals:[], approvals:[], ...overrides});

test('both client pages use real shared dashboard components and keep all JS ids', () => {
  for (const [page, script] of [[html,js],[read('web/network-dashboard.html'),read('web/network-dashboard.js')]]) {
    assert.match(page, /href="\/style\.css"/);
    assert.match(page, /href="\/client\.css"/);
    assert.match(page, /class="panel-header"/);
    const ids = [...page.matchAll(/\bid="([^"]+)"/g)].map(m=>m[1]);
    assert.equal(new Set(ids).size, ids.length);
    for (const m of script.matchAll(/\$\("([^"]+)"\)/g)) assert.ok(ids.includes(m[1]), m[1]);
  }
  assert.match(read(client + 'http.rs'), /include_str!\(concat!\(env!\("CARGO_MANIFEST_DIR"\), "\/\.\.\/\.\.\/web\/app\.css"\)\)/);
  assert.match(read('desktop/macos/main.swift'), /return path == "\/" \|\| path == "\/viewer"/);
});
test('unpaired client opens connection and only accepts a valid private address', () => {
  const {ctx,get,shell} = fixture();
  ctx.renderStatus(state());
  assert.equal(shell.dataset.clientView, 'connection');
  assert.equal(get('pairing').hidden, false);
  assert.equal(get('pair-form').hidden, true);
  assert.equal(get('probe').disabled, true);
  get('pairing-ip').value = '192.168.1.10';
  ctx.renderPairing();
  assert.equal(get('probe').disabled, false);
  get('pairing-ip').value = '8.8.8.8';
  ctx.renderPairing();
  assert.equal(get('probe').disabled, true);
});
test('paired client shows projects, approval count and preserves selected tab', () => {
  const {ctx,get,shell,tabs} = fixture();
  ctx.renderStatus(state({transport:'ready',compute_endpoint:'192.168.1.10:8789',projects:[{id:'p',name:'Project',root:'/Users/me/Code/project',enabled:true}],project_approvals:[{id:'r',root:'/tmp/project'}]}));
  assert.equal(shell.dataset.clientView, 'projects');
  assert.equal(get('pairing').hidden, true);
  assert.equal(get('client-approval-count').textContent, '1');
  tabs[1].onclick();
  ctx.renderStatus(state({transport:'reconnecting',compute_endpoint:'192.168.1.10:8789'}));
  assert.equal(shell.dataset.clientView, 'system');
  assert.equal(get('connection').dataset.state, 'waiting');
});
test('CPU changes do not replace the model list; unavailable state clears sensitive visible config', () => {
  const {ctx,get} = fixture();
  const snapshot = {hardware:{cpu_percent:10},ollama:{catalog:{names:['model'],total:1}},rustingstrata:{catalog:{names:[],total:0}}};
  ctx.renderStatus(state({transport:'ready',compute_endpoint:'192.168.1.10:8789',compute_status:snapshot}));
  const card = get('compute-models').children[0];
  ctx.renderResources({...snapshot,hardware:{cpu_percent:20}});
  assert.equal(get('compute-models').children[0], card);
  get('config').textContent = 'test-secret';
  ctx.unavailable();
  assert.equal(get('config').textContent, '');
  assert.equal(get('config').hidden, true);
  assert.equal(get('show-token').disabled, true);
  assert.equal(get('add-project').disabled, true);
});

test('manual reconnect is available only for a safe saved pairing', () => {
  const {ctx,get} = fixture();
  ctx.renderStatus(state());
  assert.equal(get('reconnect').disabled, true);
  ctx.renderStatus(state({transport:'reconnecting',compute_endpoint:'192.168.1.10:8789'}));
  assert.equal(get('reconnect').disabled, false);
  ctx.renderStatus(state({transport:'stopped',compute_endpoint:'192.168.1.10:8789',failed_cleanup:true}));
  assert.equal(get('reconnect').disabled, true);
});

test('workspace access has no routine toggle and only exposes recovery when blocked', () => {
  const {ctx,get} = fixture();
  assert.ok(!html.includes('id="access"'));
  ctx.renderStatus(state({transport:'ready',compute_endpoint:'192.168.1.10:8789',access:true}));
  assert.equal(get('restore-access').hidden, true);
  ctx.renderStatus(state({transport:'ready',compute_endpoint:'192.168.1.10:8789',access:false}));
  assert.equal(get('restore-access').hidden, false);
  ctx.renderStatus(state({transport:'stopped',compute_endpoint:'192.168.1.10:8789',failed_cleanup:true}));
  assert.equal(get('restore-access').hidden, true);
});
