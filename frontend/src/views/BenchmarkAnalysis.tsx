import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { analysisPath, type RoutingMode } from '../api/model-paths';
import { canControlModels, readModel } from '../api/global';
import { useModelMutation } from '../state/model-data';
import { useConnection } from '../state/connections';
import { Dialog } from '../components/Dialog';
import { Markdown } from '../components/Markdown';
import { QueryState } from '../components/QueryState';

function Export({ provider }: { provider: 'ollama' | 'rustingstrata' }) {
  const [error,setError] = useState('');
  const [pending,setPending] = useState(false);
  const online = useConnection(state => state.online);
  async function download() {
    setPending(true); setError('');
    try {
      const data = await readModel<unknown>((provider === 'ollama' ? '/model/benchmark' : '/model/rustingstrata/benchmark') + '/export');
      const url = URL.createObjectURL(new Blob([JSON.stringify(data,null,2)], { type:'application/json' }));
      const anchor = document.createElement('a'); anchor.href=url; anchor.download=provider==='ollama'?'lyra-benchmarks.json':'lyra-benchmarks-rustingstrata.json'; anchor.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setPending(false); }
  }
  return <><button type="button" className="unload" disabled={!online || pending} onClick={() => void download()}>Экспорт {provider === 'ollama' ? 'Ollama' : 'RS'}</button>{error && <span className="secondary">{error}</span>}</>;
}
interface AnalysisRecord { markdown?: string; revision?: string; current_revision: string }
export function BenchmarkAnalysis({ mode }: { mode: RoutingMode }) {
  const [open,setOpen] = useState(false);
  const [draft,setDraft] = useState<{ text: string; revision: string }>();
  const [preview,setPreview] = useState(false);
  const online = useConnection(state => state.online);
  const action = useModelMutation('analysis');
  const query = useQuery({ queryKey:['global','benchmark-analysis',mode], enabled:open && online,
    queryFn:({signal})=>readModel<AnalysisRecord>(analysisPath(mode),signal) });
  const text = draft?.text ?? query.data?.markdown ?? '';
  const revision = draft?.revision ?? query.data?.revision ?? query.data?.current_revision;
  const stale = Boolean(query.data && revision !== query.data.current_revision);
  function dismiss(){if(!draft||window.confirm('Закрыть редактор? Несохранённые изменения будут потеряны.')){setOpen(false);setDraft(undefined);}}
  return <><div className="agents-card settings-row benchmark-analysis-card"><div className="agents-card-identity"><span className="empty-state-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M8 13h8m-8 4h8"/></svg></span><div className="settings-info"><strong>Общий анализ моделей</strong><p>Сводка результатов бенчмарков</p></div></div><button className="unload" type="button" disabled={!online} onClick={()=>setOpen(true)}>Открыть</button></div>
    {open&&<Dialog title="Общий анализ моделей" className="agents-dialog" busy={action.pending} onClose={dismiss}>
    <QueryState data={query.data} pending={query.isPending} error={query.error}>
      {query.data && <div className="react-editor-body">
        <div className="agents-tabs"><button type="button" className="unload" aria-pressed={!preview} onClick={()=>setPreview(false)}>Редактор</button><button type="button" className="unload" aria-pressed={preview} onClick={()=>setPreview(true)}>Предпросмотр</button></div>
        {preview ? <Markdown source={text}/> : <textarea rows={18} maxLength={65536} aria-label="Общий анализ моделей" spellCheck={false} value={text} onChange={event=>setDraft({text:event.target.value,revision:revision!})}/>}
        {stale && <p className="secondary">Результаты изменились. Проверь анализ перед сохранением.</p>}
        <div className="benchmark-analysis-dialog-actions">
          <button type="button" className="unload" disabled={!online || action.pending} onClick={async()=>{const result=await query.refetch(); if(result.data) setDraft({text,revision:result.data.current_revision});}}>Актуализировать версию</button>
          {mode!=='rustingstrata'&&<Export provider="ollama"/>}{mode!=='ollama'&&<Export provider="rustingstrata"/>}<span className="analysis-actions-spacer"/>
          <button type="button" className="unload" disabled={action.pending} onClick={dismiss}>Закрыть</button>
          <button type="button" disabled={!canControlModels() || !draft || stale || action.pending} onClick={async()=>{if((await action.perform(analysisPath(mode),{markdown:text,revision})).ok) {await query.refetch();setDraft(undefined);}}}>Сохранить</button>
        </div>
        {action.error && <p className="settings-feedback" data-error="true">{action.error}</p>}
      </div>}
    </QueryState></Dialog>}
  </>;
}
