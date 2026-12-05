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
