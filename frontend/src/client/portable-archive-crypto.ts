// Binary .lyra envelope. Passwords never leave the browser for the outer
// layer; API/MCP credentials may additionally use the existing server seal.
// Layout: magic[7], version[1], salt[16], nonce[12], ciphertext + GCM tag[16].
const magic=new TextEncoder().encode('LYRAENC');
const version=1, headerSize=36, tagSize=16, rounds=600_000;
export const archiveLimit=96*1024*1024;
export const encryptedArchiveLimit=archiveLimit+headerSize+tagSize;
export function archiveCryptoAvailable(){return !!globalThis.crypto?.subtle&&typeof globalThis.crypto.getRandomValues==='function';}
export function validArchivePassword(password:string){
 return Array.from(password).length>=12&&new TextEncoder().encode(password).length<=1024&&!password.includes('\0');
}
export function isEncryptedArchive(prefix:ArrayBuffer){
 const bytes=new Uint8Array(prefix);
 return bytes.length>=magic.length&&magic.every((byte,i)=>bytes[i]===byte);
}
function requireCrypto(){
 if(!archiveCryptoAvailable())throw new Error('Для шифрования архива открой Lyra Client через localhost или HTTPS.');
 return globalThis.crypto;
}
async function derive(password:string,salt:Uint8Array<ArrayBuffer>){
 if(!validArchivePassword(password))throw new Error('Пароль: минимум 12 символов, максимум 1024 байта.');
 const crypto=requireCrypto(),raw=new TextEncoder().encode(password);
 try{
  const material=await crypto.subtle.importKey('raw',raw,'PBKDF2',false,['deriveKey']);
  return await crypto.subtle.deriveKey({name:'PBKDF2',hash:'SHA-256',salt,iterations:rounds},material,{name:'AES-GCM',length:256},false,['encrypt','decrypt']);
 }finally{raw.fill(0);}
}
export async function sealArchive(plain:ArrayBuffer,password:string):Promise<Blob>{
 if(!plain.byteLength||plain.byteLength>archiveLimit)throw new Error('Архив превышает допустимый размер 96 МиБ.');
 const crypto=requireCrypto();
 const header=new Uint8Array(headerSize);
 header.set(magic);header[7]=version;
 crypto.getRandomValues(header.subarray(8));
 const key=await derive(password,header.slice(8,24));
 const encrypted=await crypto.subtle.encrypt({name:'AES-GCM',iv:header.slice(24,36),additionalData:header,tagLength:128},key,plain);
 return new Blob([header,encrypted],{type:'application/octet-stream'});
}
export async function openArchive(sealed:ArrayBuffer,password:string):Promise<ArrayBuffer>{
 if(sealed.byteLength<=headerSize+tagSize||sealed.byteLength>encryptedArchiveLimit||!isEncryptedArchive(sealed))throw new Error('Повреждённый или слишком большой зашифрованный архив.');
 const header=new Uint8Array(sealed,0,headerSize);
 if(header[7]!==version)throw new Error('Неподдерживаемая версия зашифрованного архива.');
 const crypto=requireCrypto();
 const key=await derive(password,header.slice(8,24));
 try{
  return await crypto.subtle.decrypt({name:'AES-GCM',iv:header.slice(24,36),additionalData:header,tagLength:128},key,new Uint8Array(sealed,headerSize));
 }catch{throw new Error('Неверный пароль или повреждённый архив.');}
}
