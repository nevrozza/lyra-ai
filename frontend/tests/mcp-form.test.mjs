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
