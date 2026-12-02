export type Exposure = 'direct' | 'hidden';
export interface McpServer {
  type?: 'stdio' | 'http' | 'streamable-http'; command?: string; args?: string[]; cwd?: string;
  env?: Record<string,string>; url?: string; headers?: Record<string,string>;
  description?: string; timeout?: number; enabled?: boolean; exposure?: Exposure; toolExposure?: Record<string,Exposure>;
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
