import test from 'node:test';
import assert from 'node:assert/strict';
import {clientPathAllowed} from '../src/client/api-paths.ts';

test('API concurrency uses the exact owner write route',()=>{
 assert.equal(clientPathAllowed('/local/api-connections/concurrency',true),true);
 assert.equal(clientPathAllowed('/local/api-connections/concurrency',false),false);
 assert.equal(clientPathAllowed('/local/api-connections/concurrency?max_slots=8',true),false);
});

test('archive lifecycle uses the exact owner POST route',()=>{
 assert.equal(clientPathAllowed('/local/project-archive',true),true);
 assert.equal(clientPathAllowed('/local/project-archive',false),false);
 assert.equal(clientPathAllowed('/local/project-chat',true),true);
 assert.equal(clientPathAllowed('/local/projects/example/disable',true),false);
 for(const path of ['/local/project-archive/','/local/project-archive?x=1','/local/project-archive/delete','https://example.com/local/project-archive','/mcp','/local/unknown']){
  assert.equal(clientPathAllowed(path,true),false);
  assert.equal(clientPathAllowed(path,false),false);
 }
});

test('MCP wait diagnostics is an exact owner GET route',()=>{
 assert.equal(clientPathAllowed('/local/mcp-waits',false),true);
 assert.equal(clientPathAllowed('/local/mcp-waits',true),false);
 assert.equal(clientPathAllowed('/local/mcp-waits?x=1',false),false);
});

test('native WebUI usage is an exact owner POST route',()=>{
 assert.equal(clientPathAllowed('/local/webui-usage',true),true);
 assert.equal(clientPathAllowed('/local/webui-usage',false),false);
 assert.equal(clientPathAllowed('/local/webui-usage?days=7',true),false);
});

test('agent extension requests permit only exact owner routes and methods',()=>{
 const list='/local/agent-tool-requests', detail=list+'/0123456789abcdef0123456789abcdef', decision=list+'/decision';
 assert.equal(clientPathAllowed(list,false),true);
 assert.equal(clientPathAllowed(list,true),false);
 assert.equal(clientPathAllowed(detail,false),true);
 assert.equal(clientPathAllowed(detail,true),false);
 assert.equal(clientPathAllowed(decision,true),true);
 assert.equal(clientPathAllowed(decision,false),false);
 for(const path of [list+'/',list+'?x=1',list+'/bad',detail+'/extra',detail+'?x=1',list+'/approve',list+'/%2e%2e', 'https://example.com'+list]){
  assert.equal(clientPathAllowed(path,false),false);
  assert.equal(clientPathAllowed(path,true),false);
 }
});

test('Work image endpoint is exact owner POST only',()=>{
 assert.equal(clientPathAllowed('/local/work-image',true),true);
 assert.equal(clientPathAllowed('/local/work-image',false),false);
 assert.equal(clientPathAllowed('/local/work-image?image_id=x',true),false);
});

test('vision override is exact owner POST only',()=>{
 assert.equal(clientPathAllowed('/local/agents/vision-model',true),true);
 assert.equal(clientPathAllowed('/local/agents/vision-model',false),false);
 assert.equal(clientPathAllowed('/local/agents/vision-model?model=x',true),false);
});

test('image attachment send is an exact owner POST',()=>{
 assert.equal(clientPathAllowed('/local/work-send-images',true),true);
 assert.equal(clientPathAllowed('/local/work-send-images',false),false);
 assert.equal(clientPathAllowed('/local/work-send-images?project=x',true),false);
});

test('Chat image send and preview are exact owner POST paths',()=>{
 for(const path of ['/local/chat-image','/local/chat-send-images']){
  assert.equal(clientPathAllowed(path,true),true);
  assert.equal(clientPathAllowed(path,false),false);
  assert.equal(clientPathAllowed(path+'?id=x',true),false);
 }
});

test('orchestrator attachment endpoints are exact owner POST paths',()=>{
 for(const path of ['/local/orchestrator-send-images','/local/orchestrator-image']){
  assert.equal(clientPathAllowed(path,true),true);
  assert.equal(clientPathAllowed(path,false),false);
  assert.equal(clientPathAllowed(path+'?id=x',true),false);
 }
});



test('manual API model catalog is an exact owner write route',()=>{
 assert.equal(clientPathAllowed('/local/api-connections/manual-models',true),true);
 assert.equal(clientPathAllowed('/local/api-connections/manual-models',false),false);
 assert.equal(clientPathAllowed('/local/api-connections/manual-models?models=x',true),false);
 assert.equal(clientPathAllowed('/local/api-connections/model-settings',true),true);
 assert.equal(clientPathAllowed('/local/api-connections/model-settings',false),false);
 assert.equal(clientPathAllowed('/local/api-connections/model-settings?model=x',true),false);
});
