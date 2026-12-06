import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const preload = fileURLToPath(new URL('../../crates/lyra-workspace/src/pi-runtime/inference.cjs', import.meta.url));

test('protected inference keeps the original RPC stdout after Pi redirects ordinary stdout', { timeout: 10000 }, async t => {
  const script = `
    // Equivalent to Pi RPC takeOverStdout: ordinary writes go to stderr.
    process.stdout.write = process.stderr.write.bind(process.stderr);
    process.stdout.write("ordinary diagnostic\\n");
    process.stdin.once("data", async chunk => {
      try {
        const prompt = JSON.parse(chunk.toString());
        if (prompt.type !== "prompt" || prompt.message !== "transport-test") throw Error("wrong forwarded prompt");
        const response = await globalThis[Symbol.for("lyra.protectedInferenceFetch")](
          "http://lyra-inference.invalid/v1/chat/completions",
          {method:"POST", body:JSON.stringify({model:"test", messages:[{role:"user", content:prompt.message}], stream:true})}
        );
        if (response.status !== 200 || await response.text() !== "ok") throw Error("wrong broker response");
        process.exit(0);
      } catch (error) {
        process.stderr.write(String(error) + "\\n");
        process.exit(1);
      }
    });
  `;
  const child = spawn(process.execPath, ['--require', preload, '-e', script], {stdio:['pipe','pipe','pipe']});
  t.after(() => child.kill());
  const exited = once(child, 'exit');
  let stderr = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', chunk => { stderr += chunk; });
  const reader = createInterface({input:child.stdout, crlfDelay:Infinity});
  t.after(() => reader.close());
  const lines = reader[Symbol.asyncIterator]();
  const next = async () => {
    const line = await lines.next();
    assert.equal(line.done, false, 'broker must write protocol frames to stdout');
    return JSON.parse(line.value);
  };
  const send = value => child.stdin.write(JSON.stringify(value) + '\n');
  const reply = (id, result) => send({type:'lyra_inference_reply', id, ok:true, result});
  send({type:'prompt', message:'transport-test'});
  const start = await next();
  assert.equal(start.type, 'lyra_inference_request');
  assert.equal(start.operation, 'start');
  assert.equal(start.body.messages[0].content, 'transport-test');
  reply(start.id, {status:200, content_type:'text/plain'});
  const pull = await next();
  assert.equal(pull.operation, 'pull');
  assert.equal(pull.request, start.id);
  reply(pull.id, {chunk:Buffer.from('ok').toString('base64')});
  const end = await next();
  assert.equal(end.operation, 'pull');
  assert.equal(end.request, start.id);
  reply(end.id, {done:true});
  assert.deepEqual(await exited, [0, null], stderr);
  assert.match(stderr, /ordinary diagnostic/);
  assert.doesNotMatch(stderr, /lyra_inference_request|transport-test/);
});

test('protected preload leaves inherited worker stdio intact and denies worker inference', {timeout: 10000}, async t => {
  const workerScript = `
    const {parentPort} = require("node:worker_threads");
    let received = "";
    process.stdin.setEncoding("utf8");
    process.stdin.on("data", chunk => received += chunk);
    process.stdin.on("end", async () => {
      let denied = false;
      try {
        await fetch("http://lyra-inference.invalid/v1/chat/completions", {method:"POST"});
      } catch (error) {
        denied = error.message === "Protected Pi worker has no inference broker";
      }
      parentPort.postMessage({received, denied, broker:typeof globalThis[Symbol.for("lyra.protectedInferenceFetch")]});
    });
  `;
  const script = `
    const {Worker} = require("node:worker_threads");
    const {once} = require("node:events");
    const assert = require("node:assert/strict");
    (async () => {
      for (let i=0; i<3; i++) {
        const worker = new Worker(${JSON.stringify(workerScript)}, {eval:true, stdin:true});
        const message = once(worker, "message");
        const exit = once(worker, "exit");
        worker.stdin.end("worker-input-" + i + "\\n");
        const [[result], [code]] = await Promise.all([message, exit]);
        assert.equal(code, 0);
        assert.deepEqual(result, {received:"worker-input-" + i + "\\n", denied:true, broker:"undefined"});
      }
      assert.equal(typeof globalThis[Symbol.for("lyra.protectedInferenceFetch")], "function");
      // The main Pi thread still forwards host commands through its RPC pipe.
      const inputPromise = once(process.stdin, "data");
      process.stdout.write("ready\\n");
      const [input] = await inputPromise;
      assert.deepEqual(JSON.parse(input.toString()), {type:"prompt", message:"after-workers"});
      process.exit(0);
    })().catch(error => { console.error(error); process.exit(1); });
  `;
  const child = spawn(process.execPath, ['--require', preload, '-e', script], {stdio:['pipe','pipe','pipe']});
  t.after(() => child.kill());
  let stderr = '';
  let stdout = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', chunk => {stderr += chunk;});
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', chunk => {
    stdout += chunk;
    if(stdout === 'ready\n') child.stdin.write(JSON.stringify({type:'prompt', message:'after-workers'}) + '\n');
  });
  const closed = once(child, 'close');
  assert.deepEqual(await closed, [0, null], stderr);
  assert.equal(stdout, 'ready\n', 'worker must not write broker frames to host stdout');
});
