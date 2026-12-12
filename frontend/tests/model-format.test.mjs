import test from 'node:test';
import assert from 'node:assert/strict';
import { checkModel } from '../src/client/modelFormat.ts';
function glb(json) {
  const body = new TextEncoder().encode(JSON.stringify(json));
  const bytes = new ArrayBuffer(20 + body.length);
  new Uint32Array(bytes, 0, 5).set([0x46546c67, 2, bytes.byteLength, body.length, 0x4e4f534a]);
  new Uint8Array(bytes, 20).set(body);
  return bytes;
}
test('only embedded models can open in the viewer', () => {
  const scene = { scenes: [{}] };
  checkModel(glb(scene));
  assert.throws(() => checkModel(glb({ ...scene, images: [{ uri: 'relative.png' }] })));
  assert.throws(() => checkModel(glb({ ...scene, buffers: [{ uri: 'https://example.org/a' }] })));
  assert.throws(() => checkModel(glb(scene).slice(0, -1)));
  assert.throws(() => checkModel(new ArrayBuffer(20)));
});
