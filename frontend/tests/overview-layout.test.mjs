import test from 'node:test';
import assert from 'node:assert/strict';
import {defaultOverviewWidths,parseOverviewWidths,resizeOverviewWidths} from '../src/state/overview-layout.ts';
test('resize moves only adjacent columns',()=>{
 const next=resizeOverviewWidths(defaultOverviewWidths,0,100,1200,3);
 assert.deepEqual(next,[1.25,.75,1]);
 assert.deepEqual(resizeOverviewWidths(defaultOverviewWidths,1,-100,1200,3),[1,.75,1.25]);
});
test('clamps both neighbors, leaves the third column unchanged on narrow screens',()=>{
 const next=resizeOverviewWidths(defaultOverviewWidths,0,1000,800,2);
 assert.ok(Math.abs(next[0]-1.45)<1e-10);
 assert.ok(Math.abs(next[1]-.55)<1e-10);
 assert.equal(next[2],1);
 assert.equal(resizeOverviewWidths(next,1,10,800,2),next);
});
test('validates persisted widths',()=>{
 assert.deepEqual(parseOverviewWidths('[2,1,1]'),[1.5,.75,.75]);
 for(const value of [null,'bad','[0,1,2]','[1,2]','[1e999,1,2]'])assert.deepEqual(parseOverviewWidths(value),defaultOverviewWidths);
});
