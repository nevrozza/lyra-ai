import test from 'node:test';
import assert from 'node:assert/strict';
import {defaultSplitWidth,readSplitWidth,splitWidthAt,clampSplitWidth} from '../src/state/split-layout.ts';
test('split width excludes the separator and follows the pointer',()=>{
 assert.equal(splitWidthAt(508,0,1016),50);
 assert.equal(splitWidthAt(708,100,1016),60);
 assert.equal(splitWidthAt(0,0,1016),30);
 assert.equal(splitWidthAt(1016,0,1016),70);
});
test('saved split width is validated and defaults match previous proportions',()=>{
 assert.equal(readSplitWidth('45'),45);
 for(const value of [null,'','bad','Infinity','5','95'])assert.equal(readSplitWidth(value),defaultSplitWidth);
 assert.equal(clampSplitWidth(NaN),defaultSplitWidth);
 assert.equal(splitWidthAt(8,0,16),defaultSplitWidth);
});
