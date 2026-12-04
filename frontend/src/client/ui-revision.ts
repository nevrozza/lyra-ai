// The server and HTML both use a 16-character hexadecimal asset fingerprint.
// Missing/legacy metadata and dev placeholders are not update evidence.
export function uiRevisionChanged(loaded:unknown,server:unknown):boolean{
  const valid=(value:unknown):value is string=>typeof value==='string'&&/^[0-9a-f]{16}$/.test(value);
  return valid(loaded)&&valid(server)&&loaded!==server;
}
