import test from 'node:test';
import assert from 'node:assert/strict';
import {projectBatches,projectQueueAttention,projectQueueSummary,orphanProjectIds,projectTreeState} from '../src/client/project-queue.ts';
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

test('tree animates only running or stopping work and only collapsed parents',()=>{
 assert.equal(projectTreeState(['queued']),'');
 assert.equal(projectTreeState(['completed','queued']),'');
 assert.equal(projectTreeState(['running']),'busy');
 assert.equal(projectTreeState(['queued','running']),'busy');
 assert.equal(projectTreeState(['stopping']),'busy');
 assert.equal(projectTreeState(['running'],true),'');
 assert.equal(projectTreeState(['stopping'],true),'');
 assert.equal(projectTreeState(['completed'],true),'done');
 assert.equal(projectTreeState(['failed'],true),'error');
 assert.equal(projectTreeState(['cancelled']),'error');
 assert.equal(projectTreeState([]),'');
});
