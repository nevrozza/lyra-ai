import type { Memory } from '../api/types';
export interface Project {id:string;name:string;root:string;enabled:boolean;native_checks:boolean;issue?:string}
export interface ProjectApproval {id:string;root:string;name?:string}
export interface CommandApproval {id:string;workspace:string;command:string;backend?:string;review?:boolean;running:boolean;stopping:boolean}
export interface Provider {catalog?:{names:string[];total:number}|null;managed?:boolean|null;loaded?:{name:string;size_vram?:number;context_length?:number}[]|null;residency?:{model:string|null;loading:boolean;context_tokens?:number}|null}
export interface Compute {client_chats?:boolean;project_node_duties?:boolean;hardware?:{cpu_percent?:number|null;ram?:Memory|null;gpus?:{name:string;load?:number|null;temperature?:number|null;vram?:Memory|null}[]};active_tasks:number;busy:boolean;engine_control:boolean;viewer_enabled:boolean;ollama?:Provider;rustingstrata?:Provider}
export interface Status {transport:string;chat_epoch?:string|null;compute_status?:Compute|null;endpoint:string;compute_endpoint?:string|null;probed_endpoint?:string|null;pairing_busy:boolean;failed_cleanup:boolean;credential_error:boolean;access_error?:string|null;access:boolean;projects:Project[];project_approvals:ProjectApproval[];synced:Record<string,number>;approvals:CommandApproval[];approval_error?:string|null;error?:string|null}
