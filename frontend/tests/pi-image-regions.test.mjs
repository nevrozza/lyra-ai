import test from 'node:test';
import assert from 'node:assert/strict';
import photonPackage from '@silvia-odwyer/photon-node';
import {guardedQualityContent} from '../../crates/lyra-workspace/src/pi-runtime/guarded-images.ts';

const photon=photonPackage;
const imageId='a'.repeat(64);
const pixels=new Uint8Array([
  255,0,0,255, 0,255,0,255, 0,0,255,128, 12,34,56,0,
  1,2,3,255, 4,5,6,64, 7,8,9,255, 10,11,12,255,
  13,14,15,255, 16,17,18,0, 19,20,21,128, 22,23,24,255,
]);
const source=new photon.PhotonImage(pixels,4,3);
const encoded=Buffer.from(source.get_bytes()).toString('base64');
source.free();
const result=(region,overrides={})=>({ok:true,image:encoded,mime:'image/png',lyra_image_id:imageId,lyra_quality:'original',lyra_region:region,...overrides});
const metadata=blocks=>JSON.parse(blocks[0].text).image;
const read=async(input,canSee=true,loader=async()=>photon)=>guardedQualityContent('read_image_quality',input,()=>{throw Error('must never resize a crop')},canSee,loader);

test('real Photon crop preserves RGBA, alpha and pixel coordinates exactly',async()=>{
 const input=result({x:1,y:0,width:2,height:3});
 const blocks=await read(input);
 assert.equal(blocks.length,2);
 const info=metadata(blocks);
 assert.equal(info.delivery,'original_region');
 assert.equal(info.image_id,imageId);
 assert.equal(info.original_width,4);
 assert.equal(info.original_height,3);
 assert.equal(info.delivered_width,2);
 assert.equal(info.delivered_height,3);
 assert.deepEqual(info.region,input.lyra_region);
 assert.equal(info.coordinate_space,'original_raster_pixels');
 assert.equal(blocks[1].mimeType,'image/png');
 assert.ok(!blocks[0].text.includes(encoded));
 const decoded=photon.PhotonImage.new_from_byteslice(Buffer.from(blocks[1].data,'base64'));
 try{
   assert.equal(decoded.get_width(),2);
   assert.equal(decoded.get_height(),3);
   const expected=Uint8Array.from([...pixels.slice(4,12),...pixels.slice(20,28),...pixels.slice(36,44)]);
   assert.deepEqual(Uint8Array.from(decoded.get_raw_pixels()),expected);
 }finally{decoded.free();}
 assert.equal(input.image,encoded);
});

test('out-of-bounds, malformed and text-only requests never invoke the decoder',async()=>{
 const noDecode=async()=>assert.fail('decoder must not be loaded');
 for(const [input,canSee] of [
   [result({x:3,y:2,width:2,height:1}),true],
   [result({x:0,y:0,width:0,height:1}),true],
   [result({x:0,y:0,width:1,height:1},{mime:'image/jpeg'}),true],
   [result({x:0,y:0,width:1,height:1},{image:'AA=='}),true],
   [result({x:0,y:0,width:1,height:1}),false],
 ]){
   let loaded=false;
   const blocks=await read(input,canSee,async()=>{loaded=true;return noDecode();});
   assert.equal(loaded,false);
   assert.equal(blocks.length,1);
   assert.equal(metadata(blocks).delivery,'omitted');
 }
});

test('source header bounds are checked before any WASM allocation',async()=>{
 const oversized=Buffer.from(encoded,'base64');
 oversized.writeUInt32BE(16384,16);
 oversized.writeUInt32BE(16384,20);
 let loaded=false;
 const blocks=await read(result({x:0,y:0,width:1,height:1},{image:oversized.toString('base64')}),true,async()=>{loaded=true;return photon;});
 assert.equal(loaded,false);
 assert.equal(metadata(blocks).delivery,'omitted');
 assert.match(metadata(blocks).reason,/decode budget/);
});

test('a missing decoder or oversized lossless crop is reported, not substituted',async()=>{
 const input=result({x:0,y:0,width:1,height:1});
 const missing=await read(input,true,async()=>null);
 assert.equal(missing.length,1);
 assert.match(metadata(missing).reason,/decoder unavailable/);
 let released=0;
 const fake={PhotonImage:{new_from_byteslice:()=>({get_width:()=>4,get_height:()=>3,free:()=>released++})},
  crop:()=>({get_width:()=>1,get_height:()=>1,get_bytes:()=>new Uint8Array(4*1024*1024),free:()=>released++})};
 const omitted=await read(input,true,async()=>fake);
 assert.equal(omitted.length,1);
 assert.equal(metadata(omitted).delivery,'omitted');
 assert.match(metadata(omitted).reason,/smaller region/);
 assert.equal(released,2);
});


test('fixed image helper uses the same real Photon crop and reports the same metadata',async()=>{
 const {mkdtemp,readFile,writeFile,rm}=await import('node:fs/promises');
 const {tmpdir}=await import('node:os');
 const {join}=await import('node:path');
 const {fileURLToPath}=await import('node:url');
 const {execFile}=await import('node:child_process');
 const {promisify}=await import('node:util');
 const dir=await mkdtemp(join(tmpdir(),'lyra-image-helper-'));
 try{
   const shared=await readFile(new URL('../../crates/lyra-workspace/src/pi-runtime/guarded-images.ts',import.meta.url),'utf8');
   const helper=await readFile(new URL('../../crates/lyra-workspace/src/pi-runtime/image-helper.mjs',import.meta.url),'utf8');
   const script=join(dir,'image-helper.mjs');
   await writeFile(script,shared+'\n'+helper);
   const input=result({x:1,y:0,width:2,height:3});
   await writeFile(join(dir,'image-input.json'),JSON.stringify({result:input,budget:512*1024}));
   await promisify(execFile)(process.execPath,[script,fileURLToPath(import.meta.url)],{cwd:dir,timeout:15000});
   const prepared=JSON.parse(await readFile(join(dir,'image-output.json'),'utf8'));
   const work=await read(input);
   assert.deepEqual(prepared.metadata,metadata(work));
   assert.deepEqual(prepared.block,work[1]);
 }finally{await rm(dir,{recursive:true,force:true});}
});
