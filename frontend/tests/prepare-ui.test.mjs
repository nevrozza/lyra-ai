import test from 'node:test';
import assert from 'node:assert/strict';
import {supportedNode,htmlAssets} from '../prepare-ui.mjs';
test('supported build Node versions match Vite requirements',()=>{
  for(const version of ['20.19.0','22.12.0','24.0.0'])assert.equal(supportedNode(version),true);
  for(const version of ['18.20.0','20.18.9','21.0.0','22.11.0'])assert.equal(supportedNode(version),false);
});
test('only embedded Vite assets are selected for output verification',()=>{
  assert.deepEqual(htmlAssets('<script src="/ui-assets/app-Ab_1.js"></script><link href="/ui-assets/app.css"><link href="/lyra.webmanifest"><a href="https://example.com/x">'),['/ui-assets/app-Ab_1.js','/ui-assets/app.css']);
  assert.deepEqual(htmlAssets('<script src="/ui-assets/../secret.js"></script>'),[]);
});
