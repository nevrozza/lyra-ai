import type {NamedFolder} from './types';

// Convert an absolute path to the existing pinned-root reference format.
// POSIX matching is case sensitive; traversal components are never collapsed.
// The backend still verifies actual directory existence and pinned identity.
export function namedFolderBinding(value:string,roots:{id:string;root:string}[],windows:boolean):Pick<NamedFolder,'root_id'|'path'>|undefined{
 const parts=(path:string)=>{
  const p=windows?path.replace(/\\/g,'/').replace(/^\/\/\?\/UNC\//i,'//').replace(/^\/\/\?\//,''):path;
  if(!(windows?/^(?:[a-z]:\/|\/\/[^/]+\/[^/]+(?:\/|$))/i.test(p):p.startsWith('/')))return undefined;
  const prefix=windows&&p.startsWith('//')?'//':p.startsWith('/')?'/':'';
  const components=p.slice(prefix.length).split('/').filter(Boolean);
  if(components.some(part=>part==='.'||part==='..'))return undefined;
  return {prefix,components};
 };
 const target=parts(value);
 if(!target)return undefined;
 const equal=(a:string,b:string)=>windows?a.toLowerCase()===b.toLowerCase():a===b;
 const matches=roots.flatMap(root=>{
  const base=parts(root.root);
  if(!base||base.prefix!==target.prefix||base.components.length>target.components.length||!base.components.every((part,i)=>equal(part,target.components[i])))return [];
  const relative=target.components.slice(base.components.length);
  if(relative.some(part=>/[\\:<>"|?*\x00-\x1f\x7f-\x9f]/.test(part)||/[. ]$/.test(part)))return [];
  const path=relative.join('/');
  return new TextEncoder().encode(path).length<=512?[{root_id:root.id,path}]:[];
 });
 return matches.length===1?matches[0]:undefined;
}
export function namedFolderDisplay(folder:NamedFolder,roots:{id:string;root:string}[],windows:boolean){
 const root=roots.find(r=>r.id===folder.root_id)?.root;
 if(!root)return '';
 const separator=windows?'\\':'/';
 return folder.path?root.replace(windows?/[\\/]+$/:/\/+$/,'')+separator+(windows?folder.path.replace(/\//g,'\\'):folder.path):root;
}

