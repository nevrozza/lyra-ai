import test from 'node:test';
import assert from 'node:assert/strict';
import {projectBatches,projectQueueAttention,projectQueueSummary,orphanProjectIds,projectTreeState,newestFirst,orderedTreeChats,orderedTreeRoots} from '../src/client/project-queue.ts';
test('project queue uses stable local identity, never remote numeric IDs',()=>{
 const batches=[
  {client_project_id:'a',batch_id:'same',tasks:[{status:'running',remote_project_id:7},{status:'completed'}]},
  {client_project_id:'b',batch_id:'same',tasks:[{status:'unknown',remote_project_id:7},{status:'queued'}]},
  {client_project_id:'missing',batch_id:'old',tasks:[{status:'attention'}]},
 ];
 assert.deepEqual(projectQueueSummary(projectBatches(batches,'a')),{active:1,waiting:0,attention:0,total:2});
 assert.deepEqual(projectQueueSummary(projectBatches(batches,'b')),{active:0,waiting:1,attention:1,total:2});
 assert.equal(projectQueueAttention(batches),2);
 assert.deepEqual(orphanProjectIds(batches,['a','b']),['missing']);
 assert.deepEqual(projectBatches(batches,'unknown'),[]);
});

test('tree statuses prioritize errors, active work, queue and completion; expanded parents hide duplicates',()=>{
 assert.equal(projectTreeState(['queued']),'queued');
 assert.equal(projectTreeState(['completed','queued']),'queued');
 assert.equal(projectTreeState(['running']),'busy');
 assert.equal(projectTreeState(['queued','running']),'busy');
 assert.equal(projectTreeState(['stopping']),'busy');
 assert.equal(projectTreeState(['running','failed','queued']),'error');
 assert.equal(projectTreeState(['unknown','running']),'error');
 assert.equal(projectTreeState(['attention']),'error');
 assert.equal(projectTreeState(['completed']),'done');
 assert.equal(projectTreeState(['cancelled']),'error');
 assert.equal(projectTreeState(['context_full']),'error');
 assert.equal(projectTreeState([]),'');
 for(const status of ['running','stopping','queued','completed','failed','unknown','attention']){
  assert.equal(projectTreeState([status],true),'');
 }
});

test('new projects, root chats and groups come first, but grouped chats append',()=>{
 const projects=['old','new'];
 assert.deepEqual(newestFirst(projects),['new','old']);
 assert.deepEqual(projects,['old','new']);
 const groups=[{id:'g1'},{id:'g2'}];
 const chats=[{id:'c1',group_id:'g1'},{id:'root1',group_id:null},{id:'c2',group_id:'g2'},{id:'c3',group_id:'g1'},{id:'root2',group_id:null},{id:'c4',group_id:'g2'}];
 assert.deepEqual(orderedTreeChats(chats,groups).map(c=>c.id),['root2','root1','c2','c4','c1','c3']);
 assert.deepEqual(chats.map(c=>c.id),['c1','root1','c2','c3','root2','c4']);
});

test('standalone chats and groups interleave without moving group members or legacy roots',()=>{
 const groups=[{id:'legacy-group'},{id:'g1',creation_order:2},{id:'g2',creation_order:5}];
 const chats=[{id:'legacy-chat'},{id:'c1',creation_order:1},{id:'g1a',group_id:'g1',creation_order:2},{id:'c2',creation_order:3},{id:'g1b',group_id:'g1',creation_order:4},{id:'g2a',group_id:'g2',creation_order:5},{id:'c3',creation_order:6},{id:'g1c',group_id:'g1',creation_order:7}];
 assert.deepEqual(orderedTreeRoots(chats,groups).map(r=>r.kind==='chat'?r.chat.id:r.group.id),['c3','g2','c2','g1','c1','legacy-chat','legacy-group']);
 assert.deepEqual(orderedTreeChats(chats,groups).map(c=>c.id),['c3','g2a','c2','g1a','g1b','g1c','c1','legacy-chat']);
});
