import test from 'node:test';
import assert from 'node:assert/strict';
import {checkAttachments,checkChatQuality,maxAttachmentBytes,maxAttachments} from '../src/client/work-attachments.ts';

test('attachment admission is bounded by count, total original bytes and raster formats',()=>{
 const png={type:'image/png',size:1024};
 assert.equal(checkAttachments([png]),undefined);
 assert.equal(checkAttachments(Array(maxAttachments).fill(png)),undefined);
 assert.match(checkAttachments(Array(maxAttachments+1).fill(png)),/4/);
 assert.equal(checkAttachments([{...png,size:maxAttachmentBytes}]),undefined);
 assert.match(checkAttachments([{...png,size:maxAttachmentBytes},png]),/32/);
 for(const type of ['image/svg+xml','text/html',''])assert.match(checkAttachments([{...png,type}]),/PNG/);
 assert.match(checkAttachments([{...png,size:0}]),/PNG/);
});

test('Chat Original respects the existing encoded delivery budget before sending',()=>{
 const file={size:3*1024*1024};
 assert.equal(checkChatQuality([file,file],'original'),undefined);
 assert.match(checkChatQuality([file,file,file],'original'),/бюджет/);
 assert.match(checkChatQuality([{size:file.size+1}],'original'),/бюджет/);
 assert.equal(checkChatQuality([{size:file.size+1}],'high'),undefined);
});
