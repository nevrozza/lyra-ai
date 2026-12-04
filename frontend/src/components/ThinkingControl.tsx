import {CompactPopover} from './CompactPopover';
import {useQuery} from '@tanstack/react-query';
import {readModel,canControlModels} from '../api/global';
import {useConnection} from '../state/connections';
import {useModelMutation} from '../state/model-data';
type Choice=boolean|string;
interface Settings {options:Choice[];think?:Choice|null;default?:Choice|null;off_uses_lowest:boolean;capability?:string}
function label(value:Choice|null){return value===null?'Auto':typeof value==='boolean'?value?'On':'Off':value.charAt(0).toUpperCase()+value.slice(1);}
export function ThinkingControl({model,disabled}:{model:string;disabled:boolean}){
  const online=useConnection(state=>state.online);
  const action=useModelMutation('thinking');
  const query=useQuery({queryKey:['global','thinking',model],enabled:online&&!!model,queryFn:({signal})=>readModel<Settings>('/model/thinking?model='+encodeURIComponent(model),signal),gcTime:60000,retry:false});
  const settings=query.data;
  if(!settings||query.isError||(!settings.options.length&&settings.think==null))return null;
  const options:(Choice|null)[]=[null,...(settings.options.some(value=>typeof value==='string')?settings.options.filter(value=>value!==true):settings.options)];
  const current=settings.think??null;
  const stale=current!==null&&!options.includes(current);
  const help=settings.capability==='unknown'?'Поддержка Thinking не определена по метаданным модели.':settings.capability==='reasoning'?'Шаблон содержит размышления, но переключение не подтверждено.':settings.off_uses_lowest?'Off использует минимальный поддерживаемый уровень.':'';
  return <CompactPopover label="Thinking" title={'Thinking · '+label(current)} width={280} disabled={disabled||!canControlModels()||action.pending}
    button={<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M12 18V5a3 3 0 0 0-6-.5 4 4 0 0 0-2 6.5 4 4 0 0 0 1 7.5A4 4 0 0 0 12 18Zm0 0V5a3 3 0 0 1 6-.5 4 4 0 0 1 2 6.5 4 4 0 0 1-1 7.5A4 4 0 0 1 12 18ZM8 10c0 2 2 3 4 3m4-3c0 2-2 3-4 3M6 4.5 7 7m11-2.5L17 7M5 18.5l2-2.5m12 2.5L17 16"/></svg>}>
    {close=><><p className="secondary">Thinking</p><p className="secondary">{model.replace(/^rustingstrata::/,'')}</p><div className="terminal-options">
      {stale&&<p className="settings-feedback" data-error="true">Сохранённый режим недоступен. Выбери Auto или поддерживаемый уровень.</p>}
      {options.map(value=><button type="button" key={JSON.stringify(value)} aria-pressed={value===current} disabled={disabled||!canControlModels()||action.pending} onClick={async()=>{if(value===current){close();return;}if((await action.perform('/model/thinking',{think:value},model)).ok){await query.refetch();close();}}}><span>{label(value)}{value===null&&settings.default!=null?' · '+label(settings.default):''}</span><span className="terminal-check" aria-hidden="true">✓</span></button>)}
    </div>{help&&<p className="secondary">{help}</p>}{action.error&&<p role="alert" className="settings-feedback" data-error="true">{action.error}</p>}</>}
  </CompactPopover>;
}
