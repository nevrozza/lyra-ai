// Drafts contain browser Files only; durable chat state contains server IDs.
export const attachmentTypes=['image/png','image/jpeg','image/webp','image/gif'];
export const maxAttachments=4;
export const maxAttachmentBytes=32*1024*1024;
export type DraftImage={id:string;file:File};
export function checkAttachments(files:Pick<File,'type'|'size'>[]):string|undefined{
 if(files.length>maxAttachments)return 'Можно прикрепить до 4 изображений.';
 if(files.some(file=>!attachmentTypes.includes(file.type)||!Number.isSafeInteger(file.size)||file.size<=0))return 'Поддерживаются только PNG, JPEG, WebP и GIF.';
 if(files.reduce((sum,file)=>sum+file.size,0)>maxAttachmentBytes)return 'Суммарный размер изображений — не более 32 МиБ.';
}
export function encodeAttachment(file:File):Promise<{mime_type:string;data:string}>{
 return new Promise((resolve,reject)=>{
  const reader=new FileReader();
  reader.onerror=()=>reject(new Error('Не удалось прочитать изображение.'));
  reader.onabort=()=>reject(new Error('Чтение изображения прервано.'));
  reader.onload=()=>{
   const value=reader.result;
   if(typeof value!=='string'||!value.includes(';base64,')){reject(new Error('Не удалось закодировать изображение.'));return;}
   resolve({mime_type:file.type,data:value.split(';base64,',2)[1]});
  };
  reader.readAsDataURL(file);
 });
}

export type ChatImageQuality='preview'|'high'|'original';
export function checkChatQuality(files:Pick<File,'size'>[],quality:ChatImageQuality):string|undefined{
 if(quality!=='original')return;
 const sizes=files.map(file=>Math.ceil(file.size/3)*4);
 if(sizes.some(n=>n>4*1024*1024)||sizes.reduce((a,b)=>a+b,0)>8*1024*1024)return 'Оригиналы не помещаются в бюджет передачи. Выбери High или прикрепи меньше изображений.';
}
