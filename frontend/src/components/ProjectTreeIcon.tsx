import type {ProjectTreeState} from '../client/project-queue';
export function TreeIcon({kind}:{kind:'project'|'group'|'chat'}){return <svg className="compute-tree-icon" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" aria-hidden="true">{kind==='project'?<path d="M3 6h7l2 2h9v12H3z"/>:kind==='group'?<><rect x="5" y="5" width="14" height="14" rx="3"/><path d="M9 10h6M9 14h6"/></>:<path d="M4 4h16v13H9l-5 4z"/>}</svg>}

/** One shared status glyph for the Client and read-only Compute tree. */
export function TreeStatusIcon({status}:{status:ProjectTreeState}){
 if(!status)return null;
 const label={error:'Требует действия · ошибка',queued:'В очереди',busy:'В работе',done:'Завершено'}[status];
 return <span className="client-tree-state compute-tree-status" data-state={status} role="img" aria-label={label} title={label}><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{status==='busy'?<path d="M8 2a6 6 0 1 1-6 6"/>:status==='done'?<path d="m3 8 3.2 3.2L13 4.4"/>:status==='queued'?<><circle cx="8" cy="8" r="6"/><path d="M8 4.5V8l2.5 1.5"/></>:<><circle cx="8" cy="8" r="6"/><path d="M8 4.5v4"/><circle cx="8" cy="11.5" r=".7" fill="currentColor" stroke="none"/></>}</svg></span>;
}
