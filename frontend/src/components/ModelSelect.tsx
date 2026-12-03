import { CompactPopover } from './CompactPopover';
export function ModelSelect({ models, labels, value, disabled, onChange, compact=false }: {
  models: string[]; labels?: Record<string, string>; value: string; disabled?: boolean; onChange(value: string): void; compact?:boolean;
}) {
  const sections = [
    { title: 'Ollama', names: models.filter(name => !name.startsWith('rustingstrata::')) },
    { title: 'RustingStrata', names: models.filter(name => name.startsWith('rustingstrata::')) },
  ];
  const nameFor=(name:string)=>labels&&Object.hasOwn(labels,name)?labels[name]:name.replace(/^rustingstrata::/,'');
  if(compact)return <CompactPopover label="Выбрать модель" width={360} className="compute-model-picker" disabled={disabled||!models.length}
    button={<span className="compute-model-picker-name">{value?nameFor(value)+(models.includes(value)?'':' · недоступна'):'Нет доступных моделей'}</span>}>
    {close=><><p className="secondary">Модель</p><div className="terminal-options">
      {sections.filter(section=>section.names.length).map(section=><div className="chat-model-section" key={section.title}><span className="chat-model-section-title">{section.title}</span>
        {section.names.map(name=><button type="button" key={name} title={nameFor(name)} aria-pressed={name===value} disabled={disabled} onClick={()=>{onChange(name);close();}}><span>{nameFor(name)}</span><span className="terminal-check" aria-hidden="true">✓</span></button>)}</div>)}
    </div></>}
  </CompactPopover>;
  return <select aria-label="Модель" value={value} disabled={disabled || !models.length} onChange={event => onChange(event.target.value)}>
    {!value && <option value="">Нет доступных моделей</option>}
    {value && !models.includes(value) && <option value={value}>{value} · недоступна</option>}
    {sections.filter(section => section.names.length).map(section => <optgroup key={section.title} label={section.title}>
      {section.names.map(name => <option key={name} value={name}>{nameFor(name)}</option>)}
    </optgroup>)}
  </select>;
}
