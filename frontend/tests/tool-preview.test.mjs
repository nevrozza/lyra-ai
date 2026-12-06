import test from 'node:test';
import assert from 'node:assert/strict';
import {partialString,savedPreview,livePreview,actionLabel,actionIdentity,actionSummary,toolExecutionDuration} from '../src/state/tool-preview.ts';
import {contextLabel,taskDetailLines} from '../src/state/task-details.ts';
test('decodes partial file contents without interpreting JSON as commands',()=>{
 assert.equal(partialString('{"content":"line\\nnext','content'),'line\nnext');
 assert.equal(partialString('{"content":"abc\\u12','content'),'abc');
 assert.equal(livePreview({name:'write',preview:'{"path":"index.html","content":"<h1>Hi'}).text,'<h1>Hi');
});
test('uses saved previews and never substitutes the current file',()=>{
 assert.equal(savedPreview({id:'1',name:'write',status:'ok',arguments:'{"content":"old"}',write_preview:{text:'saved',truncated:true}}).text,'saved');
 assert.equal(savedPreview({id:'2',name:'edit',status:'ok',arguments:'{"edits":[{"oldText":"a","newText":"b"}]}'}).edit.replacements[0].after,'b');
});
test('task details do not invent missing execution evidence',()=>{
 assert.deepEqual(taskDetailLines({status:'queued'}),[]);
 assert.match(taskDetailLines({status:'completed',diagnostics:{work:{confirmed_mutations:0}}}).join(' '),/0/);
 assert.equal(contextLabel('compacted'),'История чата сжата.');
});

test('truncated edit preview retains a partial replacement when possible',()=>{
 const view=savedPreview({id:'partial',name:'edit',status:'unknown',arguments:'{"edits":[{"oldText":"old","newText":"new incomplete\n… (вывод сокращён)'});
 assert.equal(view.edit?.replacements[0]?.before,'old');
 assert.equal(view.edit?.replacements[0]?.after,'new incomplete');
 assert.equal(view.edit?.replacements[0]?.truncated,true);
});

test('live edit follows the newest replacement field',()=>{
 const first=livePreview({name:'edit',preview:'{"path":"a.rs","edits":[{"oldText":"a","newText":"b'});
 assert.equal(first.text,'b');assert.equal(first.label,'Стало');
 const second=livePreview({name:'edit',preview:'{"path":"a.rs","edits":[{"oldText":"a","newText":"b"},{"oldText":"c","newText":"d'});
 assert.equal(second.text,'d');assert.equal(second.label,'Стало');
 const before=livePreview({name:'edit',preview:'{"edits":[{"oldText":"a","newText":"b"},{"oldText":"c'});
 assert.equal(before.text,'c');assert.equal(before.label,'Было');
});

test('compact action labels preserve recognizable purpose',()=>{assert.equal(actionLabel('write'),'Запись файла');assert.equal(actionLabel('run_sandboxed_check'),'Проверка проекта');assert.equal(actionLabel('finish_task'),'Завершение задачи');assert.equal(actionLabel('custom_tool'),'Действие · custom_tool');});

test('tool execution time is compact and missing measurements are not invented',()=>{
 assert.equal(toolExecutionDuration(0),'0 мс');
 assert.equal(toolExecutionDuration(124),'124 мс');
 assert.equal(toolExecutionDuration(2400),'2,4 с');
 for(const value of [undefined,null,NaN,Infinity,-1])assert.equal(toolExecutionDuration(value),undefined);
});

test('MCP action identity stays visible in compact labels without arguments',()=>{
 const tool={name:'call_mcp_tool',target:'godot · get_scene_tree'};
 assert.equal(actionIdentity(tool),'MCP · godot · get_scene_tree');
 assert.equal(actionIdentity({name:'call_mcp_tool'}),'Вызов MCP');
 assert.equal(actionSummary([tool,tool]),'MCP · godot · get_scene_tree');
 assert.equal(actionSummary([{name:'read'},tool,{name:'call_mcp_tool',target:'godot · get_node'}]),'MCP · godot · get_scene_tree · MCP · godot · get_node · ещё 1');
});
