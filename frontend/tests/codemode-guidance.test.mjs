import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
const source=readFileSync(new URL('../../crates/lyra-agent/src/server/commands/codemode-guidance.ts', import.meta.url),'utf8');
const context=vm.createContext({});
vm.runInContext(source,context);
const failure=text=>({toolName:'codemode',isError:true,content:[{type:'text',text:'Script failed'},{type:'text',text:'Script error:\n'+text}]});
test('hints target actual failed scripts and preserve original error',()=>{
    assert.equal(context.codeModeFailureHint({toolName:'read',isError:true}),undefined);
    assert.equal(context.codeModeFailureHint({...failure('SyntaxError'),isError:false}),undefined);
    assert.match(context.codeModeFailureHint(failure('SyntaxError: unexpected token')), /raw JavaScript/);
    assert.match(context.codeModeFailureHint(failure('unknown tool')), /describeTool/);
    assert.match(context.codeModeFailureHint(failure('data.split is not a function')), /structuredContent/);
});
test('hook preserves evidence and stops recommending more retries',()=>{
    let handler;
    context.registerCodeModeGuidance({on(name,fn){assert.equal(name,'tool_result');handler=fn;}});
    const e={...failure('SyntaxError'),structuredContent:{partial:true}};
    const patch=handler(e);
    assert.equal(patch.content.length,e.content.length+1);
    assert.equal(patch.content[0],e.content[0]);
    assert.equal(patch.structuredContent,e.structuredContent);
    assert.equal(patch.isError,undefined);
    assert.match(handler(e).content.at(-1).text,/direct tools/);
    assert.equal(handler({toolName:'read',isError:true}),undefined);
});
test('read batching example returns only matching lines',async()=>{
    const skill=readFileSync(new URL('../../defaults/skills/lyra-code-mode/SKILL.md',import.meta.url),'utf8');
    const script=skill.match(/```js\r?\n([^]*?)\r?\n```/)[1];
    const output=[];
    const fn=vm.runInNewContext('(async function(){'+script+'})',{tools:{read:async({path})=>path==='a.txt'?'ignore\nTODO first':'TODO second\nignore'},text:item=>output.push(item)});
    await fn();
    assert.equal(JSON.stringify(output),JSON.stringify([{path:'a.txt',matches:['TODO first']},{path:'b.txt',matches:['TODO second']}]));
});
