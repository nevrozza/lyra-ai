import test from 'node:test';
import assert from 'node:assert/strict';
import {externalChatConsentKey,hasExternalChatConsent,rememberExternalChatConsent} from '../src/client/external-chat-consent.ts';

const api={id:'api-1',kind:'api'};
const webui={id:'webui-1',kind:'webui'};
const compute={id:'compute-1',kind:'compute'};
const status={api_connections:[{id:'api-1',base_url:'https://example.test/v1',protocol:'openai_completions'},{id:'api-2',base_url:'https://example.test/v1'}],webui_session:{signed_in:true,node_id:'webui-1',origin:'https://webui.test'}};
test('external confirmation is remembered only for the same project, chat, connection and mode',()=>{
 const key=externalChatConsentKey(status,'project','chat',api,'chat');
 assert.ok(key);
 const entries=new Map();
 const storage={getItem:k=>entries.get(k)??null,setItem:(k,v)=>entries.set(k,v)};
 assert.equal(hasExternalChatConsent(key,storage),false);
 rememberExternalChatConsent(key,storage);
 assert.equal(hasExternalChatConsent(key,storage),true);
 assert.equal(entries.get(key),'1');
 assert.equal(externalChatConsentKey(status,'project','chat',{...api,models:['different-model']},'chat'),key);
 for(const other of [
  externalChatConsentKey(status,'other-project','chat',api,'chat'),
  externalChatConsentKey(status,'project','other-chat',api,'chat'),
  externalChatConsentKey(status,'project','chat',api,'work'),
  externalChatConsentKey(status,'project','chat',{...api,id:'api-2'},'chat'),
  externalChatConsentKey(status,'project','chat',webui,'chat'),
  externalChatConsentKey({...status,api_connections:[{...status.api_connections[0],base_url:'https://other.test/v1'}]},'project','chat',api,'chat'),
  externalChatConsentKey({...status,api_connections:[{...status.api_connections[0],protocol:'openai_responses'}]},'project','chat',api,'chat'),
 ]){assert.ok(other);assert.notEqual(other,key);assert.equal(hasExternalChatConsent(other,storage),false);}
});
test('unknown or local destinations never get a reusable external confirmation',()=>{
 for(const key of [
  externalChatConsentKey(undefined,'p','c',api,'chat'),
  externalChatConsentKey(status,'p','',api,'chat'),
  externalChatConsentKey(status,'p','c',compute,'chat'),
  externalChatConsentKey(status,'p','c',{...api,id:'missing'},'chat'),
  externalChatConsentKey({...status,webui_session:{...status.webui_session,signed_in:false}},'p','c',webui,'chat'),
  externalChatConsentKey(status,'p','c',{...webui,id:'different'},'chat'),
 ]){assert.equal(key,undefined);rememberExternalChatConsent(key);assert.equal(hasExternalChatConsent(key),false);}
});
test('persistent acknowledgement is read and unavailable storage falls back to memory',()=>{
 const stored=externalChatConsentKey(status,'persisted','chat',webui,'work');
 assert.equal(hasExternalChatConsent(stored,{getItem:()=> '1',setItem:()=>{}}),true);
 const key=externalChatConsentKey(status,'blocked-storage','chat',webui,'work');
 const blocked={getItem:()=>{throw Error('disabled')},setItem:()=>{throw Error('disabled')}};
 assert.equal(hasExternalChatConsent(key,blocked),false);
 rememberExternalChatConsent(key,blocked);
 assert.equal(hasExternalChatConsent(key,blocked),true);
});
