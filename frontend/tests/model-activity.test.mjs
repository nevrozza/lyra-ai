import test from 'node:test';
import assert from 'node:assert/strict';
import {projectActivity} from '../src/state/model-activity.ts';
test('token and tool revisions do not change model control projection',()=>{
 const before={closed:false,delegations:{1:{model:'qwen',phase:'generating',thinking:'a',history_revision:1}}};
 const after={...before,delegations:{1:{...before.delegations[1],thinking:'abc',history_revision:2,live_tools:[{preview:'text'}]}}};
 assert.deepEqual(projectActivity(before),projectActivity(after));
 assert.notDeepEqual(projectActivity(before),projectActivity({...after,delegations:{1:{...after.delegations[1],phase:'finishing'}}}));
});
