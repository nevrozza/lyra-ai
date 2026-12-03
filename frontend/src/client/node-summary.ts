import type {ComputeSlot,Status} from './types';
export const occupied=(slot:ComputeSlot)=>Boolean(slot.compute_endpoint||slot.credential_error||slot.failed_cleanup||slot.pairing_busy);
export function nodeSummary(status?:Status){
 const compute=(status?.compute_nodes??[]).filter(occupied);
 const api=status?.api_connections??[];
 const webui=status?.webui_session;
 const native=Boolean(webui?.signed_in||webui?.login_pending);
 return {compute,api,native,total:compute.length+api.length+Number(native),
  online:compute.filter(n=>n.online).length+api.filter(n=>n.models!==null).length+Number(!!webui?.signed_in&&webui.models!==null)};
}
