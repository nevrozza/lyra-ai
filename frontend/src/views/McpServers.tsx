import { useEffect, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { toolRequest,toolWritable } from '../api/tools';
import { ApiError } from '../api/read';
import { useConnection } from '../state/connections';
import { useToolMutation,toolKey } from '../state/tools';
import { activatingServers,parseConfig,replaceServer,safeEndpoint,type McpConfig,type McpServer } from '../state/mcp-config';
import { QueryState } from '../components/QueryState';
import { Dialog } from './ProjectActions';
import { Switch } from '../components/Switch';
import { McpServerForm } from '../components/McpServerForm';
const endpoint='/settings/mcp-servers';
type Editor={base:McpConfig;etag:string;text:string;name:string;oldName?:string;raw:boolean;review?:boolean};
export function McpServers(){
  const online=useConnection(state=>state.online);
  // Config contains credentials. Do not retain it after leaving this panel.
  const query=useQuery({queryKey:toolKey('mcp'),enabled:online,gcTime:0,retry:false,
    queryFn:({signal})=>toolRequest<McpConfig>(endpoint,{signal})});
  const action=useToolMutation('mcp');
  const [editor,setEditor]=useState<Editor>();
  const [error,setError]=useState('');
  const [filter,setFilter]=useState<'all'|'enabled'|'disabled'>('all');
  const config=query.data?.data,etag=query.data?.etag;
  const denied=query.error instanceof ApiError&&[401,403].includes(query.error.status);
  useEffect(()=>{if(denied||!online)setEditor(undefined);},[denied,online]);
  const writable=toolWritable()&&!denied&&!query.isError&&!query.isFetching&&!query.isStale&&!action.pending&&!!config&&!!etag;
  function edit(name?:string,raw=false,review=false){
    if(!writable||!config||!etag)return;
    const server=name&&Object.hasOwn(config.mcpServers,name)?config.mcpServers[name]:{type:'stdio',command:'',enabled:false,exposure:'direct'};
    setError('');setEditor({base:config,etag,text:JSON.stringify(raw?config:server,null,2),name:name??'',oldName:name,raw,review});
  }
  async function persist(next:McpConfig,base:McpConfig,revision:string){
    if(!writable||revision!==etag){setError('Настройки изменились. Обнови список и открой редактор заново.');return false;}
    const activating=activatingServers(base,next);
    if(activating.length&&!window.confirm('Разрешить MCP-подключения: '+activating.join(', ')+'? Проверь команды, адреса и доступность инструментов.'))return false;
    const result=await action.perform<McpConfig>(endpoint,next,revision);
    if(result.ok){await query.refetch();return true;}
    return false;
  }
  async function submit(name?:string,server?:McpServer){
    if(!editor)return;
    setError('');
    try{
      const next=editor.raw?parseConfig(editor.text):replaceServer(editor.base,editor.oldName,name??editor.name,server??JSON.parse(editor.text) as McpServer);
      // Validate shape locally; the backend validates every field and the ETag.
      const checked=parseConfig(JSON.stringify(next));
      if(await persist(checked,editor.base,editor.etag))setEditor(undefined);
    }catch(e){setError(e instanceof Error?e.message:String(e));}
  }
  function change(name:string,server?:McpServer){
    if(!config||!etag)return;
    const entries=Object.entries(config.mcpServers).filter(([key])=>key!==name);
    void persist({mcpServers:Object.fromEntries(server?[...entries,[name,server]]:entries)},config,etag);
  }
  return <section className="panel"><header className="panel-header"><h2>MCP-серверы</h2><button className="unload" disabled={!writable} onClick={()=>edit()}>＋ Добавить</button></header>
    <div className="panel-body react-editor-body">
      <QueryState data={config} pending={query.isPending} error={query.error}>
        {config&&!denied&&online&&<>
          <div className="react-composer-actions"><div className="react-segments">{(['all','enabled','disabled'] as const).map(item=><button key={item} aria-pressed={filter===item} onClick={()=>setFilter(item)}>{item==='all'?'Все':item==='enabled'?'Включённые':'Выключенные'}</button>)}</div>
            <button className="unload" disabled={!writable} onClick={()=>edit(undefined,true)}>JSON</button>
            <button className="unload" disabled={query.isFetching||action.pending} onClick={()=>void query.refetch()}>Обновить</button></div>
          <ul className="settings-list">{Object.entries(config.mcpServers).filter(([,server])=>filter==='all'||(server.enabled!==false)===(filter==='enabled')).map(([name,server])=>
            <li className="settings-row" key={name}><div className="settings-info"><strong>{name}</strong><span className="secondary">{server.url?'HTTP':'stdio · локальный'} · {server.exposure??'direct'}</span><code>{safeEndpoint(server)}</code>{server.description&&<p>{server.description}</p>}</div>
              <div className="settings-actions"><Switch label={server.enabled===false?'Выключен':'Включён'} checked={server.enabled!==false} disabled={!writable} onChange={enabled=>{if(enabled)edit(name,false,true);else change(name,{...server,enabled:false});}}/>
                <button className="unload" disabled={!writable} onClick={()=>edit(name)}>Настройки</button><button className="unload" disabled={!writable} onClick={()=>{if(window.confirm('Удалить MCP-сервер '+name+'?'))change(name);}}>Удалить</button></div></li>)}</ul>
          {!Object.keys(config.mcpServers).length&&<p className="secondary">Нет подключённых MCP-серверов.</p>}
        </>}
      </QueryState>
      {(action.error||error)&&<p className="settings-feedback" data-error="true">{error||action.error}</p>}
      {editor&&online&&!denied&&<Dialog title={editor.raw?'Конфигурация MCP (JSON)':'Настройки MCP-сервера'} busy={action.pending} onClose={()=>{if(window.confirm('Закрыть редактор без сохранения?'))setEditor(undefined);}}>
        <p className="secondary">Локальные MCP-серверы запускают процессы с правами Lyra. HTTP-серверы могут получать данные и заголовки авторизации. Не публикуй конфигурацию.</p>
        {editor.raw?<><textarea rows={14} spellCheck={false} autoComplete="off" value={editor.text} readOnly={action.pending} onChange={e=>setEditor({...editor,text:e.target.value})}/>
          <footer><button className="unload" disabled={action.pending} onClick={()=>setEditor(undefined)}>Отмена</button><button disabled={!writable||editor.etag!==etag} onClick={()=>void submit()}>Сохранить</button></footer></>:
          <McpServerForm name={editor.name} server={JSON.parse(editor.text) as McpServer} disabled={!writable||editor.etag!==etag} review={!!editor.review} save={submit} cancel={()=>setEditor(undefined)}/>}
        {etag!==editor.etag&&<p className="settings-feedback" data-error="true">Конфигурация изменилась в другом окне.</p>}
        {(action.error||error)&&<p className="settings-feedback" data-error="true">{error||action.error}</p>}
      </Dialog>}
    </div></section>;
}
