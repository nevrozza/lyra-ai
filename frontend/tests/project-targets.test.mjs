import test from 'node:test';
import assert from 'node:assert/strict';
import {projectTargets} from '../src/client/project-targets.ts';
test('project target selection works without slot zero and never borrows another project grant',()=>{
 const status={workspace_access:true,projects:[{id:'p',enabled:true,worker_nodes:['pc:b'],api_grants:['api:c']},{id:'other',enabled:true,worker_nodes:[],api_grants:[]}],
 execution_nodes:[{id:'pc:b',name:'PC',kind:'computer',execution_enabled:true,project_ids:['p','other']},{id:'api:c',name:'API',kind:'api',execution_enabled:true,project_ids:['p','other']}],
 compute_nodes:[{slot:1,node_id:'pc:b',online:true,compute_status:{ollama:{catalog:{names:['local']}},rustingstrata:{catalog:{names:['local']}},inference_model_labels:{local:'Fast'}}}],
 api_connections:[{id:'api:c',models:['cloud']}]};
 assert.deepEqual(projectTargets(status,'p').map(n=>[n.id,n.models]),[['pc:b',['local','rustingstrata::local']],['api:c',['cloud']]]);
 assert.equal(projectTargets(status,'other').length,0);
 status.compute_nodes=[];assert.deepEqual(projectTargets(status,'p').map(n=>n.id),['api:c']);
 status.workspace_access=false;assert.deepEqual(projectTargets(status,'p'),[]);
 assert.deepEqual(projectTargets(undefined,'p'),[]);
});

test('slot zero has no implicit project permission',()=>{
 const status={workspace_access:true,projects:[{id:'p',enabled:true,worker_nodes:[]}],execution_nodes:[{id:'pc:first',kind:'computer',name:'PC',execution_enabled:true,project_ids:['p']}],compute_nodes:[{slot:0,node_id:'pc:first',online:true,compute_status:{ollama:{catalog:{names:['local']}}}}]};
 assert.deepEqual(projectTargets(status,'p'),[]);
 status.projects[0].worker_nodes=['pc:first'];
 assert.equal(projectTargets(status,'p')[0].id,'pc:first');
});

test('Chat capability is specific to each node, without changing Work availability',()=>{
 const status={workspace_access:true,projects:[{id:'p',enabled:true,worker_nodes:['pc:a','pc:b'],api_grants:['api:c']}],execution_nodes:[{id:'pc:a',kind:'computer',name:'A',execution_enabled:true,project_ids:['p']},{id:'pc:b',kind:'computer',name:'B',execution_enabled:true,project_ids:['p']},{id:'api:c',kind:'api',name:'API',execution_enabled:true,project_ids:['p']}],compute_nodes:[{slot:0,node_id:'pc:a',online:true,compute_status:{ollama:{catalog:{names:['local']}}}},{slot:4,node_id:'pc:b',online:true,compute_status:{text_stream:true,rustingstrata:{catalog:{names:['example']}}}}],api_connections:[{id:'api:c',models:['cloud']}]};
 const targets=projectTargets(status,'p');
 assert.deepEqual(targets.map(n=>n.id),['pc:a','pc:b','api:c']);
 assert.deepEqual(targets.filter(n=>n.textStream).map(n=>n.id),['pc:b','api:c']);
 assert.deepEqual(targets[1].models,['rustingstrata::example']);
});

test('native WebUI Chat grant alone never enables Work',()=>{
 const status={workspace_access:true,projects:[{id:'p',enabled:true,api_grants:['webui:current']},{id:'other',enabled:true,api_grants:['webui:old']}],execution_nodes:[{id:'webui:current',name:'Open WebUI',kind:'webui',chat_enabled:true,execution_enabled:false,project_ids:['p','other']}],webui_session:{node_id:'webui:current',models:['native-model']}};
 const targets=projectTargets(status,'p');
 assert.deepEqual(targets.map(n=>[n.kind,n.models]),[['webui',['native-model']]]);
 assert.deepEqual(projectTargets(status,'p','work'),[]);
 assert.deepEqual(projectTargets(status,'other'),[]);
 status.webui_session.node_id='webui:replacement';
 assert.deepEqual(projectTargets(status,'p'),[]);
});

test('native Work requires exact session, separate project permission and tested models',()=>{
 const status={workspace_access:true,projects:[{id:'p',enabled:true,api_grants:['webui:current']},{id:'other',enabled:true,api_grants:['webui:current']}],
 execution_nodes:[{id:'webui:current',name:'Open WebUI',kind:'webui',chat_enabled:true,execution_enabled:true,project_ids:['p','other'],chat_project_ids:['p','other']}],
 webui_session:{node_id:'webui:current',models:['tested','untested'],work_models:['tested']}};
 assert.deepEqual(projectTargets(status,'p','chat')[0].models,['tested','untested']);
 assert.deepEqual(projectTargets(status,'p','work'),[]);
 status.projects[0].webui_work_grant='webui:current';
 assert.deepEqual(projectTargets(status,'p','work')[0].models,['tested']);
 assert.deepEqual(projectTargets(status,'other','work'),[]);
 status.webui_session.work_models=[];
 assert.deepEqual(projectTargets(status,'p','work'),[]);
 status.webui_session.work_models=['tested'];
 status.projects[0].api_grants=[];
 assert.deepEqual(projectTargets(status,'p','work'),[]);
});

test('Work uses authoritative API and WebUI node model catalogs without duplicate provider metadata',()=>{
 const status={workspace_access:true,projects:[{id:'p',enabled:true,api_grants:['api:c','webui:w'],webui_work_grant:'webui:w'}],execution_nodes:[{id:'api:c',name:'API',kind:'api',execution_enabled:true,project_ids:['p'],models:['cloud']},{id:'webui:w',name:'WebUI',kind:'webui',execution_enabled:true,chat_enabled:true,project_ids:['p'],models:['tested'],chat_models:['tested','untested']}]};
 assert.deepEqual(projectTargets(status,'p','work').map(n=>n.models),[['cloud'],['tested']]);
 status.execution_nodes[1].models=[];
 assert.deepEqual(projectTargets(status,'p','work').map(n=>n.id),['api:c']);
 status.projects[0].api_grants=[];
 assert.deepEqual(projectTargets(status,'p','work'),[]);
});

test('Compute routing profile filters Chat and Work',()=>{const status={workspace_access:true,projects:[{id:'p',enabled:true,worker_nodes:['pc:b']}],execution_nodes:[{id:'pc:b',name:'PC',kind:'computer',execution_enabled:true,project_ids:['p']}],compute_nodes:[{node_id:'pc:b',online:true,compute_status:{routing_profile:'rustingstrata',ollama:{catalog:{names:['local']}},rustingstrata:{catalog:{names:['local']}}}}]};assert.deepEqual(projectTargets(status,'p','chat')[0].models,['rustingstrata::local']);assert.deepEqual(projectTargets(status,'p','work')[0].models,['rustingstrata::local']);status.compute_nodes[0].compute_status.routing_profile='ollama';assert.deepEqual(projectTargets(status,'p')[0].models,['local']);});
