import test from 'node:test';
import assert from 'node:assert/strict';
import {replaceServer,parseConfig,activatingServers,safeEndpoint} from '../src/state/mcp-config.ts';
test('normalized server names cannot collide',()=>{
 const config={mcpServers:{'my-server':{enabled:false}}};
 assert.throws(()=>replaceServer(config,undefined,'MY_SERVER',{}));
 assert.deepEqual(replaceServer(config,'my-server','MY_SERVER',{enabled:false}),{mcpServers:{MY_SERVER:{enabled:false}}});
});
test('enabled or modified servers require renewed confirmation',()=>{
 const old={mcpServers:{a:{enabled:false},b:{command:'one'},c:{command:'same'}}};
 const next={mcpServers:{a:{enabled:true},b:{command:'two'},c:{command:'same'},d:{enabled:false}}};
 assert.deepEqual(activatingServers(old,next),['a','b']);
});
test('list endpoint hides URL query and credentials',()=>{
 assert.equal(safeEndpoint({url:'https://user:pass@example.com/mcp?token=secret'}),'https://example.com/mcp');
 assert.throws(()=>parseConfig('{"mcpServers":[]}'));
 assert.throws(()=>parseConfig('{"mcpServers":{"x":null}}'));
});
