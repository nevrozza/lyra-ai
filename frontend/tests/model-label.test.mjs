import test from 'node:test';
import assert from 'node:assert/strict';
import {modelLabel,thinkingModeLabel} from '../src/state/model-label.ts';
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
test('running assignment displays the exact selected thinking mode',()=>{
 for(const mode of ['off','on','none','minimal','low','medium','high','xhigh','max']){
  assert.equal(thinkingModeLabel('pc:worker',mode),'Thinking · '+mode);
 }
 assert.equal(thinkingModeLabel('pc:worker',null),'Thinking · по умолчанию');
 assert.equal(thinkingModeLabel('api:worker'),undefined);
 assert.equal(thinkingModeLabel('webui:worker'),undefined);
});
