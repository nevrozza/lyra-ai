import test from 'node:test';
import assert from 'node:assert/strict';
import {guardedVisualContent} from '../../crates/lyra-workspace/src/pi-runtime/guarded-images.ts';

test('guarded read returns image blocks rather than text',()=>{
 const result={ok:true,image:'aW1hZ2U=',mime:'image/png'};
 assert.deepEqual(guardedVisualContent('read',result),[{type:'image',data:result.image,mimeType:'image/png'}]);
 assert.equal(guardedVisualContent('read',{ok:true,text:'source code'}),undefined);
});

test('actual unwrapped MCP result preserves text and multiple images without base64 in summary',()=>{
 const result={ok:true,server:'godot',name:'capture',result:{text:['frame'],images:[
  {mimeType:'image/png',data:'aW1hZ2Ux'},
  {mimeType:'image/jpeg',data:'aW1hZ2Uy'}
 ],resources:[],is_error:false}};
 const blocks=guardedVisualContent('call_mcp_tool',result);
 assert.deepEqual(blocks.slice(1),result.result.images.map(({mimeType,data})=>({type:'image',mimeType,data})));
 assert.deepEqual(JSON.parse(blocks[0].text),{...result,result:{...result.result,images:[{mimeType:'image/png'},{mimeType:'image/jpeg'}]}});
 assert.ok(!blocks[0].text.includes('aW1hZ2Ux'));
 assert.ok(!blocks[0].text.includes('aW1hZ2Uy'));
 assert.equal(result.result.images[0].data,'aW1hZ2Ux');
});

test('plain and omitted MCP results do not invent image blocks',()=>{
 const result={ok:true,result:{text:['hello'],images:[]}};
 assert.deepEqual(guardedVisualContent('call_mcp_tool',result),[{type:'text',text:JSON.stringify(result)}]);
 assert.equal(guardedVisualContent('call_mcp_tool',{ok:true,result:{result_omitted:true}}),undefined);
});
