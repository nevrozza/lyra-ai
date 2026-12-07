import test from 'node:test';
import assert from 'node:assert/strict';
import {quickGenerationPlan} from '../src/client/quickGenerationPlan.ts';
const id='a'.repeat(32),revision='b'.repeat(64);
test('registered quick generation preserves name, live schema and scalar values',()=>{
 const op={id:'image.test',revision,label:'Image',output_media_types:['image/png'],fields:[{id:'prompt',label:'Prompt',required:true,control:{kind:'text',max_length:100}}]};
 const plan=quickGenerationPlan(id,'Character',{kind:'registered',operation_id:op.id,revision,values:{prompt:'knight',seed:123,enabled:false}},op);
 assert.equal(plan.label,'Character');
 assert.equal(plan.steps.length,1);
 assert.deepEqual(plan.registered_operations,[op]);
 assert.deepEqual(plan.shared,{prompt:'knight',references:[]});
 assert.deepEqual(plan.steps[0].action.inputs,{prompt:{kind:'shared_prompt',suffix:''},seed:{kind:'literal',value:123},enabled:{kind:'literal',value:false}});
 assert.throws(()=>quickGenerationPlan(id,'Character',{kind:'registered',operation_id:op.id,revision:'old',values:{}},op),/изменился/);
});
test('custom installed graph retains exact validated graph and declared output media',()=>{
 const graph={policy:'installed_nodes_v1',nodes:{'1':{class_type:'Save',inputs:{}}},outputs:[{node:'1',media_type:'image/png',extension:'png'},{node:'1',media_type:'model/gltf-binary',extension:'glb'}]};
 const plan=quickGenerationPlan(id,'',{kind:'client',graph,revision});
 assert.equal(plan.graph_templates[0].fixed_graph,true);
 assert.deepEqual(plan.graph_templates[0].graph,graph);
 assert.deepEqual(plan.graph_templates[0].operation.output_media_types,['image/png','model/gltf-binary']);
 assert.equal(plan.steps[0].action.operation,'quick-graph');
});
test('restricted graph remains exact, with PNG output; API uses same registered format',()=>{
 const graph={'1':{class_type:'CheckpointLoaderSimple',inputs:{}}};
 const plan=quickGenerationPlan(id,'',{kind:'client',graph,revision});
 assert.deepEqual(plan.graph_templates[0].graph,graph);
 assert.deepEqual(plan.graph_templates[0].operation.output_media_types,['image/png']);
 const api={id:'api.image.generate',revision,label:'GPT Image',output_media_types:['image/png'],fields:[]};
 const cloud=quickGenerationPlan(id,'',{kind:'registered',operation_id:api.id,revision,values:{prompt:'castle'}},api);
 assert.equal(cloud.steps[0].action.operation,api.id);
 assert.equal(cloud.label,api.label);
 assert.equal(cloud.shared,undefined);
 assert.equal(cloud.steps[0].action.inputs.prompt.kind,'literal');
});
