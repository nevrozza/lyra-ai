import test from 'node:test';
import assert from 'node:assert/strict';
import {visibleInactivity} from '../src/state/watchdog-timing.ts';
test('hides normal generation gaps and shows real idle time starting at five seconds',()=>{
 const timing={deadline_ms:120000,budget_seconds:120};
 assert.equal(visibleInactivity(timing,0),null);
 assert.equal(visibleInactivity(timing,4999),null);
 assert.equal(visibleInactivity(timing,5000),5);
 assert.equal(visibleInactivity(timing,32000),32);
 assert.equal(visibleInactivity(timing,150000),120);
 assert.equal(visibleInactivity({deadline_ms:152000,budget_seconds:120},32000),null);
 assert.equal(visibleInactivity({deadline_ms:300000,budget_seconds:300},120000),120);
});
