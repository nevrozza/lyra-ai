// Minimal typed projections of the existing Rust API. Extend with each
// migrated feature; never invent an alternate server-side catalog.
export interface ExecutionNode {schedule?:{max_slots?:number;active_slots?:number;free_slots?:number;cooldown_seconds?:number;queued?:number;unresolved?:number;available_now?:boolean;active_assignments?:unknown[]};models?:string[];chat_models?:string[];runtime_ready?:boolean;chat_project_ids?:string[];chat_enabled?:boolean;project_ids?:string[];inference_model_labels?:Record<string,string>;id:string;kind:string;name:string;endpoint?:string;status?:string;slot?:number;execution_enabled?:boolean;inspection_available?:boolean;providers:string[];workspace_mode:string;parallel:{ollama_max_tasks:number;ollama_max_models:number;rustingstrata_max_tasks:number;requires_resource_admission:boolean;api_max_tasks?:number}}
export interface Catalog { projects: Project[]; execution_nodes?:ExecutionNode[] }
export interface Project {
  id: number;
  client_project_id?:string;
  name: string;
  folders: string[];
  node_duties?:Record<string,string>;
  archived?: boolean;
  sessions: Chat[];
}
export interface Chat {
  id: number;
  name: string;
  archived?: boolean;
  mode: 'chat' | 'work';
  folder?:string;
  group?: { id: number; name: string };
  job?: Job;
}
export interface Job {
  status: string; node_id?:string; model?: string; chat_session_id?: number; external?: boolean;
  model_reason?: string; after?: number[]; artifacts?: string[];
  dispatch?: {reason:string; context_tokens?:number|null; context_source?:string; context_reason?:string};
  diagnostics?: {stop_reason?:string; truncated?:boolean; work?:{confirmation?:string;confirmed_mutations?:number;context?:{last_input?:number;observed?:number;elapsed_ms?:number}}};
  result?: {text:string;stop_reason?:string;truncated:boolean};
}
export interface Message {
  role: string;
  text: string;
  timestamp?: number;
  model?: string;
  thinking?: string;
  request_id?: string;
  origin?: string;
  usage?: { input_tokens?: number; output_tokens?: number };
  tool?: ToolTrace;
}
export interface EditPreview {total:number;replacements:{before:string;after:string;truncated:boolean}[]}
export interface ToolWireStream {
  first_model_ms?:number|null;first_argument_ms:number;last_argument_ms:number;first_fragment_bytes:number;fragments:number;argument_bytes:number;
}
export interface ReadRequestTrace {
  id:string;phase:string;status:string;arguments?:string;result?:string;execution_ms?:number;
}
export interface TerminalPreview {
  id:number;approval_id?:string;archive_id?:string;archive_task?:string;archive_error?:string;timeout_secs?:number;started_at_ms?:number;network_access?:boolean;isolated_network?:boolean;internet?:boolean;lan?:string|null;publication_requested?:boolean;published_address?:string|null;command?:string;command_clipped?:boolean;status:string;exit_code?:number|null;error?:string|null;stopping?:boolean;
  stdout?:{bytes:number;truncated:boolean};stderr?:{bytes:number;truncated:boolean};stdout_tail?:string|null;stderr_tail?:string|null;stdout_clipped?:boolean;stderr_clipped?:boolean;
}
export interface WorkImageAsset {id:string;mime_type:string;byte_size:number}
export interface WorkImageScope {project_id:string;task_id:string}
export interface ChatImageScope {project_id:string;chat_id:string;request_id:string}
export interface OrchestratorImageScope {project_id:string;orchestrator_chat_id:string;request_id:string}
export type ImageScope=WorkImageScope|ChatImageScope|OrchestratorImageScope;
export interface GenerationImageScope {project_id:string;chat_id:string;job_id:string}
export interface ToolTrace {
  id:string;name:string;target?:string;status:string;arguments?:string;result?:string;finished_at?:number;generation_ms?:number;execution_ms?:number;wire_stream?:ToolWireStream;
  write_preview?:{text:string;truncated:boolean};edit_preview?:EditPreview;read_requests?:ReadRequestTrace[];terminal?:TerminalPreview;image_assets?:WorkImageAsset[];image_assets_omitted?:boolean;image_model_omitted?:number;image_scope?:WorkImageScope;
}
export interface Delegation {
  model: string;
  phase: string;
  phase_history?: { phase: string; elapsed_ms: number }[];
  context_selection?: { tokens: number; source: string; reason: string };
  project_session_id: number | null;
  history_revision: number;
  stopping?: boolean;
  thinking?: string;
  live_text?: string;
  context_notice?: string;
  live_tools?: { id: string; name: string; target: string; phase: string; preview?: string; preview_truncated?: boolean; argument_bytes: number; generation_ms?: number; execution_ms?: number; wire_stream?:ToolWireStream; read_requests?:ReadRequestTrace[] }[];
}
export interface Snapshot {
  closed: boolean;
  model?: string | null;
  chat_context?: Record<string, string>;
  chat_errors?: number[];
  chat_completed?: number[];
  task_save_errors?: Record<string, string>;
  ui_revision?: string;
  projects_revision: number;
  metrics_revision: number;
  benchmark_revision: number;
  sessions_revision: number;
  commands_revision: number;
  skills_revision: number;
  mcp_servers_revision: number;
  delegations: Record<string, Delegation>;
  model_action?: string | null;
  operation_model?: string | null;
  benchmark_running?: boolean;
  benchmark_profile_running?: boolean;
  benchmark_stop_requested?: boolean;
  benchmark_stage?: string;
  benchmark_trial?: [number, number, string];
  benchmark_batch?: { active: boolean; current: number; entries: { model: string; state: string; error?: string }[] };
  delegated_model?: string | null;
  pinned?: boolean;
  model_error?: string;
}
export interface PairedDevice {
  device_id: string;
  device_name?: string | null;
  dashboard_epoch?: string | null;
  client_ready: boolean;
  engine_control: boolean;
}
export interface PairStatus {
  devices?: PairedDevice[];
  capacity?: number;
  device_id?: string | null;
  device_name?: string | null;
  dashboard_epoch?: string | null;
  client_ready?: boolean;
  enabled?: boolean;
  endpoint?: string;
  paired?: boolean;
  blocked?: boolean;
  engine_control?: boolean;
  transport?: string;
  error?: string | null;
  has_pairing_code?: boolean;
}
export interface Memory { used: number; total: number }
export interface Metrics {
  cpu_percent: number | null;
  ram: Memory | null;
  gpus: { name: string; load: number | null; vram: Memory | null; temperature?: number | null }[];
  models: { name: string; context_length?: number; expires_at?: string; size?:number; size_vram?: number; context_profile?: boolean }[] | null;
  installed_models: string[] | null;
  inference_models: string[];
  cached_ollama_models?: string[] | null;
  cached_rustingstrata_models?: string[] | null;
  inference_model_labels?: Record<string, string>;
  model_aliases?: Record<string, string>;
  rustingstrata_catalog_online: boolean;
  rustingstrata_residency?: { model: string | null; loading: boolean; pinned: boolean; busy: number; supports_unload: boolean; context_tokens?: number; backend?: string | null; calibrated?: boolean | null; calibration_chunk?: number | null; calibration_mtp?: number | null } | null;
  ollama_managed?: boolean;
  ollama_confirmed_stopped?: boolean;
  rustingstrata_confirmed_stopped?: boolean;
}
