import test from 'node:test';
import assert from 'node:assert/strict';
import {exportPortableUi,importPortableUi,parsePortableUi,exportPortableTreeUi,importPortableTreeUi,parsePortableTreeUi} from '../src/client/portable-ui.ts';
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

test('tree preferences transfer only selected projects and confirmed groups',()=>{
 const a='a'.repeat(32),b='b'.repeat(32),target='c'.repeat(32),existing='d'.repeat(32);
 const pk='lyra.client.projects.project-disclosure',gk='lyra.client.projects.group-disclosure';
 const source=storage({[pk]:JSON.stringify({[a]:false,[b]:true}),[gk]:JSON.stringify({[a+'/first']:false,[a+'/missing']:true,[b+'/other']:false})});
 const data=exportPortableTreeUi(source,[a],true);
 assert.deepEqual(data,{projects:{[a]:false},groups:{[a+'/first']:false,[a+'/missing']:true}});
 assert.deepEqual(exportPortableTreeUi(source,[a],false).groups,{});
 const dest=storage({[pk]:JSON.stringify({[existing]:true}),[gk]:JSON.stringify({[existing+'/saved']:false})});
 assert.equal(importPortableTreeUi(dest,data,[{source_id:a,project_id:target}],[{source_id:a,project_id:target,group_ids:['first']}]),2);
 assert.deepEqual(JSON.parse(dest.getItem(pk)),{[existing]:true,[target]:false});
 assert.deepEqual(JSON.parse(dest.getItem(gk)),{[existing+'/saved']:false,[target+'/first']:false});
 const noHistory=storage({});
 assert.equal(importPortableTreeUi(noHistory,data,[{source_id:a,project_id:target}],[]),1);
 assert.deepEqual(JSON.parse(noHistory.getItem(gk)),{});
 assert.equal(importPortableTreeUi(storage({}),data,[],[]),0);
});
test('tree archive validates scope keys and boolean values',()=>{
 assert.throws(()=>parsePortableTreeUi({projects:{'lyra-browser-credential':true},groups:{}}));
 assert.throws(()=>parsePortableTreeUi({projects:{},groups:{['a'.repeat(32)+'/../bad']:true}}));
 assert.throws(()=>parsePortableTreeUi({projects:{['a'.repeat(32)]:'true'},groups:{}}));
});
