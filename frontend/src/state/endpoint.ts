export const defaultPort=8789;
function ipv4Octets(value:string){
  const parts=value.split('.');
  if(parts.length!==4||parts.some(part=>!/^(0|[1-9]\d{0,2})$/.test(part)||Number(part)>255))return;
  return parts.map(Number);
}
export function privateIPv4(value:string){
  const octets=ipv4Octets(value);
  if(!octets)return false;
  const [a,b]=octets;
  return a===10||a===172&&b>=16&&b<=31||a===192&&b===168;
}
export function validHost(value:string){return value==='127.0.0.1'||privateIPv4(value);}
export function validPort(value:string|number){return /^\d+$/.test(String(value))&&Number(value)>=1&&Number(value)<=65535;}
export function endpoint(host:string,port:string|number){return validHost(host)&&validPort(port)?host+':'+Number(port):'';}
export function computeEndpoint(host:string,port:string|number){
  const octets=ipv4Octets(host);
  if(!octets||!validPort(port))return '';
  const [a,b]=octets;
  return a>=1&&a<=223&&(a!==169||b!==254)?host+':'+Number(port):'';
}
export function validVersion(value:string){return value==='latest'||value.length<=32&&/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(value);}
