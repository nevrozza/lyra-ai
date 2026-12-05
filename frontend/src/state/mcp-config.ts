export type Exposure = 'direct' | 'hidden';
export type McpAccess = 'disabled' | 'ask_user' | 'ask_orchestrator' | 'allowed';
export interface McpServer {
  type?: 'stdio' | 'http' | 'streamable-http'; command?: string; args?: string[]; cwd?: string;
  env?: Record<string,string>; url?: string; headers?: Record<string,string>;
  description?: string; timeout?: number; access?: McpAccess; maxCalls?: number; maxArgsKib?: number; maxResultKib?: number; enabled?: boolean; exposure?: Exposure; toolExposure?: Record<string,Exposure>;
}
export interface McpConfig {mcpServers:Record<string,McpServer>}
const normalized = (name:string)=>name.replace(/-/g,'_').toLowerCase();
export function replaceServer(config:McpConfig, oldName:string|undefined, name:string, server:McpServer):McpConfig {
  if(!/^[A-Za-z0-9_-]+$/.test(name))throw new Error('Имя: латинские буквы, цифры, _ и -.');
  const entries=Object.entries(config.mcpServers).filter(([key])=>key!==oldName);
  if(entries.some(([key])=>normalized(key)===normalized(name)))throw new Error('Сервер с таким именем уже существует.');
  return {mcpServers:Object.fromEntries([...entries,[name,server]])};
}
export function parseConfig(text:string):McpConfig {
  const value=JSON.parse(text);
  if(!value||typeof value!=='object'||Array.isArray(value)||Object.keys(value).length!==1||
    !value.mcpServers||typeof value.mcpServers!=='object'||Array.isArray(value.mcpServers))throw new Error('Ожидается объект mcpServers.');
  let config:McpConfig={mcpServers:{}};
  for(const [name,server] of Object.entries(value.mcpServers)){
    if(!server||typeof server!=='object'||Array.isArray(server))throw new Error('Некорректный сервер: '+name);
    config=replaceServer(config,undefined,name,server as McpServer);
  }
  return config;
}
export function activatingServers(before:McpConfig,after:McpConfig){
  return Object.entries(after.mcpServers).filter(([name,server])=>{
    if(server.enabled===false)return false;
    const previous=Object.hasOwn(before.mcpServers,name)?before.mcpServers[name]:undefined;
    return !previous||previous.enabled===false||JSON.stringify(previous)!==JSON.stringify(server);
  }).map(([name])=>name);
}
export function safeEndpoint(server:McpServer){
  if(server.url){try{const url=new URL(server.url);return url.origin+url.pathname;}catch{return 'HTTP';}}
  return server.command??'';
}

export interface ServerFields {
  transport:'stdio'|'http'|'streamable-http'; enabled:boolean; exposure:Exposure;
  description:string; timeout:string; access?:McpAccess; maxCalls?:string; maxArgsKib?:string; maxResultKib?:string; command:string; cwd:string; url:string;
  args:string[]; env:[string,string][]; headers:[string,string][]; tools:[string,Exposure][];
}
export function readFields(server:McpServer):ServerFields{
  return {transport:server.url!=null?(server.type==='http'?'http':'streamable-http'):'stdio',
    enabled:server.enabled!==false,exposure:server.exposure??'direct',
    description:server.description??'',timeout:server.timeout==null?'':String(server.timeout),access:server.access,maxCalls:server.maxCalls==null?'':String(server.maxCalls),maxArgsKib:server.maxArgsKib==null?'':String(server.maxArgsKib),maxResultKib:server.maxResultKib==null?'':String(server.maxResultKib),
    command:server.command??'',cwd:server.cwd??'',url:server.url??'',
    args:server.args??[],env:Object.entries(server.env??{}),headers:Object.entries(server.headers??{}),tools:Object.entries(server.toolExposure??{})};
}
function pairMap<T extends string>(rows:[string,T][],foldCase=false):Record<string,T>{
  const seen=new Set<string>();
  for(const [key] of rows){
    if(!key.trim())throw new Error('Заполни имя или удали пустую строку.');
    const unique=foldCase?key.toLowerCase():key;
    if(seen.has(unique))throw new Error('Повторяющееся имя: '+key);
    seen.add(unique);
  }
  return Object.fromEntries(rows);
}
export function buildServer(fields:ServerFields):McpServer{
  const server:McpServer={type:fields.transport,enabled:fields.enabled,exposure:fields.exposure};
  if(fields.description)server.description=fields.description;
  if(fields.access)server.access=fields.access;
  for(const [key,max] of [['maxCalls',512],['maxArgsKib',16],['maxResultKib',49152]] as const){
    const raw=fields[key];if(!raw)continue;
    const value=Number(raw);if(!/^\d+$/.test(raw)||!Number.isInteger(value)||value<1||value>max)throw new Error(`Лимит ${key}: от 1 до ${max}.`);
    server[key]=value;
  }
  if(fields.timeout){
    const value=Number(fields.timeout);
    if(!/^\d+$/.test(fields.timeout)||!Number.isInteger(value)||value<1||value>4294967295)throw new Error('Таймаут должен быть положительным целым числом.');
    server.timeout=value;
  }
  if(fields.tools.length)server.toolExposure=pairMap(fields.tools);
  if(fields.transport==='stdio'){
    if(!fields.command.trim())throw new Error('Укажи команду запуска.');
    server.command=fields.command;
    if(fields.args.length)server.args=fields.args;
    if(fields.cwd)server.cwd=fields.cwd;
    if(fields.env.length)server.env=pairMap(fields.env);
  }else{
    let url:URL;
    try{url=new URL(fields.url);}catch{throw new Error('Укажи HTTP(S) URL.');}
    if(!['http:','https:'].includes(url.protocol)||url.username||url.password||fields.url.includes('#'))throw new Error('Укажи HTTP(S) URL без логина, пароля и фрагмента.');
    server.url=fields.url;
    if(fields.headers.length)server.headers=pairMap(fields.headers,true);
  }
  return server;
}
