import {create} from 'zustand';
type Host={element:HTMLDivElement;project:number;chat:number;task?:number};
export const useCommandHost=create<{host:Host|null}>(()=>({host:null}));
export function commandMatchesHost(owner:{project_id:number;chat_id:number}|undefined,host:Host|null){
 return !!owner&&!!host&&owner.project_id===host.project&&(owner.chat_id===host.chat||owner.chat_id===host.task);
}
