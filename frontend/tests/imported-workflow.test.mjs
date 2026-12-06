import assert from 'node:assert/strict';
import test from 'node:test';
import {parseApiGraph,importedWorkflow} from '../src/views/imported-workflow.ts';

const raw=JSON.stringify({
  '1':{class_type:'AnyCustomLoader',inputs:{file:'example.png',model:'installed-model'}},
  '2':{class_type:'AnyCustomMeshExporter',inputs:{mesh:['1',0],name:'fixed'}},
  '3':{class_type:'AnyOtherExporter',inputs:{mesh:['1',0]}}
});
const out={node:'2',history_key:'meshes',extension:'glb',media_type:'model/gltf-binary'};
const reference={node:'1',input:'file',label:'Reference',kind:'asset',media_type:'image/png'};
test('generic custom graph becomes explicit owner-reviewed registered workflow',()=>{
 const graph=parseApiGraph(raw);
 const workflow=importedWorkflow(graph,{id:'mesh',label:'Mesh',outputs:[out,{node:'3',history_key:'motion',extension:'bin',media_type:'application/octet-stream'}],inputs:[reference]});
 assert.equal(workflow.graph['1'].inputs.file,'__lyra_reference__');
 assert.equal(graph['1'].inputs.file,'example.png');
 assert.equal(workflow.graph['1'].inputs.model,'installed-model');
 assert.deepEqual(workflow.bindings['input-1'],{node:'1',input:'file',owner_reviewed:true});
 assert.deepEqual(workflow.operation.output_media_types,['model/gltf-binary','application/octet-stream']);
 assert.deepEqual(workflow.outputs[0],out);
});
test('reject invalid graph shape, ambiguous slots and unbound parameters',()=>{
 assert.throws(()=>parseApiGraph(JSON.stringify({nodes:[],links:[]})));
 const graph=parseApiGraph(raw);
 const options={id:'mesh',label:'Mesh',outputs:[out],inputs:[reference]};
 for(const patch of [
  {outputs:[out,out]},
  {outputs:[{...out,node:'missing'}]},
  {outputs:[{...out,history_key:'../private'}]},
  {outputs:[{...out,extension:'png'}]},
  {inputs:[reference,reference]},
  {inputs:[{...reference,node:'2',input:'mesh'}]},
  {inputs:[{...reference,input:'missing'}]},
 ])assert.throws(()=>importedWorkflow(graph,{...options,...patch}));
});
