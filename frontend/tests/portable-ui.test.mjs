import test from 'node:test';
import assert from 'node:assert/strict';
import {exportPortableUi,importPortableUi,parsePortableUi} from '../src/client/portable-ui.ts';
function storage(initial){
 const m=new Map(Object.entries(initial));return {get length(){return m.size},key(i){return [...m.keys()][i]??null},getItem(k){return m.get(k)??null},setItem(k,v){m.set(k,v)},removeItem(k){m.delete(k)}};
}
test('only presentation preferences are exported',()=>{
 const s=storage({'lyra-browser-credential':'secret','lyra.client.projects.width':'300','lyra.client.projects.project-disclosure':'{}','lyra.panel.client-launcher':'true'});
 assert.deepEqual(exportPortableUi(s),{'lyra.client.projects.width':'300','lyra.panel.client-launcher':'true'});
 assert.throws(()=>parsePortableUi({'lyra-browser-credential':'secret'}));
 assert.throws(()=>parsePortableUi({'lyra.client.projects.width':'999'}));
});
test('restore only specified preferences',()=>{
 const s=storage({'lyra-browser-credential':'secret','lyra.client.projects.width':'250'});
 assert.equal(importPortableUi(s,{'lyra.client.projects.width':'350'}),1);
 assert.equal(s.getItem('lyra-browser-credential'),'secret');assert.equal(s.getItem('lyra.client.projects.width'),'350');
});
