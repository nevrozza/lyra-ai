import {useQuery} from '@tanstack/react-query';
import {readModel,canControlModels} from '../api/global';
import {useConnection} from '../state/connections';
import {useModelMutation} from '../state/model-data';
type Choice=boolean|string;
interface Settings {options:Choice[];think?:Choice|null;default?:Choice|null;off_uses_lowest:boolean;capability?:string}
function label(value:Choice){return typeof value==='boolean'?value?'On':'Off':value.charAt(0).toUpperCase()+value.slice(1);}
export function ThinkingControl({model,disabled}:{model:string;disabled:boolean}){
  const online=useConnection(state=>state.online);
  const action=useModelMutation('thinking');
  const query=useQuery({queryKey:['global','thinking',model],enabled:online&&!!model,queryFn:({signal})=>readModel<Settings>('/model/thinking?model='+encodeURIComponent(model),signal),gcTime:60000,retry:false});
  const settings=query.data;
  if(!settings?.options.length||query.isError)return null;
  const options=settings.options.some(value=>typeof value==='string')?settings.options.filter(value=>value!==true):settings.options;
  const current=[settings.think,settings.default].find((value):value is Choice=>value!=null&&options.includes(value));
  const help=settings.capability==='unknown'?'Поддержка Thinking не определена по метаданным модели.':settings.capability==='reasoning'?'Шаблон содержит размышления, но переключение не подтверждено.':settings.off_uses_lowest?'Off использует минимальный поддерживаемый уровень.':'';
  return <div title={help} className="react-thinking-control"><select aria-label="Thinking" value={current===undefined?'':JSON.stringify(current)} disabled={disabled||!canControlModels()||action.pending} onChange={async e=>{
    const value=options.find(option=>JSON.stringify(option)===e.target.value);
    if(value===undefined||value===current)return;
    if((await action.perform('/model/thinking',{think:value},model)).ok)await query.refetch();
  }}>
    {current===undefined&&<option value="">Thinking</option>}
    {options.map(value=><option key={JSON.stringify(value)} value={JSON.stringify(value)}>Thinking · {label(value)}</option>)}
  </select>{action.error&&<p role="alert" className="settings-feedback" data-error="true">{action.error}</p>}</div>;
}
