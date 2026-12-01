// Resource limits and runtime/quality evidence; independent of the model list.
import { duration, element, get, memoryAmount, oneDecimal, whole } from './ui.js';

export function createResourceSettings(session, displayedModel, onChanged) {
  const panel=get('resource-settings'), form=get('resource-settings-form'), feedback=get('resource-feedback');
  const vram=get('resource-vram'), ram=get('resource-ram'), hybrid=get('resource-hybrid');
  const collect=get('resource-collect'), apply=get('resource-apply'), fields=[vram,ram,hybrid,collect,apply];
  const save=get('resource-save'), reload=get('resource-reload'), exportAll=get('resource-export'), resetAll=get('resource-reset');
  const runtimeDialog=get('benchmark-details-dialog'), runtimeTab=document.querySelector('[data-benchmark-tab="runtime"]');
  const runtimeRefresh=get('runtime-refresh'), runtimeExport=get('runtime-export'), runtimeReset=get('runtime-reset');
  const runtimeStatus=get('runtime-status'), results=get('runtime-results'), summary=get('runtime-summary'), observations=get('runtime-observations');
  let saved, loading=false, saving=false, blocked=true, online=false, runtimeTicket=0;
  const draft=()=>({vram_percent:Number(vram.value),ram_percent:Number(ram.value),hybrid:hybrid.checked,
    collect_runtime:collect.checked,apply_runtime:apply.checked});
  const mem=value=>Number.isFinite(value)?memoryAmount(value):'—';
  const maximum=(values)=>values.filter(Number.isFinite).reduce((max,value)=>max==null?value:Math.max(max,value),null);
  function render() {
    const values=draft();
    get('resource-vram-value').textContent=values.vram_percent+'%';
    get('resource-ram-value').textContent=values.ram_percent+'%';
    const gpus=session.metrics?.gpus??[];
    get('resource-vram-capacity').textContent=gpus.filter(g=>g.vram?.total).map(g=>g.name+': '+mem(Math.floor(g.vram.total*values.vram_percent/100))+' из '+mem(g.vram.total)).join(' · ');
    const memory=session.metrics?.ram;
    get('resource-ram-capacity').textContent=memory?.total?'До '+mem(Math.floor(memory.total*values.ram_percent/100))+' из '+mem(memory.total)+' (до резерва ОС)':'';
    const disabled=!online||blocked||loading||saving||!saved;
    for(const field of fields)field.disabled=disabled;
    const dirty = Boolean(saved && JSON.stringify(values)!==JSON.stringify(saved));
    save.disabled=disabled||!dirty;
    get('resource-settings-summary').textContent = dirty ? 'Есть изменения' :
      saved ? 'VRAM '+saved.vram_percent+'% · RAM '+saved.ram_percent+'%' : '—';
    reload.disabled=!online||loading||saving;
    exportAll.disabled=!online;
    resetAll.disabled=!online||blocked||saving;
    runtimeRefresh.disabled=!online||!displayedModel();
    runtimeExport.disabled=!online||!displayedModel();
    runtimeReset.disabled=!online||blocked||!displayedModel();
  }
  function applySaved(data) {
    saved=data;
    vram.value=String(data.vram_percent);ram.value=String(data.ram_percent);
    hybrid.checked=data.hybrid;collect.checked=data.collect_runtime;apply.checked=data.apply_runtime;
  }
  async function load(preserveDraft = true) {
    if(loading||saving||!online)return;
    const previous = draft();
    const changes = preserveDraft && saved
      ? Object.fromEntries(Object.entries(previous).filter(([key, value]) => value !== saved[key]))
      : {};
    loading=true;render();
    try {
      const response=await fetch('/model/resources');
      if(!response.ok)throw Error('HTTP '+response.status);
      const data = await response.json();
      applySaved(data);
      const restored = { ...data, ...changes };
      vram.value=String(restored.vram_percent);ram.value=String(restored.ram_percent);
      hybrid.checked=restored.hybrid;collect.checked=restored.collect_runtime;apply.checked=restored.apply_runtime;
      feedback.textContent='';
    }catch(error){feedback.textContent='Не удалось загрузить настройки. '+error.message;panel.open=true;}
    finally{loading=false;render();}
  }
  for(const field of fields)field.addEventListener('input',render);
  panel.addEventListener('toggle',()=>{if(panel.open&&!saved)load();});
  reload.addEventListener('click', () => {
    const dirty = saved && Object.entries(draft()).some(([key, value]) => value !== saved[key]);
    if (!dirty || window.confirm('Сбросить несохранённые изменения и загрузить настройки?')) load(false);
  });
  form.addEventListener('submit',async event=>{
    event.preventDefault();if(save.disabled)return;
    saving=true;render();
    try{
      const response=await fetch('/model/resources',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(draft())});
      if(!response.ok)throw Error(await response.text()||'HTTP '+response.status);
      applySaved(await response.json());feedback.textContent='Настройки сохранены.';onChanged();
    }catch(error){feedback.textContent=error.message;}
    finally{saving=false;render();}
  });
  const qualityStatus=get('quality-status'),qualitySummary=get('quality-summary'),qualityCategories=get('quality-categories'),qualityRecent=get('quality-recent');
  const categoryLabels={mechanical:'Механические правки',implementation:'Реализация',bug_fix:'Исправление ошибок',refactor:'Рефакторинг',review:'Ревью',other:'Другое'};
  const complexityLabels={trivial:'Тривиальная',simple:'Простая',moderate:'Средняя',complex:'Сложная',unknown:'Не указана'};
  const verdictLabels={accepted:'Принято',needs_changes:'Нужны правки',rejected:'Отклонено',not_comparable:'Не оценивается'};
  const fraction=(n,d)=>d?whole.format(n??0)+' / '+whole.format(d)+' ('+oneDecimal.format(100*(n??0)/d)+'%)':'—';
  function renderQuality(data,model){
    qualitySummary.replaceChildren();qualityCategories.replaceChildren();qualityRecent.replaceChildren();
    const s=data.models?.[model];
    qualityStatus.textContent=s?'Наблюдения по сохранённому тегу модели; сложность задаётся при делегировании. Время — от начала задачи до принятия локальным ревью, включая ожидание и доработки.':'Пока нет записанных задач.';
    if(!s)return;
    for(const [title,value] of [
      ['Задач в выборке',s.tasks],
      ['Первое локальное ревью',fraction(s.first_review_accepted,s.reviewed)],
      ['Принято сразу, без перезапуска',fraction(s.accepted_without_root_retry,s.reviewed)],
      ['Принято после правок',s.accepted_after_changes],
      ['Остались замечания',s.review_changes_unresolved],
      ['Без валидного ревью',s.technical_or_unconfirmed],
      ['Несопоставимые задачи',s.excluded_from_review_quality],
      ['Доработки завершены',s.correction_completed+' / '+s.correction_steps],
      ['Смена исполнителя',s.changed_executor],
      ['Среднее до принятия',s.accepted_time_samples?duration(s.accepted_time_total_ms/s.accepted_time_samples):'—'],
      ['Оценка оркестратора',fraction(s.orchestrator_accepted,s.orchestrator_rated)],
      ['Оценка пользователя',fraction(s.user_accepted,s.user_rated)],
      ['Проверки оркестратора (отчёт)',s.orchestrator_checks_passed+' пройдено / '+s.orchestrator_checks_failed+' не пройдено'],
      ['Проверки пользователя (отчёт)',s.user_checks_passed+' пройдено / '+s.user_checks_failed+' не пройдено']
    ]){
      const node=element('div','');node.className='benchmark-overview-card';
      node.append(element('span',title),element('strong',String(value)));qualitySummary.append(node);
    }
    const statuses={completed:'Завершено',failed:'Ошибка',oom_reported:'OOM (по сообщению)',cancelled:'Отмена',interrupted:'Прервано',context_full:'Переполнение контекста',output_limit:'Лимит вывода',blocked:'Заблокировано',other:'Другое'};
    const counts=Object.entries(s.root_attempt_outcomes??s.root_outcomes??{}).map(([k,n])=>(statuses[k]??k)+': '+n);
    if(counts.length)qualityStatus.textContent+=' Попытки исполнителя: '+counts.join(' · ')+'.';
    if(s.review_runs_without_verdict)qualityStatus.textContent+=' Ревью без валидного вердикта: '+s.review_runs_without_verdict+'.';
    for(const row of data.by_category??[]){
      const p=row.summary,tr=element('tr','');
      tr.append(element('th',(categoryLabels[row.category]??row.category)+' / '+(complexityLabels[row.complexity]??row.complexity)),
        element('td',String(p.tasks)),element('td',fraction(p.first_review_accepted,p.reviewed)),
        element('td',String(p.accepted_after_changes)),element('td',String(p.review_changes_unresolved)),element('td',String(p.technical_or_unconfirmed)+(p.excluded_from_review_quality?' · исключено: '+p.excluded_from_review_quality:'')));
      qualityCategories.append(tr);
    }
    for(const row of data.recent??[]){
      const node=element('div','');node.className='runtime-observation';
      node.append(element('strong','Проект #'+row.project_id+' · задача #'+row.root_id+' · '+(categoryLabels[row.classification?.category]??'Другое')),
        element('small',(statuses[row.status]??row.status)+' · '+new Date(row.started_at_ms).toLocaleString('ru-RU')+' · попыток: '+row.root_attempts),
        element('small','Первое / последнее ревью: '+(verdictLabels[row.first_review]??'—')+' / '+(verdictLabels[row.latest_review]??'—')+' · фиксов: '+row.correction_steps),
        element('small','Ревьюеры: '+(row.reviewers?.join(', ')||'—')+' · исполнители правок: '+(row.fix_models?.join(', ')||'—')),
        element('small','Оркестратор: '+(verdictLabels[row.orchestrator?.verdict]??'—')+' · пользователь: '+(verdictLabels[row.user?.verdict]??'—')));
      for(const [name,feedback] of [['Оркестратор',row.orchestrator],['Пользователь',row.user]]){
        if(feedback?.checks)node.append(element('small',name+' · проверки: '+feedback.checks+(feedback.check_evidence?' · '+feedback.check_evidence:'')));
      }
      if(row.status==='completed'){
        const checkDetails=element('details','');
        const check=element('select','');check.setAttribute('aria-label','Результат фактических проверок');
        const checkLabels={'':'Не указывать',passed:'Пройдены',failed:'Не пройдены',not_run:'Не запускались'};
        for(const [value,label] of Object.entries(checkLabels)){const option=element('option',label);option.value=value;check.append(option);}
        check.value=row.user?.checks??'';
        const evidence=element('input','');evidence.type='text';evidence.maxLength=500;evidence.placeholder='Какая проверка и результат (без секретов)';
        evidence.value=row.user?.check_evidence??'';
        const toggleEvidence=()=>{evidence.hidden=!['passed','failed'].includes(check.value);};
        check.addEventListener('change',toggleEvidence);toggleEvidence();
        checkDetails.append(element('summary','Указать результаты проверок (необязательно)'),check,evidence);node.append(checkDetails);
        const actions=element('div','');actions.className='model-actions';
        for(const [verdict,label] of Object.entries(verdictLabels)){
          const button=element('button',label);button.type='button';button.className='unload';
          button.setAttribute('aria-pressed',String(row.user?.verdict===verdict));
          if(verdict==='not_comparable')button.title='Исключить из статистики качества, например при изменении требований или недостоверной оценке. История выполнения сохранится.';
          button.addEventListener('click',async()=>{
            const checks=check.value||null,check_evidence=evidence.hidden?null:evidence.value.trim();
            if(['passed','failed'].includes(checks)&&!check_evidence){qualityStatus.textContent='Укажите фактически выполненную проверку и результат.';evidence.focus();return;}
            if(!window.confirm('Записать вашу оценку результата задачи #'+row.root_id+': '+label+'?'))return;
            for(const b of actions.querySelectorAll('button'))b.disabled=true;
            try{
              const response=await fetch('/model/delegation-quality/feedback',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({project_id:row.project_id,root_id:row.root_id,verdict,checks,check_evidence})});
              if(!response.ok)throw Error(await response.text()||'HTTP '+response.status);
              if(model===displayedModel())readRuntime();
            }catch(error){qualityStatus.textContent=error.message;for(const b of actions.querySelectorAll('button'))b.disabled=false;}
          });
          actions.append(button);
        }
        node.append(actions);
      }
      qualityRecent.append(node);
    }
  }
  async function readQuality(model,ticket){
    qualityStatus.textContent='Загружаем оценки…';
    qualitySummary.replaceChildren();qualityCategories.replaceChildren();qualityRecent.replaceChildren();
    try{
      const response=await fetch('/model/delegation-quality?model='+encodeURIComponent(model));
      if(!response.ok)throw Error('HTTP '+response.status);
      const data=await response.json();
      if(ticket===runtimeTicket&&model===displayedModel())renderQuality(data,model);
    }catch(error){if(ticket===runtimeTicket)qualityStatus.textContent='Не удалось загрузить оценки: '+error.message;}
  }
  function renderRuntime(data) {
    results.replaceChildren();observations.replaceChildren();summary.replaceChildren();
    const runs=data.reduce((n,p)=>n+p.runs,0), success=data.reduce((n,p)=>n+p.successful,0), oom=data.reduce((n,p)=>n+p.oom,0);
    const attributable=data.reduce((n,p)=>n+p.observations.filter(o=>o.runner_gpu_bytes!=null&&o.observed_context_tokens===p.key.context_tokens&&!p.key.concurrent).length,0);
    for(const [title,value] of [['Задач',runs],['Завершено без ошибки',runs?(100*success/runs).toFixed(1)+'%':'—'],['OOM',oom],['Наблюдений раннера',attributable]]) {
      const node=element('div','');node.className='benchmark-overview-card';
      node.append(element('span',title),element('strong',String(value)));summary.append(node);
    }
    const sorted=[...data].sort((a,b)=>a.key.context_tokens-b.key.context_tokens||b.last_seen-a.last_seen);
    for(const p of sorted) {
      const k=p.key, recent=p.observations??[];
      const measured=recent.filter(o=>Number.isFinite(o.effective_output_tokens_per_second));
      const rate=measured.length?(measured.reduce((n,o)=>n+o.effective_output_tokens_per_second,0)/measured.length).toFixed(1):'—';
      const tr=element('tr','');
      const config=element('th',whole.format(k.context_tokens));config.scope='row';
      config.append(element('small',(k.concurrent?'Параллельно':'Одиночный')+' · '+(k.code_mode?'Code ON':'Code OFF')+' · thinking '+(k.thinking??'auto')+' · '+(k.identity?.slice(0,8)??'identity неизвестна')));
      tr.append(config,element('td',p.runs+' / '+p.successful),element('td',String(p.oom)),
        element('td',mem(maximum(recent.map(o=>o.runner_gpu_bytes)))+' / '+mem(maximum(recent.map(o=>o.runner_ram_bytes)))),
        element('td',mem(maximum(recent.map(o=>o.system_gpu_peak_bytes)))+' / '+mem(maximum(recent.map(o=>o.system_ram_peak_bytes)))),
        element('td',rate));
      results.append(tr);
    }
    const recent=data.flatMap(p=>(p.observations??[]).map(o=>({o,k:p.key}))).sort((a,b)=>b.o.at-a.o.at).slice(0,20);
    const statusLabels={completed:'Завершено',failed:'Ошибка',cancelled:'Остановлено',oom_reported:'Ошибка памяти (по ответу движка)'};
    for(const {o,k} of recent){
      const node=element('div','');node.className='runtime-observation';
      node.append(element('strong',statusLabels[o.status]??o.status),element('span',whole.format(k.context_tokens)+' · '+new Date(o.at*1000).toLocaleString('ru-RU')),
        element('small','Время: '+duration(o.elapsed_ms)+' · сэмплов: '+o.samples+' · вход пик: '+(o.peak_input_tokens??'—')+' · выход: '+(o.output_tokens??'—')),
        element('small','Бюджет на старте VRAM / RAM: '+mem(o.start_gpu_budget)+' / '+mem(o.start_ram_budget)));
      observations.append(node);
    }
    runtimeStatus.textContent=data.length?'Сохранено до 20 наблюдений на конфигурацию. Неизвестные значения не подменяются нулями.':'Пока нет завершённых задач для этой модели.';
  }
  function runtimeForecastMessage(message) {
    const row=element('tr',''), cell=element('td',message);
    cell.colSpan=3;row.append(cell);return row;
  }
  async function readRuntime() {
    const model=displayedModel(), ticket=++runtimeTicket;
    if(!model){renderRuntime([]);renderQuality({},model);return;}
    void readQuality(model,ticket);
    runtimeStatus.textContent='Загружаем статистику…';
    get('runtime-forecast').replaceChildren();
    try{
      const response=await fetch('/model/runtime-profiles?model='+encodeURIComponent(model));
      if(!response.ok)throw Error('HTTP '+response.status);
      const data=await response.json();
      if(ticket!==runtimeTicket||model!==displayedModel())return;
      renderRuntime(data);
      try {
        const response=await fetch('/model/context/estimate?model='+encodeURIComponent(model));
        if(!response.ok)throw Error('HTTP '+response.status);
        const estimate=await response.json();
        if(ticket!==runtimeTicket||model!==displayedModel())return;
        const forecast=get('runtime-forecast');
        forecast.replaceChildren();
        const candidates=Object.entries(estimate.memory_by_context??{}).filter(([,p])=>p.source==='measured');
        if (!candidates.length) {
          const message = estimate.auto_context_source === 'pinned'
            ? 'Auto использует закреплённый контекст: ' + whole.format(estimate.auto_context_tokens) + ' токенов. Прогноз новой загрузки недоступен.'
            : 'Нет доступного прогноза по совместимым измерениям.' + (estimate.auto_context_reason ? ' ' + estimate.auto_context_reason : '');
          forecast.append(runtimeForecastMessage(message));
        }
        for(const [tokens,p] of candidates.sort((a,b)=>Number(a[0])-Number(b[0]))) {
          const selected=Number(tokens)===estimate.auto_context_tokens;
          const decision=selected?'Выбран Auto':p.runtime_rejected?'Недавняя ошибка памяти':p.speed_approved===false?'Скорость не одобрена':
            p.vram_shortfall_bytes>0?'Не хватает VRAM':p.ram_shortfall_bytes>0?'Не хватает RAM':'Не выбран (контекст, лимиты или профиль)';
          const row=element('tr','');
          const label=element('td',decision+(p.runtime_adjusted?' · учтена статистика':''));
          row.append(element('th',whole.format(Number(tokens))),element('td',mem(p.total_bytes_excluding_unknown_kv)+' / '+mem(p.required_ram_bytes)),label);
          forecast.append(row);
        }
      } catch {
        if(ticket===runtimeTicket)get('runtime-forecast').replaceChildren(runtimeForecastMessage('Прогноз недоступен.'));
      }
    }catch(error){if(ticket===runtimeTicket){runtimeStatus.textContent='Не удалось загрузить статистику. '+error.message;}}
  }
  async function download(model) {
    try{
      const response=await fetch('/model/runtime-profiles'+(model?'?model='+encodeURIComponent(model):''));
      if(!response.ok)throw Error('HTTP '+response.status);
      const profiles=await response.json();
      const qualityResponse=await fetch('/model/delegation-quality'+(model?'?model='+encodeURIComponent(model):''));
      if(!qualityResponse.ok)throw Error('HTTP '+qualityResponse.status);
      const blob=new Blob([JSON.stringify({runtime_profiles:profiles,delegation_quality:await qualityResponse.json()},null,2)],{type:'application/json'});
      const url=URL.createObjectURL(blob), link=document.createElement('a');
      link.href=url;link.download=model?'lyra-runtime-model.json':'lyra-runtime-profiles.json';link.click();URL.revokeObjectURL(url);
    }catch(error){(model?runtimeStatus:feedback).textContent=error.message;}
  }
  async function reset(model) {
    if(!window.confirm(model?'Очистить статистику ресурсов и качества этой модели?':'Очистить всю накопленную статистику ресурсов и качества?'))return;
    try{
      const response=await fetch('/model/runtime-profiles/reset',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({model:model??null})});
      if(!response.ok)throw Error(await response.text()||'HTTP '+response.status);
      feedback.textContent='Статистика очищена.';onChanged();
      if(runtimeDialog.open)readRuntime();
    }catch(error){(model?runtimeStatus:feedback).textContent=error.message;}
  }
  exportAll.addEventListener('click',()=>download(null));
  resetAll.addEventListener('click',()=>reset(null));
  runtimeRefresh.addEventListener('click',readRuntime);
  runtimeExport.addEventListener('click',()=>download(displayedModel()));
  runtimeReset.addEventListener('click',()=>reset(displayedModel()));
  runtimeTab.addEventListener('click',readRuntime);
  get('benchmark-details-open').addEventListener('click',()=>{if(runtimeTab.getAttribute('aria-pressed')==='true')readRuntime();});
  return {
    update(isBlocked){
      blocked=isBlocked;
      const next=session.online&&!session.closed;
      if(next&&!online){online=next;load();}else online=next;
      render();
    },
    refreshVisible(changed){
      if(changed){runtimeTicket++;results.replaceChildren();summary.replaceChildren();observations.replaceChildren();get('runtime-forecast').replaceChildren();qualitySummary.replaceChildren();qualityCategories.replaceChildren();qualityRecent.replaceChildren();qualityStatus.textContent='';runtimeStatus.textContent='';}
      if(runtimeDialog.open&&runtimeTab.getAttribute('aria-pressed')==='true')readRuntime();
    },
  };
}
