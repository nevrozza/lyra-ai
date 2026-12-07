import test from 'node:test';
import assert from 'node:assert/strict';
import {pipelineModules} from '../src/client/pipelineBlueprint.ts';

const steps=[{id:'a',label:'Image'},{id:'b',label:'Select'},{id:'c',label:'Mesh'}];
const modules=[{label:'2D',steps:['a','b']},{label:'3D',steps:['c']}];
test('Blueprint projects complete reusable modules in execution order',()=>{
 const groups=pipelineModules('Character',steps,modules);
 assert.deepEqual(groups.map(g=>g.label),['2D','3D']);
 assert.deepEqual(groups.flatMap(g=>g.steps.map(s=>s.index)),[0,1,2]);
 assert.deepEqual(groups.flatMap(g=>g.steps.map(s=>s.step)),steps);
 assert.equal(groups[0].steps[0].step,steps[0]);
 assert.deepEqual(modules,[{label:'2D',steps:['a','b']},{label:'3D',steps:['c']}]);
});
test('legacy or single pipelines are one complete block',()=>{
 assert.deepEqual(pipelineModules('Character',steps),[{label:'Character',steps:steps.map((step,index)=>({step,index}))}]);
});
test('malformed or stale metadata never hides or reorders steps',()=>{
 for(const bad of [[{label:'Missing',steps:['a']}],[{label:'Reordered',steps:['c','b','a']}],[{label:'Duplicate',steps:['a','a','c']}],[{label:'Unknown',steps:['a','b','x']}], [{label:'Empty',steps:[]}]]) {
  const groups=pipelineModules('Character',steps,bad);
  assert.equal(groups.length,1);
  assert.deepEqual(groups[0].steps.map(s=>s.step),steps);
 }
});
