import test from 'node:test';
import assert from 'node:assert/strict';
import {initialDevice,unresolvedClient} from '../src/state/navigation.ts';
const id='a'.repeat(64);
test('legacy client deep links cannot fall back to local scope',()=>{
 assert.equal(initialDevice('/',new URLSearchParams()),null);
 assert.equal(initialDevice('/client-dashboard',new URLSearchParams()),unresolvedClient);
 assert.equal(initialDevice('/client-dashboard',new URLSearchParams({device:id})),id);
 assert.equal(initialDevice('/',new URLSearchParams({client:'invalid'})),unresolvedClient);
});
