import test from 'node:test';
import assert from 'node:assert/strict';
import {computeEndpoint,endpoint,validVersion} from '../src/state/endpoint.ts';
test('Compute listener accepts only loopback or private IPv4 with valid port',()=>{
 for(const ip of ['127.0.0.1','10.1.2.3','172.31.0.1','192.168.1.5'])assert.equal(endpoint(ip,8789),ip+':8789');
 for(const ip of ['0.0.0.0','8.8.8.8','172.32.0.1','192.168.01.1','localhost','::1'])assert.equal(endpoint(ip,8789),'');
 for(const port of [0,65536,'1.5','-1'])assert.equal(endpoint('127.0.0.1',port),'');
});
test('Client accepts public Compute relay addresses',()=>{
 for(const ip of ['78.17.98.102','127.0.0.1','10.1.2.3','192.168.1.5'])assert.equal(computeEndpoint(ip,8789),ip+':8789');
 for(const ip of ['0.0.0.0','169.254.1.1','224.0.0.1','255.255.255.255','192.168.01.1','localhost','::1'])assert.equal(computeEndpoint(ip,8789),'');
 for(const port of [0,65536,'1.5','-1'])assert.equal(computeEndpoint('78.17.98.102',port),'');
});
test('runtime versions are restricted to latest or exact semver',()=>{
 assert.equal(validVersion('latest'),true);assert.equal(validVersion('1.2.3'),true);
 for(const version of ['01.2.3','1.2','^1.2.3','../package','1.2.3-beta'])assert.equal(validVersion(version),false);
});
