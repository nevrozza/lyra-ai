import test from 'node:test';
import assert from 'node:assert/strict';
import {modelLabel} from '../src/state/model-label.ts';
test('display labels do not confuse provider identities or nodes',()=>{
 const first={'qwen:latest':'Fast','rustingstrata::qwen:latest':'Smart'};
 const second={'qwen:latest':'Other PC'};
 assert.equal(modelLabel('qwen:latest',first),'Fast');
 assert.equal(modelLabel('rustingstrata::qwen:latest',first),'Smart');
 assert.equal(modelLabel('qwen:latest',second),'Other PC');
 assert.equal(modelLabel('rustingstrata::qwen:latest',second),'qwen:latest');
 assert.equal(modelLabel('qwen:latest',undefined),'qwen:latest');
 assert.equal(modelLabel('qwen:latest',{'qwen:latest':''}),'qwen:latest');
 assert.equal(modelLabel('toString',{}),'toString');
});
