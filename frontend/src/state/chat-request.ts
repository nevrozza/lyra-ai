export interface ChatRequest {
  project_id: number;
  project_session_id: number;
  model: string;
  mode: 'chat' | 'work';
  prompt: string;
  request_id: string;
}
export function sameRequest(previous: ChatRequest, next: Omit<ChatRequest, 'request_id'>) {
  return previous.project_id === next.project_id &&
    previous.project_session_id === next.project_session_id &&
    previous.model === next.model && previous.mode === next.mode &&
    previous.prompt === next.prompt;
}
export function requestFor(previous: ChatRequest | undefined, next: Omit<ChatRequest, 'request_id'>, uuid: () => string): ChatRequest {
  return previous && sameRequest(previous, next) ? previous : { ...next, request_id: uuid() };
}
export function outcomeUnknown(status?: number) {
  return status == null || status >= 500 || status === 409;
}
