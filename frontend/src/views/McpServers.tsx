import { CollapsiblePanel } from '../components/PanelCollapse';
import { useEffect, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { toolRequest,toolWritable,useToolMutation,toolKey } from '../client/agent-tools';
import { ApiError } from '../api/read';
import { activatingServers,parseConfig,replaceServer,safeEndpoint,type McpConfig,type McpServer } from '../state/mcp-config';
import { QueryState } from '../components/QueryState';
import { Dialog } from '../components/Dialog';
import { Switch } from '../components/Switch';
import { McpServerForm } from '../components/McpServerForm';
import { AgentToolRequests } from '../components/AgentToolRequests';
const endpoint='/settings/mcp-servers';
type Editor={base:McpConfig;etag:string;text:string;name:string;oldName?:string;raw:boolean;review?:boolean};
type Probe={name:string;tools:{name:string;exposed:boolean}[];exposed:number;note:string;error?:string};
export function McpServers(){
  const online=toolWritable();
  // Config contains credentials. Do not retain it after leaving this panel.
  const query=useQuery({queryKey:toolKey('mcp'),enabled:online,gcTime:0,staleTime:Infinity,retry:false,
    queryFn:({signal})=>toolRequest<McpConfig>(endpoint,{signal})});
  const action=useToolMutation('mcp');
  const probe=useToolMutation('mcp-probe');
  const verification=useQuery({queryKey:toolKey('mcp-status'),enabled:online,gcTime:0,retry:false,refetchInterval:5000,
    queryFn:({signal})=>toolRequest<{revision:string;servers:Probe[]}>(endpoint+'/status',{signal})});
  const [editor,setEditor]=useState<Editor>();
  const [checkedName,setCheckedName]=useState<string>();
  const [error,setError]=useState('');
  const [filter,setFilter]=useState<'all'|'enabled'|'disabled'>('all');
  const config=query.data?.data,etag=query.data?.etag;
  const results:Record<string,Probe>=!verification.isError&&verification.data?.data.revision===etag?Object.fromEntries((verification.data?.data.servers??[]).map(server=>[server.name,server])):{};
  const denied=query.error instanceof ApiError&&[401,403].includes(query.error.status);
  useEffect(()=>{if(denied||!online)setEditor(undefined);},[denied,online]);
  const writable=toolWritable()&&!denied&&!query.isError&&!query.isFetching&&!query.isStale&&!action.pending&&!probe.pending&&!!config&&!!etag;
  async function test(name:string){
    if(!writable||!etag)return;
    if(!window.confirm('Проверить подключение «'+name+'» на Client? Локальный сервер будет запущен с правами Client; HTTP-сервер получит настроенные заголовки. Список открытых инструментов станет доступен Work.'))return;
    await probe.perform<Probe>(endpoint+'/probe',{name},etag);
    await verification.refetch();
  }
  function edit(name?:string,raw=false,review=false){
    if(!writable||!config||!etag)return;
    const server=name&&Object.hasOwn(config.mcpServers,name)?config.mcpServers[name]:{type:'stdio',command:'',enabled:false,exposure:'direct'};
    setError('');setEditor({base:config,etag,text:JSON.stringify(raw?config:server,null,2),name:name??'',oldName:name,raw,review});
  }
  async function persist(next:McpConfig,base:McpConfig,revision:string){
    if(!writable||revision!==etag){setError('Настройки изменились. Обнови список и открой редактор заново.');return false;}
    const activating=activatingServers(base,next);
    if(activating.length&&!window.confirm('Разрешить MCP-подключения (включённые серверы запускаются автоматически при старте Client): '+activating.join(', ')+'? Проверь команды, адреса и доступность инструментов.'))return false;
    const result=await action.perform<McpConfig>(endpoint,next,revision);
    await verification.refetch();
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
  const servers=Object.entries(config?.mcpServers??{});
  const filtered=servers.filter(([,server])=>filter==='all'||(server.enabled!==false)===(filter==='enabled'));
  return <CollapsiblePanel name="mcp-servers-title" title="Серверы MCP" className="tool-panel" bodyClass="mcp-servers-body" actions={<button className="unload settings-add" disabled={!writable} onClick={()=>edit()}>＋ Добавить</button>}>
      <AgentToolRequests kind="mcp"/>
      <QueryState data={config} pending={query.isPending} error={query.error}>
        {config&&!denied&&online&&<>
          <div className="settings-summary"><span>{servers.filter(([,s])=>s.enabled!==false).length} из {servers.length} включены</span><span className="settings-summary-dot" aria-hidden="true"/></div>
          {!!servers.length&&<div className="project-filters mcp-filter" role="group" aria-label="Фильтр MCP-серверов">{(['all','enabled','disabled'] as const).map(item=><button key={item} aria-pressed={filter===item} onClick={()=>setFilter(item)}>{item==='all'?'Все':item==='enabled'?'Включены':'Выключены'}</button>)}</div>}
          <ul className="settings-list">{filtered.map(([name,server])=>
            <li className="settings-row" data-enabled={server.enabled!==false} key={name}><div className="settings-info"><strong>{name}</strong><span className="secondary">{server.url?'HTTP':'stdio · локальный'} · {({'disabled':'Запрещено','ask_user':'Спрашивать пользователя','ask_orchestrator':'Спрашивать оркестратора','allowed':'Разрешено'} as const)[server.access??'ask_user']}</span><code>{safeEndpoint(server)}</code>{server.description&&<p>{server.description}</p>}{!probe.pending&&results[name]?.error&&<p className="settings-feedback" data-error="true">{results[name].error}</p>}</div>
              <div className="settings-actions"><Switch label={server.enabled===false?'Выключен':'Включён'} checked={server.enabled!==false} disabled={!writable} onChange={enabled=>{if(enabled)edit(name,false,true);else change(name,{...server,enabled:false});}}/>
                <button className="unload" disabled={!writable||server.enabled===false||server.access==='disabled'} onClick={()=>void test(name)}>{probe.pending?'Проверка…':'Проверить'}</button>{!probe.pending&&results[name]&&!results[name].error&&<button type="button" className="unload" title={results[name].exposed+' из '+results[name].tools.length+' инструментов доступны'} onClick={()=>setCheckedName(name)}>✓ Проверено</button>}<button className="unload" disabled={!writable} onClick={()=>edit(name)}>Настройки</button><button className="unload" disabled={!writable} onClick={()=>{if(window.confirm('Удалить MCP-сервер '+name+'?'))change(name);}}>Удалить</button></div></li>)}</ul>
          {!servers.length?<div className="empty-state mcp-empty"><span className="empty-state-icon"><svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M9 3v5m6-5v5M7 8h10v3a5 5 0 0 1-10 0zM12 16v5"/></svg></span><div className="empty-state-copy"><strong>Нет MCP-серверов</strong><p>Подключи локальный инструмент или удалённый сервер, чтобы агенты могли использовать его в Work.</p></div><button className="settings-primary" disabled={!writable} onClick={()=>edit()}>＋ Подключить сервер</button></div>:!filtered.length&&<p className="secondary">Нет серверов с таким статусом.</p>}
          <div className="mcp-servers-footer"><button className="terminal-mode settings-link" disabled={!writable} onClick={()=>edit(undefined,true)}>JSON-конфигурация</button><button className="terminal-mode settings-link" disabled={query.isFetching||action.pending} onClick={()=>void query.refetch()}>Обновить</button></div><p className="secondary mcp-servers-note">MCP запускается на Client. Включённые серверы проверяются автоматически при запуске. После изменения настроек проверь сервер снова. Work использует отдельную политику каждого сервера, независимую от файловых прав. Каждый Work сохраняет собственную сессию; несколько воркеров могут использовать MCP параллельно. Review и Chat не получают MCP. Таймаут и лимиты задаются в настройках сервера.</p>
        </>}
      </QueryState>
      {(action.error||probe.error||error)&&<p className="settings-feedback" data-error="true">{error||action.error||probe.error}</p>}
      {checkedName&&online&&!denied&&<Dialog title={'Инструменты · '+checkedName} busy={false} onClose={()=>setCheckedName(undefined)}>
        {results[checkedName]&&!results[checkedName].error?<><p className="secondary">Доступно {results[checkedName].exposed} из {results[checkedName].tools.length}</p><div className="react-editor-body">{results[checkedName].tools.map(tool=><div key={tool.name} className="client-item-title"><code style={{overflowWrap:'anywhere'}}>{tool.name}</code><span className="secondary">{tool.exposed?'Доступен':'Скрыт'}</span></div>)}</div></>:<p className="secondary">Актуальная проверка недоступна. Проверь сервер снова.</p>}
        <footer><button type="button" className="unload" onClick={()=>setCheckedName(undefined)}>Закрыть</button></footer>
      </Dialog>}
      {editor&&online&&!denied&&<Dialog title={editor.raw?'Конфигурация MCP (JSON)':'Настройки MCP-сервера'} busy={action.pending} onClose={()=>{if(window.confirm('Закрыть редактор без сохранения?'))setEditor(undefined);}}>
        <p className="secondary">Локальные MCP-серверы запускают процессы с правами Lyra Client, вне файловой песочницы проекта. HTTP-серверы могут получать данные и заголовки авторизации. Не публикуй конфигурацию.</p>
        {editor.raw?<><textarea rows={14} spellCheck={false} autoComplete="off" value={editor.text} readOnly={action.pending} onChange={e=>setEditor({...editor,text:e.target.value})}/>
          <footer><button className="unload" disabled={action.pending} onClick={()=>setEditor(undefined)}>Отмена</button><button disabled={!writable||editor.etag!==etag} onClick={()=>void submit()}>Сохранить</button></footer></>:
          <McpServerForm name={editor.name} server={JSON.parse(editor.text) as McpServer} disabled={!writable||editor.etag!==etag} review={!!editor.review} save={submit} cancel={()=>setEditor(undefined)}/>}
        {etag!==editor.etag&&<p className="settings-feedback" data-error="true">Конфигурация изменилась в другом окне.</p>}
        {(action.error||error)&&<p className="settings-feedback" data-error="true">{error||action.error}</p>}
      </Dialog>}
  </CollapsiblePanel>;
}
