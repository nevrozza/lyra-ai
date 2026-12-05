import test from 'node:test';
import assert from 'node:assert/strict';
import {guardedVisualContent,guardedQualityContent,chatVisualPrompt} from '../../crates/lyra-workspace/src/pi-runtime/guarded-images.ts';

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


const IMAGE_ID='a'.repeat(64);
const ORIGINAL=Buffer.from('original image bytes').toString('base64');
const SMALL=Buffer.from('preview').toString('base64');
const metadata=blocks=>JSON.parse(blocks[0].text).image;

test('preview reports actual derived dimensions and saved original identity',async()=>{
 const input={ok:true,image:ORIGINAL,mime:'image/png',lyra_image_id:IMAGE_ID,lyra_quality:'preview'};
 const blocks=await guardedQualityContent('read',input,async(bytes,mime,options)=>{
  assert.deepEqual(bytes,Buffer.from(ORIGINAL,'base64'));
  assert.equal(mime,'image/png');
  assert.equal(options.maxWidth,1280);
  assert.equal(options.maxBytes,512*1024);
  return {data:SMALL,mimeType:'image/jpeg',originalWidth:3840,originalHeight:2160,width:1280,height:720,wasResized:true};
 });
 assert.equal(metadata(blocks).image_id,IMAGE_ID);
 assert.equal(metadata(blocks).delivery,'compressed');
 assert.equal(metadata(blocks).original_width,3840);
 assert.equal(metadata(blocks).delivered_width,1280);
 assert.equal(metadata(blocks).delivered_bytes,7);
 assert.match(metadata(blocks).format_note,/transparency/);
 assert.equal(blocks[1].data,SMALL);
 assert.ok(!blocks[0].text.includes(ORIGINAL));
 assert.equal(input.image,ORIGINAL);
});

test('high requests a larger budget and unchanged data is honestly labelled original',async()=>{
 const input={ok:true,image:ORIGINAL,mime:'image/png',lyra_image_id:IMAGE_ID,lyra_quality:'high'};
 const blocks=await guardedQualityContent('read_image_quality',input,async(_bytes,mime,options)=>{
  assert.equal(options.maxWidth,2560);
  assert.equal(options.maxBytes,2*1024*1024);
  return {data:ORIGINAL,mimeType:mime,originalWidth:100,originalHeight:100,width:100,height:100,wasResized:false};
 });
 assert.equal(metadata(blocks).requested_quality,'high');
 assert.equal(metadata(blocks).delivery,'original');
 assert.equal(blocks[1].data,ORIGINAL);
});

test('original never invokes the resizer or silently compresses an oversized original',async()=>{
 const input={ok:true,image:ORIGINAL,mime:'image/png',lyra_image_id:IMAGE_ID,lyra_quality:'original'};
 const blocks=await guardedQualityContent('read_image_quality',input,()=>{throw Error('must not resize')});
 assert.equal(metadata(blocks).delivery,'original');
 assert.equal(blocks[1].data,ORIGINAL);
 const omitted=await guardedQualityContent('read_image_quality',{...input,image:'A'.repeat(4*1024*1024+4)},()=>{throw Error('must not resize')});
 assert.equal(omitted.length,1);
 assert.equal(metadata(omitted).delivery,'omitted');
 assert.match(metadata(omitted).reason,/No pixels/);
});

test('multiple MCP frames preserve positional IDs and never leak originals into text',async()=>{
 const second='b'.repeat(64);
 const result={ok:true,server:'godot',name:'capture',result:{text:['frames'],images:[
  {mimeType:'image/png',data:ORIGINAL,lyra_image_id:IMAGE_ID},
  {mimeType:'image/png',data:'AA==',lyra_image_id:second}
 ]}};
 const blocks=await guardedQualityContent('call_mcp_tool',result,async(bytes)=>bytes.length===1?null:{data:SMALL,mimeType:'image/png',originalWidth:4000,originalHeight:2000,width:1000,height:500});
 const summary=JSON.parse(blocks[0].text).result;
 assert.equal(summary.images[0].image_id,IMAGE_ID);
 assert.equal(summary.images[0].delivery,'compressed');
 assert.equal(summary.images[1].image_id,second);
 assert.equal(summary.images[1].delivery,'omitted');
 assert.deepEqual(summary.text,['frames']);
 assert.ok(!blocks[0].text.includes(ORIGINAL));
 assert.equal(blocks.length,2);
});

test('missing resizer falls back honestly without violating the selected budget',async()=>{
 const input={ok:true,image:ORIGINAL,mime:'image/png',lyra_quality:'preview'};
 const blocks=await guardedQualityContent('read',input,undefined);
 assert.equal(metadata(blocks).delivery,'original');
 assert.match(metadata(blocks).note,/unavailable/);
 const large=await guardedQualityContent('read',{...input,image:'A'.repeat(512*1024+4)},undefined);
 assert.equal(large.length,1);
 assert.equal(metadata(large).delivery,'omitted');
});

test('text-only model receives honest omission metadata and no pixels',async()=>{
 const result={ok:true,image:ORIGINAL,mime:'image/png',lyra_image_id:IMAGE_ID,lyra_quality:'original'};
 const blocks=await guardedQualityContent('read_image_quality',result,()=>{throw Error('must not decode')},false);
 assert.equal(blocks.length,1);
 assert.equal(metadata(blocks).image_id,IMAGE_ID);
 assert.equal(metadata(blocks).delivery,'omitted');
 assert.match(metadata(blocks).reason,/text only/);
});

test('direct Chat image delivery keeps selected quality and order without raw bytes in metadata',async()=>{
 const images=[{type:'image',data:ORIGINAL,mimeType:'image/png'},{type:'image',data:'AA==',mimeType:'image/png'}];
 const result=await chatVisualPrompt('Inspect',images,'high',async(bytes,mime,options)=>{
  assert.equal(options.maxWidth,2560);
  return bytes.length===1?null:{data:SMALL,mimeType:mime,originalWidth:3000,originalHeight:2000,width:1500,height:1000};
 });
 assert.ok(result.text.startsWith('Inspect'));
 assert.match(result.text,/"delivery":"compressed"/);
 assert.match(result.text,/"delivery":"omitted"/);
 assert.ok(!result.text.includes(ORIGINAL));
 assert.deepEqual(result.images,[{type:'image',data:SMALL,mimeType:'image/png'}]);
 const original=await chatVisualPrompt('Inspect',images,'original',()=>{throw Error('must not resize')});
 assert.deepEqual(original.images,images);
 assert.match(original.text,/"delivery":"original"/);
});
