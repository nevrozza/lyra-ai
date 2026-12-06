import test from 'node:test';
import assert from 'node:assert/strict';
import {namedFolderBinding,namedFolderDisplay} from '../src/client/named-folder-paths.ts';

const roots=[{id:'primary',root:'/project'},{id:'extra',root:'/art'}];
test('maps full paths to existing approved roots, including the root itself',()=>{
 assert.deepEqual(namedFolderBinding('/project',roots,false),{root_id:'primary',path:''});
 assert.deepEqual(namedFolderBinding('/art/ref/sprites/',roots,false),{root_id:'extra',path:'ref/sprites'});
 assert.equal(namedFolderDisplay({name:'Art',purpose:'refs',root_id:'extra',path:'ref/sprites'},roots,false),'/art/ref/sprites');
 assert.equal(namedFolderDisplay({name:'Art',purpose:'refs',root_id:null,path:'ref'},roots,false),'');
});
test('rejects outside roots, sibling prefixes, case mismatches, traversal and invalid relative components',()=>{
 for(const path of ['/project2/art','/Project/art','/project/../art','/project/./art','project/art','/project/a\\b','/project/a.','/project/a ','/project/'+ 'я'.repeat(257)])assert.equal(namedFolderBinding(path,roots,false),undefined,path);
 assert.equal(namedFolderBinding('/project/a',[...roots,{id:'overlap',root:'/project/a'}],false),undefined);
});
test('maps Windows drive and UNC paths without exposing an absolute path to the wire format',()=>{
 const win=[{id:'primary',root:'D:\\Game'},{id:'unc',root:'\\\\server\\share\\art'}];
 assert.deepEqual(namedFolderBinding('d:/game/assets/refs',win,true),{root_id:'primary',path:'assets/refs'});
 assert.deepEqual(namedFolderBinding('\\\\?\\UNC\\server\\share\\art\\refs',win,true),{root_id:'unc',path:'refs'});
 assert.deepEqual(namedFolderBinding('\\\\?\\D:\\Game',win,true),{root_id:'primary',path:''});
 assert.equal(namedFolderBinding('D:\\Games\\asset',win,true),undefined);
 assert.equal(namedFolderBinding('D:Game\\assets',win,true),undefined);
 assert.equal(namedFolderBinding('D:\\Game\\..\\elsewhere',win,true),undefined);
 assert.equal(namedFolderDisplay({name:'Art',purpose:'refs',root_id:'primary',path:'assets/refs'},win,true),'D:\\Game\\assets\\refs');
});
test('supports the filesystem root and preserves POSIX directory spelling',()=>{
 assert.deepEqual(namedFolderBinding('/home/Art',[{id:'primary',root:'/'}],false),{root_id:'primary',path:'home/Art'});
 assert.equal(namedFolderDisplay({name:'Art',purpose:'refs',root_id:'primary',path:'home/Art'},[{id:'primary',root:'/'}],false),'/home/Art');
});
