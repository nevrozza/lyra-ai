import test from 'node:test';
import assert from 'node:assert/strict';
import {uiRevisionChanged} from '../src/client/ui-revision.ts';
test('only a genuine different embedded UI revision requests a reload',()=>{
 const old='0123456789abcdef',next='fedcba9876543210';
 assert.equal(uiRevisionChanged(old,next),true);
 assert.equal(uiRevisionChanged(old,old),false);
 for(const invalid of [undefined,null,'','__LYRA_UI_REVISION__','error',42]){
   assert.equal(uiRevisionChanged(old,invalid),false);
   assert.equal(uiRevisionChanged(invalid,next),false);
 }
});
