import test from 'node:test';
import assert from 'node:assert/strict';
import {nextMiniChat,defaultMiniChatSize,parseMiniChatSize,resizeMiniChat} from '../src/state/mini-chat.ts';

test('active chat automatically floats when leaving Projects and stays open on completion',()=>{
  const open=nextMiniChat({view:'projects',mode:'auto'},'system',true);
  assert.deepEqual(open,{view:'system',mode:'open'});
  assert.equal(nextMiniChat(open,'system',false),open);
  assert.deepEqual(nextMiniChat(open,'models',false),{view:'models',mode:'open'});
  assert.deepEqual(nextMiniChat(open,'projects',true),{view:'projects',mode:'auto'});
});
test('idle chats do not float, but later activity on another tab opens the window',()=>{
  const idle=nextMiniChat({view:'projects',mode:'auto'},'system',false);
  assert.equal(idle.mode,'auto');
  assert.equal(nextMiniChat(idle,'system',true).mode,'open');
});
test('closing or minimizing suppresses automatic reopening until returning to Projects',()=>{
  for(const mode of ['closed','minimized']){
    const state={view:'system',mode};
    assert.equal(nextMiniChat(state,'system',true),state);
    assert.equal(nextMiniChat(state,'models',true).mode,mode);
    assert.equal(nextMiniChat(state,'projects',true).mode,'auto');
  }
});
test('Overview stays docked when a chat starts there, but floats on entry from Projects',()=>{
  const docked={view:'overview',mode:'auto'};
  assert.equal(nextMiniChat(docked,'overview',true),docked);
  assert.equal(nextMiniChat({view:'projects',mode:'auto'},'overview',true).mode,'open');
  assert.equal(nextMiniChat(docked,'system',true).mode,'open');
});

test('upper-left resize grip grows or shrinks the anchored window',()=>{
  const available={width:1100,height:800};
  assert.deepEqual(resizeMiniChat(defaultMiniChatSize,-100,-50,available),{width:580,height:710});
  assert.deepEqual(resizeMiniChat(defaultMiniChatSize,100,100,available),{width:380,height:560});
  assert.deepEqual(resizeMiniChat(defaultMiniChatSize,-1000,-1000,available),available);
  assert.deepEqual(resizeMiniChat(defaultMiniChatSize,1000,1000,available),{width:320,height:340});
});
test('small viewports keep a valid preferred size for later restoration',()=>{
  assert.deepEqual(resizeMiniChat({width:260,height:220},0,0,{width:260,height:220}),{width:320,height:340});
});
test('saved mini-chat dimensions are validated before use',()=>{
  assert.deepEqual(parseMiniChatSize('{"width":720,"height":580}'),{width:720,height:580});
  for(const value of [null,'broken','{"width":0,"height":500}','{"width":"480","height":660}','{"width":1e999,"height":660}'])
    assert.deepEqual(parseMiniChatSize(value),defaultMiniChatSize);
});
