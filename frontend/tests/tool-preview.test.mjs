import test from 'node:test';
import assert from 'node:assert/strict';
import {partialString,savedPreview,livePreview} from '../src/state/tool-preview.ts';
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
