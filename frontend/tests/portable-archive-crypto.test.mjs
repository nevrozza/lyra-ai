import test from 'node:test';
import assert from 'node:assert/strict';
import {archiveCryptoAvailable,archiveLimit,encryptedArchiveLimit,isEncryptedArchive,openArchive,sealArchive,validArchivePassword} from '../src/client/portable-archive-crypto.ts';
const password='a unique long passphrase';
const plain=new TextEncoder().encode(JSON.stringify({format:'lyra-client-settings',version:5,history:{test:'private conversation'},ui:{width:'300'}})).buffer;
test('full archive roundtrip with random salt and nonce',async()=>{
 assert.ok(archiveCryptoAvailable());
 const a=await (await sealArchive(plain,password)).arrayBuffer();
 const b=await (await sealArchive(plain,password)).arrayBuffer();
 assert.ok(isEncryptedArchive(a.slice(0,8)));
 assert.equal(isEncryptedArchive(plain),false);
 assert.notDeepEqual(new Uint8Array(a),new Uint8Array(b));
 assert.equal(a.byteLength,plain.byteLength+52);
 assert.equal(encryptedArchiveLimit,archiveLimit+52);
 assert.ok(!new TextDecoder().decode(a).includes('private conversation'));
 assert.deepEqual(await openArchive(a,password),plain);
});
test('wrong passwords, header and payload modifications are rejected',async()=>{
 const bytes=await (await sealArchive(plain,password)).arrayBuffer();
 await assert.rejects(openArchive(bytes,'incorrect passphrase'),/Неверный пароль/);
 for(const offset of [8,24,36,bytes.byteLength-1]){
  const altered=bytes.slice(0);new Uint8Array(altered)[offset]^=1;
  await assert.rejects(openArchive(altered,password),/Неверный пароль/);
 }
 const version=bytes.slice(0);new Uint8Array(version)[7]=255;
 await assert.rejects(openArchive(version,password),/версия/);
 await assert.rejects(openArchive(bytes.slice(0,36),password),/Повреждённый/);
});
test('password constraints match the inner credential seal',()=>{
 assert.ok(validArchivePassword('абвгдежзийкл'));
 assert.equal(validArchivePassword('абвгдежзийк'),false);
 assert.equal(validArchivePassword('a'.repeat(1025)),false);
 assert.equal(validArchivePassword('a'.repeat(12)+'\0'),false);
});
