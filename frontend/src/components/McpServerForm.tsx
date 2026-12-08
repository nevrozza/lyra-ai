import {useState,useRef,type FormEvent} from 'react';
import {buildServer,readFields,type Exposure,type McpServer,type ServerFields} from '../state/mcp-config';
import {Switch} from './Switch';
type Row={id:number;key:string;value:string};
function Rows({label,rows,kind,disabled,change,add}:{label:string;rows:Row[];kind:'args'|'secret'|'tools';disabled:boolean;change(rows:Row[]):void;add():void}){
  return <section className="react-editor-body"><strong>{label}</strong>
    {rows.map((row,index)=><Field key={row.id} row={row} kind={kind} disabled={disabled}
      change={patch=>change(rows.map(item=>item.id===row.id?{...item,...patch}:item))}
      remove={()=>change(rows.filter(item=>item.id!==row.id))}
      up={kind==='args'&&index>0?()=>{const next=[...rows];[next[index-1],next[index]]=[next[index],next[index-1]];change(next);}:undefined}/>)}
    <button type="button" className="unload" disabled={disabled} onClick={add}>＋ Добавить</button>
  </section>;
}
function Field({row,kind,disabled,change,remove,up}:{row:Row;kind:'args'|'secret'|'tools';disabled:boolean;change(patch:Partial<Row>):void;remove():void;up?:()=>void}){
  const [visible,setVisible]=useState(false);
  return <div className="mcp-dynamic-row">
    <input type="text" aria-label={kind==='args'?'Аргумент':'Имя'} autoComplete="off" spellCheck={false} value={row.key} disabled={disabled} onChange={event=>change({key:event.target.value})}/>
    {kind==='secret'&&<><input type={visible?'text':'password'} aria-label="Значение" autoComplete="off" spellCheck={false} value={row.value} disabled={disabled} onChange={event=>change({value:event.target.value})}/><button type="button" className="unload" disabled={disabled} onClick={()=>setVisible(v=>!v)}>{visible?'Скрыть':'Показать'}</button></>}
    {kind==='tools'&&<select aria-label="Доступность инструмента" value={row.value} disabled={disabled} onChange={event=>change({value:event.target.value})}><option value="direct">Открыт</option><option value="hidden">Скрыт</option></select>}
    {up&&<button type="button" className="unload" aria-label="Переместить выше" disabled={disabled} onClick={up}>↑</button>}
    <button type="button" className="unload" aria-label="Удалить строку" disabled={disabled} onClick={remove}>×</button>
  </div>;
}
export function McpServerForm({server,name,disabled,save,cancel,review}:{server:McpServer;name:string;disabled:boolean;save(name:string,server:McpServer):Promise<void>;cancel():void;review:boolean}){
  const next=useRef(0);
  const rows=(entries:[string,string][])=>entries.map(([key,value])=>({id:++next.current,key,value}));
  const [fields,setFields]=useState(()=>readFields(server));
  const [serverName,setName]=useState(name);
  const [args,setArgs]=useState(()=>rows(fields.args.map(value=>[value,''])));
  const [env,setEnv]=useState(()=>rows(fields.env));
  const [headers,setHeaders]=useState(()=>rows(fields.headers));
  const [tools,setTools]=useState(()=>rows(fields.tools));
  const [error,setError]=useState('');
  const [saving,setSaving]=useState(false);
  const busy=disabled||saving;
  function patch<K extends keyof ServerFields>(key:K,value:ServerFields[K]){setFields(old=>({...old,[key]:value}));}
  function add(set:(updater:(rows:Row[])=>Row[])=>void,value=''){
    const id=++next.current;set(old=>[...old,{id,key:'',value}]);
  }
  async function submit(event:FormEvent){
    event.preventDefault();if(busy)return;setError('');
    try{
      const payload=buildServer({...fields,args:args.map(row=>row.key),env:env.map(row=>[row.key,row.value]),
        headers:headers.map(row=>[row.key,row.value]),tools:tools.map(row=>[row.key,row.value==='hidden'?'hidden':'direct'])});
      setSaving(true);await save(serverName.trim(),payload);
    }catch(error){setError(error instanceof Error?error.message:String(error));}finally{setSaving(false);}
  }
  return <form className="react-editor-body" onSubmit={event=>void submit(event)}>
    {review&&<p role="status">Проверь команду, аргументы, адрес и права доступа. Затем включи сервер и сохрани.</p>}
    <label>Имя<input type="text" value={serverName} disabled={busy} onChange={event=>setName(event.target.value)}/></label>
    <label>Описание<input type="text" value={fields.description} disabled={busy} onChange={event=>patch('description',event.target.value)}/></label>
    <label>Транспорт<select value={fields.transport} disabled={busy} onChange={event=>patch('transport',event.target.value as ServerFields['transport'])}>
      <option value="stdio">stdio · локальный</option><option value="streamable-http">Streamable HTTP</option><option value="http">HTTP</option></select></label>
    <Switch label="Включён" checked={fields.enabled} disabled={busy} onChange={value=>patch('enabled',value)}/>
    <label>Таймаут операции (сек., максимум 600)<input type="number" min={1} max={600} value={fields.timeout} disabled={busy} onChange={event=>patch('timeout',event.target.value)} placeholder="120 по умолчанию"/></label>
    {fields.transport==='stdio'?<>
      <label>Команда запуска<input type="text" value={fields.command} disabled={busy} onChange={event=>patch('command',event.target.value)} autoComplete="off"/></label>
      <label>Рабочая папка<input type="text" value={fields.cwd} disabled={busy} onChange={event=>patch('cwd',event.target.value)}/></label>
      <Rows label="Аргументы" kind="args" rows={args} disabled={busy} change={setArgs} add={()=>add(setArgs)}/>
      <Rows label="Переменные окружения" kind="secret" rows={env} disabled={busy} change={setEnv} add={()=>add(setEnv)}/>
    </>:<>
      <label>URL<input type="text" value={fields.url} disabled={busy} autoComplete="off" spellCheck={false} onChange={event=>patch('url',event.target.value)}/></label>
      <Rows label="HTTP-заголовки" kind="secret" rows={headers} disabled={busy} change={setHeaders} add={()=>add(setHeaders)}/>
    </>}
    <label>Политика MCP<select value={fields.access??'ask_user'} disabled={busy} onChange={event=>patch('access',event.target.value as ServerFields['access'])}><option value="disabled">Запрещено</option><option value="ask_user">Спрашивать пользователя</option><option value="ask_orchestrator">Спрашивать оркестратора</option><option value="allowed">Разрешено</option></select></label>
    <p className="secondary">MCP действует вне файловой песочницы проекта. Разрешай автоматические вызовы только доверенным серверам.</p>
    <label>Вызовов на Work<input type="number" min={1} max={512} value={fields.maxCalls??''} placeholder="64" disabled={busy} onChange={event=>patch('maxCalls',event.target.value)}/></label>
    <label>Аргументы (КиБ)<input type="number" min={1} max={16} value={fields.maxArgsKib??''} placeholder="8" disabled={busy} onChange={event=>patch('maxArgsKib',event.target.value)}/></label>
    <label>Результат (КиБ)<input type="number" min={1} max={49152} value={fields.maxResultKib??''} placeholder="8192" disabled={busy} onChange={event=>patch('maxResultKib',event.target.value)}/></label>
    <label>Доступность инструментов<select value={fields.exposure} disabled={busy} onChange={event=>patch('exposure',event.target.value as Exposure)}><option value="direct">Открыты</option><option value="hidden">Скрыты</option></select></label>
    <Rows label="Исключения для инструментов" kind="tools" rows={tools} disabled={busy} change={setTools} add={()=>add(setTools,'direct')}/>
    {error&&<p className="settings-feedback" role="alert" data-error="true">{error}</p>}
    <footer><button type="button" className="unload" disabled={saving} onClick={cancel}>Отмена</button><button type="submit" disabled={busy||!serverName.trim()}>Сохранить</button></footer>
  </form>;
}
