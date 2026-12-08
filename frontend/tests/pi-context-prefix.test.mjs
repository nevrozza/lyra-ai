import test from 'node:test';
import assert from 'node:assert/strict';
import {conversationContext} from '../../crates/lyra-workspace/src/pi-runtime/conversation-context.ts';

test('new turn never rewrites the previous user prefix',()=>{
    const first={role:'user',timestamp:1,content:[{type:'text',text:'first'}]};
    const reply={role:'assistant',timestamp:2,content:[{type:'text',text:'reply'}]};
    const next={role:'user',timestamp:3,content:[{type:'text',text:'next'}]};
    for(const textOnly of [false,true]){
        const previous=conversationContext([first,reply],1,textOnly);
        const continued=conversationContext([first,reply,next],3,textOnly);
        assert.deepEqual(continued.slice(0,previous.length),previous);
        assert.deepEqual(continued[2].content,next.content);
    }
});

test('text-only history removes old images but retains current explicit images',()=>{
    const image={type:'image',data:'aW1hZ2U=',mimeType:'image/png'};
    const old={role:'user',timestamp:1,content:[{type:'text',text:'old'},image]};
    const current={role:'user',timestamp:2,content:[{type:'text',text:'new'},image]};
    const result=conversationContext([old,current],2,true,true);
    assert.deepEqual(result[0].content,[old.content[0]]);
    assert.deepEqual(result[1].content,current.content);
    assert.deepEqual(conversationContext([old,current],2,false),[old,current]);
});

test('compaction summaries and tool history remain unchanged in Work',()=>{
    const summary={role:'compactionSummary',timestamp:1,summary:'verified context'};
    const tool={role:'toolResult',timestamp:2,content:[{type:'text',text:'result'}]};
    const messages=[summary,tool,{role:'user',timestamp:3,content:'next'}];
    assert.deepEqual(conversationContext(messages,3,false),messages);
    assert.equal(conversationContext(messages,3,true)[0],summary);
});
