// Deterministic MCP peer implementing the public Godot screenshot result
// contract, not a Godot process. Used only in integration tests.
import {createInterface} from 'node:readline';
import {readFile} from 'node:fs/promises';
import assert from 'node:assert/strict';
import photon from '@silvia-odwyer/photon-node';
import {guardedQualityContent} from '../../../crates/lyra-workspace/src/pi-runtime/guarded-images.ts';

const tool='godot_runtime_capture_game_screenshot';
const pixels=Uint8Array.from([
 255,0,0,255, 0,255,0,255, 0,0,255,128, 12,34,56,0,
 1,2,3,255, 4,5,6,64, 7,8,9,255, 10,11,12,255,
 13,14,15,255, 16,17,18,0, 19,20,21,128, 22,23,24,255,
]);
const frame=new photon.PhotonImage(pixels,4,3);
const encoded=Buffer.from(frame.get_bytes()).toString('base64');
frame.free();
if(process.argv[2]==='probe'){
 process.stdout.write('ready');
}else if(process.argv[2]==='server'){
 const input=createInterface({input:process.stdin,crlfDelay:Infinity});
 let captures=0;
 for await(const line of input){
  const req=JSON.parse(line);
  if(req.id===undefined)continue;
  let result;
  switch(req.method){
   case 'initialize':result={protocolVersion:'2025-03-26',capabilities:{tools:{}},serverInfo:{name:'godot-visual-contract-fixture',version:'1'}};break;
   case 'tools/list':result={tools:[{name:tool,description:'Capture running game viewport',inputSchema:{type:'object',properties:{timeout_ms:{type:'integer'}}},annotations:{readOnlyHint:true}}]};break;
   case 'tools/call':
    assert.equal(req.params.name,tool);
    assert.equal(++captures,1,'Quality requests must not recapture the game');
    result={content:[{type:'image',mimeType:'image/png',data:encoded}]};break;
   default:throw Error('Unexpected MCP request');
  }
  process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:req.id,result})+'\n');
 }
}else if(process.argv[2]==='prepare'){
 const {capture,original,crop}=JSON.parse(await readFile(process.argv[3],'utf8'));
 const preview=await guardedQualityContent('call_mcp_tool',capture,undefined,true);
 const invisible=await guardedQualityContent('call_mcp_tool',capture,undefined,false);
 const full=await guardedQualityContent('read_image_quality',original,undefined,true);
 const region=await guardedQualityContent('read_image_quality',crop,undefined,true,async()=>photon);
 assert.equal(preview.length,2);
 assert.equal(invisible.length,1);
 const meta=JSON.parse(preview[0].text).result.images[0];
 assert.equal(meta.delivery,'original'); // explicit no-resizer fallback
 assert.equal(meta.requested_quality,'preview');
 assert.equal(JSON.parse(invisible[0].text).result.images[0].delivery,'omitted');
 assert.equal(full[1].data,encoded);
 assert.equal(JSON.parse(full[0].text).image.delivery,'original');
 const decoded=photon.PhotonImage.new_from_byteslice(Buffer.from(region[1].data,'base64'));
 try{
  assert.equal(decoded.get_width(),2);
  assert.equal(decoded.get_height(),3);
  assert.deepEqual(Uint8Array.from(decoded.get_raw_pixels()),Uint8Array.from([...pixels.slice(4,12),...pixels.slice(20,28),...pixels.slice(36,44)]));
 }finally{decoded.free();}
 assert.equal(JSON.parse(region[0].text).image.delivery,'original_region');
 for(const blocks of [preview,full,region,invisible])assert.ok(!blocks[0].text.includes(encoded));
 process.stdout.write(JSON.stringify({preview,full,region,invisible}));
}else throw Error('Expected server or prepare mode');
