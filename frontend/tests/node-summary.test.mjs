import test from 'node:test';
import assert from 'node:assert/strict';
import {nodeSummary,occupied} from '../src/client/node-summary.ts';
test('all configured nodes count independently of slot zero',()=>{
 const status={compute_nodes:[{slot:0,online:false},{slot:1,compute_endpoint:'192.168.1.2:8788',online:true},{slot:2,credential_error:true,online:false}],api_connections:[{models:['model']},{models:null}],webui_session:{signed_in:true,models:['webui-model']}};
 const summary=nodeSummary(status);
 assert.equal(occupied(status.compute_nodes[0]),false);
 assert.deepEqual(summary.compute.map(n=>n.slot),[1,2]);
 assert.equal(summary.total,5);
 assert.equal(summary.online,3);
 assert.equal(nodeSummary(undefined).total,0);
 status.webui_session={login_pending:true,models:null};
 assert.equal(nodeSummary(status).total,5);
 assert.equal(nodeSummary(status).online,2);
});
