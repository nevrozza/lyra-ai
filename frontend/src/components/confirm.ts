// One shared, keyboard-accessible confirmation for desktop and client.
// No HTML injection; cancel is the default focused action.
import {isDialogBackdrop} from './Dialog';
let active=false;
export function confirmAction(message:string):Promise<boolean>{
 if(active)return Promise.resolve(false);
 const dialog=document.createElement('dialog');
 dialog.className='react-editor lyra-confirm-dialog';
 dialog.setAttribute('aria-label','Подтверждение действия');
 const heading=document.createElement('h2');heading.textContent='Подтверждение действия';
 const detail=document.createElement('p');detail.textContent=message;
 const actions=document.createElement('div');actions.className='react-composer-actions lyra-confirm-actions';
 const cancel=document.createElement('button');cancel.type='button';cancel.className='unload';cancel.textContent='Отмена';
 const yes=document.createElement('button');yes.type='button';yes.textContent='Продолжить';
 actions.append(cancel,yes);dialog.append(heading,detail,actions);
 const previous=document.activeElement instanceof HTMLElement?document.activeElement:null;
 return new Promise(resolve=>{
  let settled=false;
  const finish=(answer:boolean)=>{if(settled)return;settled=true;active=false;if(dialog.open)dialog.close();dialog.remove();if(previous?.isConnected)previous.focus({preventScroll:true});resolve(answer);};
  cancel.addEventListener('click',()=>finish(false));
  yes.addEventListener('click',()=>finish(true));
  let outside=false;
  const onBackdrop=(event:MouseEvent)=>isDialogBackdrop({target:event.target,currentTarget:dialog,clientX:event.clientX,clientY:event.clientY});
  dialog.addEventListener('pointerdown',e=>{outside=e.button===0&&onBackdrop(e);});
  dialog.addEventListener('pointercancel',()=>{outside=false;});
  dialog.addEventListener('click',e=>{const dismiss=outside&&onBackdrop(e);outside=false;if(dismiss)finish(false);});
  dialog.addEventListener('cancel',e=>{e.preventDefault();finish(false);});
  dialog.addEventListener('close',()=>finish(false));
  active=true;document.body.append(dialog);
  try{dialog.showModal();cancel.focus();}catch{finish(false);}
 });
}
