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
