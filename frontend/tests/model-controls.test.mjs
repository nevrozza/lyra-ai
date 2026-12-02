import test from 'node:test';
import assert from 'node:assert/strict';
import { actionRequest, analysisPath, benchmarkPath, globalWritePath } from '../src/api/model-paths.ts';
import { benchmarkMemoryBlocked, selectedModels, moveModel } from '../src/state/benchmark-order.ts';

test('model actions address the correct engine', () => {
  assert.deepEqual(actionRequest('qwen','unpin'), {path:'/model/pin',body:{pinned:false}});
  assert.deepEqual(actionRequest('rustingstrata::qwen','unload'), {path:'/model/rustingstrata/action',body:{model:'rustingstrata::qwen',action:'unload'}});
  assert.equal(benchmarkPath('rustingstrata::qwen'),'/model/rustingstrata/benchmark');
  assert.equal(analysisPath('both'),'/model/benchmark/both/analysis');
  assert.throws(()=>globalWritePath('/client-api/projects/run'));
  assert.throws(()=>globalWritePath('/model/routing?unexpected=true'));
  assert.equal(globalWritePath('/model/intelligence?mode=rustingstrata'),'/model/intelligence?mode=rustingstrata');
});
test('mixed-engine benchmark selection keeps order and excludes removed names', () => {
  const names=['qwen','rustingstrata::qwen','gemma'];
  assert.deepEqual(selectedModels(names,'gemma'),['gemma']);
  assert.deepEqual(selectedModels(names,'gemma',['rustingstrata::qwen','missing','qwen','qwen']),['rustingstrata::qwen','qwen']);
  assert.deepEqual(moveModel(names,'rustingstrata::qwen',-1),['rustingstrata::qwen','qwen','gemma']);
});
test('benchmarks fail closed on unknown engine state, pinned or unrelated runners', () => {
  const stopped={models:null,ollama_confirmed_stopped:true,rustingstrata_confirmed_stopped:true};
  assert.equal(benchmarkMemoryBlocked(stopped,['qwen']),false);
  assert.equal(benchmarkMemoryBlocked({...stopped,ollama_confirmed_stopped:false},['qwen']),true);
  assert.equal(benchmarkMemoryBlocked({...stopped,models:[{name:'other'}]},['qwen']),true);
  assert.equal(benchmarkMemoryBlocked({...stopped,models:[{name:'qwen:latest'}]},['qwen']),false);
  assert.equal(benchmarkMemoryBlocked({...stopped,rustingstrata_residency:{pinned:true,loading:false,busy:0,model:'rustingstrata::qwen'}},['rustingstrata::qwen']),true);
});
