import {test} from 'node:test';
import assert from 'node:assert/strict';
import {orchestratorPhase,toolLabel,toolStatus} from '../src/client/orchestrator-labels.ts';
test('orchestrator labels reflect real phases and stopping',()=>{
 assert.equal(orchestratorPhase('waiting_slot'),'Ожидает свободный слот');
 assert.equal(orchestratorPhase('generating',true),'Останавливается…');
 assert.equal(toolLabel('await_chat_group'),'Ожидание группы');
 assert.equal(toolLabel('unknown_tool'),'unknown_tool');
 assert.equal(toolStatus('running',false),'Прервано');
 assert.equal(toolStatus('running',true),'В работе');
});
