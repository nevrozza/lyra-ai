import { useState } from 'react';
import { actionRequest, isRs, modelPrefix, sameModel } from '../api/model-paths';
import { canControlModels } from '../api/global';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { useEstimate, useModelMutation, useModelRecord } from '../state/model-data';
import { QueryState } from '../components/QueryState';
import { BenchmarkResults } from './BenchmarkResults';
import { RuntimeEvidence } from './RuntimeEvidence';

const presets = [2048, 4096, 8192, 16384, 32768, 65536, 131072];
const mem = (n?: number) => n == null ? '—' : (n / 2 ** 30).toFixed(2) + ' GiB';
export function modelBusy(run?: ModelActivity) {
  return !run || run.closed || Boolean(run.model_action || run.benchmark_running || run.delegated_model || Object.keys(run.delegations).length);
}
export function loadedModel(name: string, data: Metrics) {
  if (isRs(name)) {
    const rs = data.rustingstrata_residency;
    return rs?.model === name ? { context_length: rs.context_tokens, pinned: rs.pinned, size_vram: undefined } : undefined;
  }
  const model = data.models?.find(item => sameModel(name, item.name));
  return model ? { ...model, pinned: Date.parse(model.expires_at ?? '') - Date.now() > 100 * 365 * 86400_000 } : undefined;
}
export function modelLive(name: string, data: Metrics) {
  return isRs(name) ? data.rustingstrata_catalog_online && data.inference_models.includes(name) : Boolean(data.installed_models?.includes(name));
}
export function ModelDetails({ name, data, run }: { name: string; data: Metrics; run?: ModelActivity }) {
  const record = useModelRecord(name);
  const action = useModelMutation();
  const [context, setContext] = useState<number | null | undefined>();
  const [contextOpen, setContextOpen] = useState(false);
  const [description, setDescription] = useState<string>();
  const [alias, setAlias] = useState<string>();
  const estimate = useEstimate(name, contextOpen);
  const rs = isRs(name), residency = data.rustingstrata_residency;
  const loaded = loadedModel(name, data);
  const busy = modelBusy(run) || action.pending;
  const installed = modelLive(name, data);
  const blocked = !canControlModels() || busy || !installed;
  const engineBlocked = rs ? !residency || residency.loading || residency.busy > 0 : data.models == null;
  const otherPinned = rs && residency?.pinned && residency.model !== name;
  const saved = record.data;
  const tokens = context === undefined ? saved?.context_tokens ?? null : context;
  const values = [...new Set([...presets, ...(tokens ? [tokens] : [])])].sort((a,b) => a-b);
  const memory = tokens == null ? estimate.data?.auto_memory : estimate.data?.memory_by_context?.[tokens];
  const aliasValue = Object.hasOwn(data.model_aliases ?? {}, name) ? data.model_aliases![name] : '';
  async function control(kind: 'load' | 'unload' | 'pin' | 'unpin') {
    if (kind === 'unload' && rs && !window.confirm('Выгрузка перезапустит RustingStrata и освободит все его модели. Продолжить?')) return;
    const request = actionRequest(name, kind);
    await action.perform(request.path, request.body, name);
  }
  async function saveContext() {
    const body = { context_tokens: tokens, ...(rs ? { model: name } : {}) };
    if ((await action.perform(modelPrefix(name) + '/context', body, name)).ok) setContext(undefined);
  }
  return <section className="panel react-model-detail">
    <header className="panel-header"><h2>{data.inference_model_labels?.[name] || name.replace(/^rustingstrata::/, '')}</h2><span className="secondary">{rs ? 'RS' : 'Ollama'}</span></header>
    <div className="panel-body react-editor-body">
      <div className="react-composer-actions">
        <button type="button" disabled={blocked || engineBlocked || Boolean(otherPinned) || Boolean(loaded)} onClick={() => void control('load')}>Загрузить</button>
        <button type="button" className="unload" disabled={blocked || engineBlocked || !loaded || (rs && !residency?.supports_unload)} onClick={() => void control('unload')}>Выгрузить</button>
        <label><input type="checkbox" checked={Boolean(loaded?.pinned)} disabled={blocked || engineBlocked || Boolean(otherPinned)} onChange={event => void control(event.target.checked ? 'pin' : 'unpin')}/> Закрепить</label>
      </div>
      {loaded && <p className="secondary">Контекст: {loaded.context_length ?? '—'} · VRAM: {mem(loaded.size_vram)}</p>}
      {run?.operation_model === name && run.model_error && <p className="settings-feedback" data-error="true">{run.model_error}</p>}
      {action.error && <p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
      <details><summary>Название модели</summary>
        <div className="react-composer-actions"><input type="text" value={alias ?? aliasValue} onChange={event => setAlias(event.target.value)} />
          <button type="button" disabled={!canControlModels() || action.pending || alias == null || alias === aliasValue} onClick={async () => {
            if ((await action.perform('/model/display-name', { model: name, display_name: (alias ?? '').trim() }, name)).ok) setAlias(undefined);
          }}>Сохранить</button></div>
      </details>
      <QueryState data={saved} pending={record.isPending} error={record.error}>
        {saved && <>
          <details onToggle={event => setContextOpen(event.currentTarget.open)}>
            <summary>Контекст · {saved.context_tokens ?? 'Auto'}</summary>
            <div className="react-editor-body">
              <select aria-label="Контекст" value={tokens ?? 'auto'} disabled={blocked} onChange={event => setContext(event.target.value === 'auto' ? null : Number(event.target.value))}>
                <option value="auto">Auto</option>{values.map(value => <option key={value} value={value}>{value} токенов</option>)}
              </select>
              {tokens == null && estimate.data && <p className="secondary">Auto: {estimate.data.auto_context_tokens ?? 'недоступен'} · {estimate.data.auto_context_reason}</p>}
              {memory && <p className="secondary">VRAM: {mem(memory.total_bytes_excluding_unknown_kv)} / {mem(memory.best_gpu_vram_available_bytes)} · RAM: {mem(memory.required_ram_bytes)} / {mem(memory.ram_available_bytes)}{!memory.kv_included && ' · без KV-кэша'}</p>}
              {memory && (memory.runtime_rejected || (memory.vram_shortfall_bytes ?? 0) > 0 || (memory.ram_shortfall_bytes ?? 0) > 0) && <p className="settings-feedback" data-error="true">Выбранное окно может не поместиться в доступную память.</p>}
              <button type="button" disabled={blocked || tokens === (saved.context_tokens ?? null)} onClick={() => void saveContext()}>Сохранить контекст</button>
            </div>
          </details>
          <label><input type="checkbox" checked={Boolean(saved.code_mode)} disabled={blocked} onChange={event => void action.perform(rs ? modelPrefix(name) + '/preferences' : '/model/code-mode', rs ? { model: name, code_mode: event.target.checked } : { enabled: event.target.checked }, name)}/> Code Mode</label>
          <details><summary>Описание</summary><textarea value={description ?? saved.description ?? ''} maxLength={2000} onChange={event => setDescription(event.target.value)}/>
            <button type="button" disabled={!canControlModels() || !installed || action.pending || description == null || description === (saved.description ?? '')} onClick={async () => {
              if ((await action.perform(rs ? modelPrefix(name) + '/preferences' : '/model/description', rs ? { model: name, description } : { description }, name)).ok) setDescription(undefined);
            }}>Сохранить описание</button></details>
          <BenchmarkResults record={saved} estimate={estimate.data} name={name} blocked={blocked||engineBlocked}/>
          <RuntimeEvidence name={name} blocked={busy||!canControlModels()}/>
        </>}
      </QueryState>
    </div>
  </section>;
}
