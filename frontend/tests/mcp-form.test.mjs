import test from 'node:test';
import assert from 'node:assert/strict';
import {buildServer,readFields} from '../src/state/mcp-config.ts';
test('stdio fields keep exact ordered arguments and secret values',()=>{
 const source={type:'stdio',command:'node',args:['script.js','','--flag'],env:{TOKEN:'${TOKEN}'},enabled:false,exposure:'hidden',toolExposure:{read:'direct'}};
 assert.deepEqual(buildServer(readFields(source)),source);
});
test('HTTP editor preserves transport and rejects duplicate headers and embedded URL credentials',()=>{
 const source={type:'http',url:'https://example.com/mcp',headers:{Authorization:'Bearer ${TOKEN}'},enabled:true,exposure:'direct'};
 assert.deepEqual(buildServer(readFields(source)),source);
 assert.throws(()=>buildServer({...readFields(source),headers:[['Authorization','one'],['authorization','two']]}));
 assert.throws(()=>buildServer({...readFields(source),url:'https://user:pass@example.com/mcp'}));
});

test('MCP access and per-server limits round trip without dropping settings',()=>{
 const source={type:'stdio',command:'node',enabled:true,exposure:'direct',access:'ask_orchestrator',timeout:120,maxCalls:128,maxArgsKib:12,maxResultKib:512};
 assert.deepEqual(buildServer(readFields(source)),source);
 assert.throws(()=>buildServer({...readFields(source),maxArgsKib:'17'}));
 assert.throws(()=>buildServer({...readFields(source),maxCalls:'0'}));
 assert.equal(buildServer({...readFields(source),maxResultKib:'49152'}).maxResultKib,49152);
 assert.throws(()=>buildServer({...readFields(source),maxResultKib:'49153'}));
});
