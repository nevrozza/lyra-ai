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

import {mkdtempSync,mkdirSync,writeFileSync,readFileSync,existsSync,rmSync,copyFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {spawnSync} from 'node:child_process';

test('incremental builder checks inputs and outputs, fails closed on build errors',()=>{
  const base=mkdtempSync(join(tmpdir(),'lyra-ui-test-'));
  const root=join(base,'frontend');
  const put=(path,text)=>writeFileSync(join(root,path),text);
  try{
    mkdirSync(join(root,'src'),{recursive:true});
    mkdirSync(join(base,'web'));
    copyFileSync(fileURLToPath(new URL('../prepare-ui.mjs',import.meta.url)),join(root,'prepare-ui.mjs'));
    for(const file of ['package.json','tsconfig.json','vite.config.ts','index.html','client.html','src/main.tsx','../web/app.css','../web/client.css'])put(file,'fixture');
    // Simulates npm only; never downloads dependencies or claims a Vite build.
    put('fake-npm.mjs',`
      import {mkdirSync,writeFileSync,appendFileSync} from 'node:fs';
      appendFileSync('calls',process.argv[2]+'\\n');
      if(process.argv[2]==='ci'){
        for(const dependency of ['vite','typescript']){
          mkdirSync('node_modules/'+dependency,{recursive:true});
          writeFileSync('node_modules/'+dependency+'/package.json','{}');
        }
      } else {
        if(process.env.LYRA_TEST_FAIL==='1')process.exit(7);
        mkdirSync('dist/ui-assets',{recursive:true});
        writeFileSync('dist/index.html','__LYRA_UI_REVISION__<script src="/ui-assets/app.js"></script>');
        writeFileSync('dist/client.html','<script src="/ui-assets/client.js"></script>');
        for(const file of ['app.js','client.js','app.css'])writeFileSync('dist/ui-assets/'+file,'fixture');
      }
    `);
    const run=(fail=false)=>spawnSync(process.execPath,[join(root,'prepare-ui.mjs')],{
      cwd:root,encoding:'utf8',env:{...process.env,npm_execpath:join(root,'fake-npm.mjs'),LYRA_TEST_FAIL:fail?'1':'0'},
    });
    const calls=()=>readFileSync(join(root,'calls'),'utf8').trim().split('\n');
    const stamp=join(root,'dist','.lyra-build.json');
    assert.equal(run().status,1,'missing lock must stop before npm');
    assert.equal(existsSync(join(root,'calls')),false);
    put('package-lock.json','first lock');
    assert.equal(run().status,0);
    assert.deepEqual(calls(),['ci','run']);
    assert.equal(run().status,0);
    assert.deepEqual(calls(),['ci','run'],'unchanged build skips npm');
    put('src/main.tsx','changed source');
    assert.equal(run().status,0);
    assert.deepEqual(calls(),['ci','run','run']);
    put('dist/ui-assets/app.js','changed output');
    assert.equal(run().status,0);
    assert.deepEqual(calls(),['ci','run','run','run']);
    put('package-lock.json','changed lock');
    assert.equal(run().status,0);
    assert.deepEqual(calls(),['ci','run','run','run','ci','run']);
    put('src/main.tsx','failing source');
    assert.equal(run(true).status,1);
    assert.equal(existsSync(stamp),false,'failed build cannot retain successful stamp');
    assert.equal(run().status,0);
    assert.equal(existsSync(stamp),true);
  }finally{rmSync(base,{recursive:true,force:true});}
});
