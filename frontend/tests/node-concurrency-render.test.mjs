import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const source=name=>readFileSync(new URL('../src/client/'+name+'.tsx',import.meta.url),'utf8');

test('each API and Open WebUI node renders one concurrency control',()=>{
 for(const name of ['WebuiSession','ApiConnections']){
  assert.equal((source(name).match(/<ConcurrencySettings\b/g)??[]).length,1,name);
 }
});

test('WebUI concurrency and usage siblings use separate React key namespaces',()=>{
 const code=source('WebuiSession');
 assert.match(code,/<ConcurrencySettings\s+key=\{'concurrency:'\+\(s\.node_id\?\?s\.origin\?\?'webui'\)\}/);
 assert.match(code,/<WebuiUsagePanel\s+key=\{'usage:'\+\(s\.node_id\?\?s\.origin\?\?'webui'\)\}/);
});
