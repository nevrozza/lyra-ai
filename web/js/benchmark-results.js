import { markBenchmarkSelection } from './context-settings.js';
import { element, get, memoryAmount, oneDecimal, whole } from './ui.js';

const elapsed = (ms) => ms == null ? '—' : ms < 1000 ? `${oneDecimal.format(ms)} мс` : `${oneDecimal.format(ms / 1000)} с`;
const rate = (tokens) => tokens == null ? '—' : oneDecimal.format(tokens);
const mem = (bytes) => bytes == null ? '—' : memoryAmount(bytes);
const coldDelta = (point) => point.cold_isolated && point.gpu_memory?.length ? point.gpu_memory.reduce((sum, gpu) => sum + Math.max(0, gpu.sampled_peak_bytes - gpu.baseline_bytes), 0) : null;
const ramDelta = (point) => point.cold_isolated && point.system_ram?.samples > 0 ? Math.max(0, point.system_ram.sampled_peak_bytes - point.system_ram.baseline_bytes) : null;
export const benchmarkStages = {
  preparing: 'Подготовка',
  checking_pi: 'Проверка Pi',
  code_mode_off: 'Code Mode: OFF',
  code_mode_on: 'Code Mode: ON',
  long_context: 'Длинный контекст',
  loading_and_prefill: 'Загрузка и промпт',
  prefill: 'Обработка промпта',
  generating: 'Генерация',
  measuring_memory: 'Замер памяти',
  saving: 'Сохранение',
};

export function renderBenchmark(record, message, provider = 'Ollama') {
  renderBenchmarkOverview(record);
  const strata = provider === 'RustingStrata';
  if (strata) {
    renderProviderBenchmark(record, message, provider);
    renderFixedComparison(record);
    return;
  }
  get('benchmark-launch-label').textContent = 'Нативное время загрузки · старый формат';
  get('benchmark-vram-heading').textContent = 'VRAM / RAM';
  get('benchmark-vram-heading').title = 'Подтверждённая VRAM для Auto';
  get('benchmark-launch-heading').title = 'Время холодной загрузки модели';
  const profile = record?.memory_profile;
  const points = profile?.points ?? [];
  const summary = get('benchmark-summary');
  summary.textContent = message ?? '';
  summary.hidden = !summary.textContent;
  get('benchmark-results').hidden = !profile;
  get('benchmark-launch-time').textContent = elapsed(record?.average_launch?.mean_ms);
  get('benchmark-count').textContent = `Всего замеров: ${whole.format(points.length)}`;
  get('benchmark-profile').hidden = !profile;
  get('benchmark-profile-note').textContent = points.some(point => point.profile_fill) ?
    'Галочка — только скорость. RAM и VRAM проверяются отдельно при заполнении не менее 95% окна. Нативное время загрузки не сравнивается между движками.' :
    'Старый профиль Auto: память измерялась на коротком запросе. Повтори бенчмарк V5.';
  get('benchmark-profile-diagnostics').hidden = !profile?.stopped_reason;
  get('benchmark-profile-reason').textContent = profile?.stopped_reason ?? '';
  get('benchmark-profile-results').replaceChildren(...points.map(point => {
    const row = document.createElement('tr');
    const verified = point.cold_isolated && !point.was_loaded && point.measured_context_tokens === point.context_tokens && point.generated_tokens >= 64 && Number.isFinite(point.generated_tokens_per_second) && point.generated_tokens_per_second > 0;
    const slowdown = point.generation_slowdown_percent;
    if (verified && slowdown == null) row.dataset.verifiedContext = String(point.context_tokens);
    const title = element('th', point.context_tokens == null ? 'Авто' : whole.format(point.context_tokens));
    title.scope = 'row';
    if (point.measured_context_tokens !== point.context_tokens) {
      title.append(element('small', point.measured_context_tokens == null ? 'Факт неизвестен' :
        `Факт: ${whole.format(point.measured_context_tokens)}`));
    }
    const memory = element('td', mem(point.profile_gpu_bytes));
    memory.append(element('small', 'RAM: '+mem(point.profile_ram_bytes)));
    const speed = element('td', '');
    const input = element('div', `↑ ${rate(point.prompt_tokens_per_second)}`);
    input.title = 'Ввод: обработка промпта, ток/с (без кэшированных токенов)';
    const output = element('div', `↓ ${rate(point.generated_tokens_per_second)}`);
    output.title = 'Вывод: генерация ответа, ток/с';
    speed.append(input, output);
    const launch = element('td', point.was_loaded ? 'Прогрета' : elapsed(point.load_ms));
    const status = element('td', '');
    const failure = slowdown != null ? `Скорость генерации снизилась на ${slowdown}%.` :
        !verified ? 'Недостаточно данных о скорости.' : null;
    const marker = element('span', failure ? '✕' : '✓');
    const reason = failure ?? 'Скорость одобрена; наличие памяти проверяется при запуске.';
    marker.className = 'benchmark-status-icon';
    marker.dataset.passed = String(!failure);
    marker.tabIndex = 0;
    marker.setAttribute('role', 'img');
    marker.setAttribute('aria-label', reason);
    marker.title = reason;
    const fill = point.profile_fill;
    status.title = `${reason} Прирост VRAM: ${mem(coldDelta(point))}. Прирост RAM: ${mem(ramDelta(point))}. По Ollama: ${mem(point.model_vram_bytes)} VRAM / ${mem(point.model_ram_bytes)} RAM.` +
      (fill ? ` Заполнение: ${fill.input_tokens ?? '—'}/${point.context_tokens}, вывод: ${fill.output_tokens ?? '—'}. ${fill.error ?? ''}` : ' Старый профиль без проверки заполнения.') +
      (point.profile_failure_reason && point.profile_failure_reason!==failure ? ' Диагностика: '+point.profile_failure_reason : '');
    status.append(marker);
    const choice = element('span', 'Выбор Auto');
    choice.className = 'benchmark-auto-choice visually-hidden';
    choice.hidden = true;
    status.append(choice);
    row.append(title, memory, speed, launch, status);
    return row;
  }));
  markBenchmarkSelection();
  renderCodeMode(record?.code_mode_benchmark, provider);
  renderFixedComparison(record);
}

function renderProviderBenchmark(record, message, provider) {
  const point = record?.provider_performance;
  const profile = record?.provider_profile;
  const points = profile?.points ?? [];
  const summary = get('benchmark-summary');
  summary.textContent = message ?? '';
  summary.hidden = !summary.textContent;
  get('benchmark-results').hidden = !point && !points.length;
  get('benchmark-launch-label').textContent = 'Нативное время подготовки · старый формат';
  get('benchmark-launch-time').textContent = point?.reused_model ? 'Прогрета' : elapsed(point?.preparation_ms ?? points[points.length - 1]?.sample.preparation_ms);
  get('benchmark-count').textContent = point ? 'Всего замеров: 1' : '';
  get('benchmark-profile').hidden = !point && !points.length;
  get('benchmark-profile-diagnostics').hidden = !profile?.stopped_reason;
  get('benchmark-profile-reason').textContent = profile?.stopped_reason ?? '';
  get('benchmark-vram-heading').textContent = 'VRAM / RAM Δ';
  get('benchmark-vram-heading').title = 'Прирост пиковой VRAM при холодном запуске, не отчёт самого раннера';
  get('benchmark-launch-heading').title = 'Время подготовки модели, не гарантированно холодный запуск';
  const body = get('benchmark-profile-results');
  body.replaceChildren();
  get('benchmark-profile-note').textContent = point
    ? `${new Date(point.measured_at_unix * 1000).toLocaleString('ru-RU')} · Прирост RAM: ${mem(point.memory?.ram_peak_delta_bytes)} · Вход / выход: ${whole.format(point.input_tokens)} / ${whole.format(point.output_tokens)} · Кэш: ${point.cached_input_tokens ?? '—'}. Auto использует отдельные холодные замеры; одиночный замер не используется для Auto.`
    : '';
  if (points.length) {
    get('benchmark-count').textContent = `Всего замеров: ${points.length}`;
    get('benchmark-profile-note').textContent = 'Галочка зависит от скорости короткого запроса. Auto отдельно проверяет RAM и VRAM. Память проверяется отдельно при заполнении не менее 95% окна. VRAM Δ — физический прирост на устройстве.' +
      (profile?.protocol === 'hybrid_v1' ? ' Нативное время подготовки в таблице не используется для сравнения движков.' : ' Старый профиль: повтори V5.');
    for (const measured of points) {
      const sample = measured.sample;
      const verified = providerContextVerified(measured, points);
      const row = element('tr', '');
      if (verified) row.dataset.verifiedContext = String(sample.context_tokens);
      const speed = element('td', '');
      const probe = measured.speed_probe;
      speed.append(element('div', `↑ ${rate(probe?.prefill_tokens_per_second)}`), element('div', `↓ ${rate(probe?.generation_tokens_per_second)}`));
      speed.title = `Заполненное окно: ↑ ${rate(sample.prefill_tokens_per_second)}, ↓ ${rate(sample.generation_tokens_per_second)}`;
      const status = element('td', verified ? '✓' : '✕');
      const slowdown = providerContextSlowdown(measured, points);
      status.title = `Прирост RAM: ${mem(sample.memory?.ram_peak_delta_bytes)}. ${!probe ? 'Старый замер: требуется короткий тест скорости.' : slowdown != null ? 'Скорость короткого теста снизилась на ' + slowdown + '%.' : verified ? 'Скорость одобрена; память проверяется отдельно' : 'Короткая генерация не подтверждена'}.`;
      const choice = element('span', 'Выбор Auto'); choice.className = 'benchmark-auto-choice visually-hidden'; choice.hidden = true; status.append(choice);
      const memory=element('td',mem(measured.verified_gpu_bytes));
      memory.append(element('small','RAM: '+mem(sample.memory?.ram_peak_delta_bytes)));
      row.append(element('th', whole.format(sample.context_tokens)), memory, speed, element('td', elapsed(sample.preparation_ms)), status);
      body.append(row);
    }
    markBenchmarkSelection();
  } else if (point) {
    const row = element('tr', '');
    const title = element('th', whole.format(point.context_tokens));
    title.scope = 'row';
    const speed = element('td', '');
    speed.append(element('div', `↑ ${rate(point.prefill_tokens_per_second)}`), element('div', `↓ ${rate(point.generation_tokens_per_second)}`));
    const status = element('td', '—');
    status.title = 'Замер скорости, не подтверждение пригодности контекста для Auto.';
    const auto = element('span', '');
    auto.className = 'benchmark-auto-choice visually-hidden';
    auto.hidden = true;
    status.append(auto);
    row.append(title, element('td', mem(point.memory?.gpu_peak_delta_bytes)), speed, element('td', point.reused_model ? 'Прогрета' : elapsed(point.preparation_ms)), status);
    body.append(row);
  }
  renderCodeMode(record?.code_mode_benchmark, provider);
}

// Never combine per-engine native startup counters with V5 wall-clock data.
export function renderFixedComparison(record) {
  const report = record?.fixed_comparison;
  const status = get('benchmark-fixed-status');
  const body = get('benchmark-fixed-results');
  body.replaceChildren();
  if (report?.protocol !== 'benchmark_v5_fixed_4k') {
    status.textContent = record?.memory_profile || record?.provider_profile || record?.provider_performance ?
      'Есть старые результаты. Они сохранены, но несопоставимы по времени и методике; запусти V5.' :
      'Фиксированный замер ещё не выполнен.';
    return;
  }
  const done = report.samples?.length ?? 0;
  const total = report.expected_repeats ?? 3;
  const state = {complete:'Готово',running:'Выполняется',stopped:'Остановлено',partial:'Неполный замер'}[report.status] ?? 'Неизвестный статус';
  status.textContent = `${state} · ${done}/${total} холодных повторов · модель выгружена между повторами. Кэш ОС не сбрасывается. TTFT Cold = загрузка + первый токен первого запроса.` +
    (report.error ? ' Ошибка: ' + report.error : '') +
    (report.samples?.some(sample => sample.cold?.reasoning_seen || sample.warm?.reasoning_seen) ? ' Обнаружен thinking вопреки настройке: скорость такого прогона не считается сопоставимой.' : '');
  const summary = report.summary ?? {};
  const metrics = [
    ['load_ready_ms','Загрузка до готовности',elapsed],
    ['cold_pipeline_ttft_ms','TTFT Cold',elapsed],
    ['warm_ttft_ms','TTFT Warm',elapsed],
    ['warm_observed_decode_tokens_per_second','Генерация по потоку, ток/с',rate],
    ['warm_native_prefill_tokens_per_second','Prefill без кэша, ток/с (нативный)',rate],
    ['resident_gpu_delta_bytes','VRAM после загрузки',mem],
    ['gpu_peak_delta_bytes','Пиковая VRAM Δ',mem],
    ['ram_peak_delta_bytes','Пиковая RAM Δ',mem],
  ];
  for (const [key,label,format] of metrics) {
    const data = summary[key];
    const row = element('tr','');
    row.append(element('th',label),element('td',format(data?.mean)),element('td',format(data?.median)),
      element('td',data ? format(data.min) + ' — ' + format(data.max) : '—'),element('td',String(data?.samples ?? 0)));
    body.append(row);
  }
  // Native measurements remain in diagnostics; V5 values appear only
  // in the fixed comparison and its explicitly labeled quick summary.
}

const totalTokens = sample => {
  const usage = sample?.usage;
  return usage?.input_tokens == null || usage?.output_tokens == null ? null : usage.input_tokens + usage.output_tokens;
};

// Never celebrate lower cost when the answer was wrong, context differed, or
// Code Mode was not actually exercised.
export function comparableCodeMode(report) {
  const { off, on, context_tokens: context } = report ?? {};
  return Boolean(!report?.stopped_reason && off?.passed && on?.passed && context > 0 &&
    off.observed_context_tokens === context && on.observed_context_tokens === context &&
    off.usage?.code_mode_calls === 0 && on.usage?.code_mode_calls > 0 && on.usage?.nested_calls > 0);
}

export function relativeChange(off, on) {
  if (!Number.isFinite(off) || !Number.isFinite(on) || off <= 0 || on < 0) return null;
  return (on - off) / off * 100;
}

export function renderCodeMode(report, provider = 'Ollama') {
  const data = get('benchmark-code-mode-data');
  const body = get('benchmark-code-mode-results');
  get('benchmark-code-mode-empty').hidden = Boolean(report);
  data.hidden = !report;
  body.replaceChildren();
  get('benchmark-agent-trials').hidden = !report;
  get('benchmark-long-context').hidden = !report;
  get('benchmark-long-empty').hidden=Boolean(report);
  get('benchmark-scenarios-empty').hidden = Boolean(report);
  get('benchmark-scenarios-actions').hidden = report?.scenario !== 'agent_suite_v4';
  renderCapabilities(report);
  if (!report) return;
  const measured = report.measured_at_unix ? new Date(report.measured_at_unix * 1000).toLocaleString('ru-RU', {
    dateStyle: 'short', timeStyle: 'short'
  }) : '';
  const v5 = report.environment?.benchmark_protocol === 'agent_v5_fresh_preloaded';
  get('benchmark-code-mode-note').textContent = [
    (v5 ? 'V5 · рабочий контекст: ' : report.scenario === 'agent_suite_v4' ? 'V4 · старая методика, не сравнивать движки: ' : report.scenario === 'agent_suite_v3' ? 'V3 · старый набор: ' : 'Старый замер: ') + whole.format(report.context_tokens) + ' токенов',
    report.context_source === 'auto_solo' ? 'Auto Solo' : report.context_source === 'manual' ? 'Ручной' : '',
    report.expected_pairs ? `${report.expected_pairs} задач на режим · ${v5 ? 'свежая модель перед каждым прогоном, время без загрузки' : provider === 'Ollama' ? 'холодные прогоны' : 'прогоны с возможным кэшированием'}` : '4 файла · старый одиночный тест', measured,
  ].filter(Boolean).join(' · ');
  const review=get('benchmark-review');
  review.hidden=report.scenario!=='agent_suite_v4';
  const reviews=report.review_samples??[];
  review.textContent=`Ревью (без Code Mode): ${reviews.filter(s=>s.passed).length}/${reviews.length||2} · проверки ${reviews.reduce((n,s)=>n+(s.checks_passed??0),0)}/${reviews.reduce((n,s)=>n+(s.checks_total??0),0)} · Thinking: ${JSON.stringify(report.environment?.thinking??"auto")} · версия: ${report.environment?.prompt_revision??"—"}`;
  review.title=reviews.map(s=>s.failure_kind??"OK").join(" · ");
  const comparable = comparableCodeMode(report);
  renderTrials(report);
  renderLongContext(report, provider);
  get('benchmark-long-empty').hidden=!get('benchmark-long-context').hidden;
  get('benchmark-scenarios-empty').hidden = !get('benchmark-agent-trials').hidden || Boolean(report.review_samples?.length);
  get('benchmark-code-mode-highlights').hidden = !comparable;
  for (const [id, off, on] of [
    ['token-delta', totalTokens(report.off), totalTokens(report.on)],
    ['time-delta', report.off?.elapsed_ms, report.on?.elapsed_ms],
  ]) {
    const node = get('benchmark-code-mode-' + id);
    const delta = comparable ? relativeChange(off, on) : null;
    const rounded = delta == null ? null : Math.round(delta * 10) / 10;
    node.textContent = rounded == null ? '—' : (rounded > 0 ? '+' : rounded < 0 ? '−' : '') + oneDecimal.format(Math.abs(rounded)) + '%';
    node.dataset.trend = rounded == null || rounded === 0 ? 'neutral' : rounded < 0 ? 'better' : 'worse';
  }
  const count = n => n == null ? '—' : whole.format(n);
  const rows = [
    ['Результат', s => s ? (s.passed ? '✓ Пройден' : '✕ Не пройден') : '—'],
    ...(report.expected_pairs ? [['Задачи', (_s, mode) => {
      const attempts=(report.trials??[]).map(t=>t[mode]).filter(Boolean);
      return `${attempts.filter(s=>s.passed).length}/${report.expected_pairs}${attempts.length!==report.expected_pairs?' (часть)':''}`;
    }], ['Проверки', s => s ? count(s.checks_passed) + '/' + count(s.checks_total) : '—'], ['Пик VRAM Δ', s => mem(s?.memory?.gpu_peak_delta_bytes)], ['Пик RAM Δ', s => mem(s?.memory?.ram_peak_delta_bytes)], ['Успешные MCP', s => count(s?.usage?.successful_mcp_calls)]] : []),
    [report.expected_pairs ? 'Время, сумма' : 'Время', s => elapsed(s?.elapsed_ms), s => s?.elapsed_ms],
    ['Всего токенов', s => count(totalTokens(s)), totalTokens],
    ['Вход, токены', s => count(s?.usage?.input_tokens), s => s?.usage?.input_tokens],
    ['Выход, токены', s => count(s?.usage?.output_tokens), s => s?.usage?.output_tokens],
    ['Факт. контекст', s => count(s?.observed_context_tokens)],
    ...(['agent_suite_v3','agent_suite_v4'].includes(report.scenario) ? [['Пиковый вход', s => count(s?.usage?.peak_input_tokens)]] : []),
    ['Генерации LLM', s => count(s?.usage?.generations), s => s?.usage?.generations],
    ['Прямые вызовы', s => count(s?.usage?.direct_calls)],
    ['Вложенные вызовы', s => count(s?.usage?.nested_calls)],
    ['Вызовы Code Mode', s => count(s?.usage?.code_mode_calls)],
    ['Ошибки Code Mode', s => count(s?.usage?.code_mode_errors)],
    ['Ошибки вложенных вызовов', s => count(s?.usage?.nested_tool_errors)],
    ['Ошибки инструментов', s => count(s?.usage?.tool_errors), s => s?.usage?.tool_errors],
  ];
  body.replaceChildren(...rows.map(([label, format, metric]) => {
    const row = element('tr', '');
    const title = element('th', label);
    title.scope = 'row';
    const off = element('td', format(report.off, 'off'));
    const on = element('td', format(report.on, 'on'));
    if (label === 'Результат') {
      for (const [cell, sample] of [[off, report.off], [on, report.on]]) {
        cell.title = sample?.error ?? '';
        if (sample) cell.dataset.result = sample.passed ? 'passed' : 'failed';
      }
    }
    if (comparable && metric) {
      const a = metric(report.off), b = metric(report.on);
      if (Number.isFinite(a) && Number.isFinite(b) && a !== b) {
        (a < b ? off : on).dataset.best = 'true';
      }
    }
    row.append(title, off, on);
    return row;
  }));
  const recommendation = get('benchmark-code-mode-recommendation');
  recommendation.dataset.recommended = String(Boolean(comparable && report.recommendation));
  recommendation.textContent = report.stopped_reason ??
    (comparable && report.recommendation ? 'Рекомендация: ' + report.recommendation.toUpperCase() +
      ' · меньше токенов и времени. Синтетические тесты, не гарантия.' :
      (report.scenario !== 'agent_suite_v4' ? 'Старый набор тестов. Повтори полный замер V4 для сравнения.' :
        report.on?.usage?.code_mode_calls === 0 ? 'Code Mode включён, но не использован. Сравнение его эффективности невозможно.' :
        Object.keys(report.scenario_recommendations??{}).length ? 'Общего победителя нет. Рекомендации по сценариям — в таблице задач.' :
        'Нет однозначной рекомендации. Проверь на реальных задачах.'));
}

const scenarioTitles={file_filter:'Файлы',implement:'Реализация',bug_fix:'Исправление бага',refactor:'Рефакторинг',mcp_filter:'MCP'};
const failureLabels={context_exhausted:'Исчерпан контекст',output_limit:'Лимит генерации',invalid_source:'Некорректный исходный код',review_findings:'Ошибки ревью',missing_confirmation:'Нет finish_task',invalid_json:'Формат JSON',answer_too_large:'Ответ слишком длинный',invalid_shape:'Структура ответа',invalid_expression:'Недопустимое выражение',refactor_constraint:'Ограничения рефакторинга',wrong_values:'Неверные значения',wrong_behavior:'Неверная логика',runtime_error:'Ошибка запуска',timeout:'Тайм-аут',incomplete:'Незавершённый ответ',context_mismatch:'Контекст не совпал',missing_tool_evidence:'Нет подтверждения вызова',unverified_long_input:'Длина входа не подтверждена',fill_mismatch:'Заполнение вне диапазона',isolation:'Изоляция не подтверждена',insufficient_headroom:'Нет места для ответа'};
function renderLongContext(report, provider) {
  const points=report.long_context_profile??[];
  const table=get('benchmark-long-context-table');
  const body=get('benchmark-long-context-results');
  table.hidden=!points.length;
  if(points.length){
    body.replaceChildren(...points.map(point=>{
      const row=element('tr','');
      const label=element('th',point.target_percent+'%');
      label.scope='row';
      const input=element('td',point.actual_percent==null?'—':oneDecimal.format(point.actual_percent)+'%');
      if(point.input_tokens!=null)input.append(element('small',whole.format(point.input_tokens)+' ток.'));
      if(!point.fill_verified)input.append(element('small','Не подтверждено'));
      const result=element('td',point.checks_passed==null?'—':point.checks_passed+'/'+point.checks_total);
      result.dataset.result=point.passed?'passed':'failed';
      result.title=point.error??'';
      if(point.failure_kind)result.append(element('small',failureLabels[point.failure_kind]??point.failure_kind));
      if(point.answer_preview!=null){
        const details=element('details','');details.className='benchmark-answer';
        details.append(element('summary','Ответ'),element('pre',point.answer_preview||'(пусто)'));
        result.append(details);
      }
      const speed=element('td',rate(point.prefill_tokens_per_second)+' / '+rate(point.generation_tokens_per_second));
      speed.title='Prefill / генерация, токенов/с';
      speed.append(element('small',elapsed(point.prefill_ms)+' / '+elapsed(point.generation_ms)));
      const memory=element('td',mem(point.memory?.gpu_peak_delta_bytes)+' / '+mem(point.memory?.ram_peak_delta_bytes));
      memory.title='VRAM / RAM, пиковый прирост';
      const time=element('td',elapsed(point.elapsed_ms));
      time.append(element('small','Попыток: '+point.attempts));
      row.append(label,input,result,speed,memory,time);
      return row;
    }));
    get('benchmark-long-context').hidden=false;
    get('benchmark-long-context-note').textContent=['Окно '+whole.format(report.context_tokens)+' токенов · '+provider+' · '+points.length+'/4 уровней',report.long_context_skip_reason].filter(Boolean).join(' · ');
    const answer=get('benchmark-long-context-answer');answer.hidden=true;answer.textContent='';
    return;
  }
  body.replaceChildren();

  const panel=get('benchmark-long-context');
  panel.hidden=!['agent_suite_v3','agent_suite_v4'].includes(report.scenario);
  const sample=report.long_context;
  const note=get('benchmark-long-context-note');
  note.textContent=sample ? [
    sample.passed?'Пройден':'Не пройден',
    whole.format(sample.checks_passed)+'/'+whole.format(sample.checks_total),
    'вход: '+(sample.usage?.first_input_tokens==null?'неизвестно':whole.format(sample.usage.first_input_tokens))+' токенов',
    'окно: '+(sample.observed_context_tokens==null?'неизвестно':whole.format(sample.observed_context_tokens)),
    elapsed(sample.elapsed_ms),'VRAM Δ '+mem(sample.memory?.gpu_peak_delta_bytes),
    'RAM Δ '+mem(sample.memory?.ram_peak_delta_bytes),
    failureLabels[sample.failure_kind]??sample.error
  ].filter(Boolean).join(' · ') : report.long_context_skip_reason ?? 'Нет результата';
  const answer=get('benchmark-long-context-answer');
  answer.hidden=sample?.answer_preview==null;
  answer.textContent=sample?.answer_preview || (sample?.answer_preview===''?'(пусто)':'');
}
export function capabilityRows(report) {
  if(!report)return [];
  const count=(samples,on)=>{
    const verified=samples.filter(s=>s.observed_context_tokens===report.context_tokens&&s.usage&&
      (on?s.usage.code_mode_calls>0&&s.usage.nested_calls>0:s.usage.code_mode_calls===0));
    return {attempted:samples.length,passed:samples.filter(s=>s.passed).length,
      verified:verified.length,verifiedPassed:verified.filter(s=>s.passed).length};
  };
  const ids=['file_filter','implement','bug_fix','refactor','mcp_filter'];
  const rows=ids.map(id=>{
    const trials=(report.trials??[]).filter(t=>t.scenario===id);
    return {id,off:count(trials.map(t=>t.off).filter(Boolean),false),on:count(trials.map(t=>t.on).filter(Boolean),true)};
  });
  rows.push({id:'review',off:count(report.review_samples??[],false),on:null});
  return rows;
}
function renderCapabilities(report) {
  const panel=get('benchmark-capabilities');
  const body=get('benchmark-capability-results');
  const rows=capabilityRows(report);
  panel.hidden=!rows.some(r=>r.off.attempted||r.on?.attempted);
  body.replaceChildren(...rows.map(r=>{
    const tr=element('tr','');
    const cell=(data)=>{
      const td=element('td',data?.attempted?data.passed+'/'+data.attempted:'—');
      if(data?.attempted){
        td.append(element('small','Подтверждено: '+data.verifiedPassed+'/'+data.verified+' · окно и режим'));
        td.title='Успешные / фактически выполненные попытки; подтверждение требует совпавшего окна и использования нужного режима.';
      }
      return td;
    };
    tr.append(element('th',scenarioTitles[r.id]??r.id),cell(r.off),cell(r.on));return tr;
  }));
  get('benchmark-capability-note').textContent=report?
    (report.environment?.benchmark_protocol==='agent_v5_fresh_preloaded'?'V5':'Старый протокол')+' · '+whole.format(report.context_tokens)+' токенов. Это результаты синтетических задач, не вероятность успеха в проекте. '+(report.stopped_reason?'Частичный замер. ':'')+'Ревью выполняется только без Code Mode. Длинный контекст — на отдельной вкладке. Актуальность модели и движка проверяется в MCP.':'';
}
function renderTrials(report){
  const panel=get('benchmark-agent-trials');
  const body=get('benchmark-agent-trial-results');
  const trials=report?.trials??[];
  panel.hidden=!trials.length;
  body.replaceChildren(...trials.map(trial=>{
    const row=element('tr','');
    const title=element('th',(scenarioTitles[trial.scenario]??trial.scenario)+' · '+trial.repeat);
    title.scope='row';
    const winner=report.scenario_recommendations?.[trial.scenario];
    if(winner) title.append(element('small','Лучше '+winner.toUpperCase()));
    const cell=sample=>{
      const td=element('td',sample?`${sample.checks_passed}/${sample.checks_total} · ${elapsed(sample.elapsed_ms)}`:'—');
      if(sample){
        td.dataset.result=sample.passed?'passed':'failed';
        td.title=sample.error??'';
        if(sample.failure_kind) td.append(element('small',failureLabels[sample.failure_kind]??sample.failure_kind));
        if(sample.answer_format==='fenced_json') td.append(element('small','JSON в блоке'));
        if(sample.answer_preview!=null) {
          const details=element('details','');
          details.className='benchmark-answer';
          details.append(element('summary','Ответ'),element('pre',sample.answer_preview||'(пусто)'));
          td.append(details);
        }
      }
      return td;
    };
    row.append(title,cell(trial.off),cell(trial.on));
    return row;
  }));
}


function comparableProviderRate(point) {
  const probe = point.speed_probe;
  return probe?.context_tokens === point.sample.context_tokens && probe.output_tokens >= 64 &&
    Number.isFinite(probe.generation_tokens_per_second) && probe.generation_tokens_per_second > 0 ? probe.generation_tokens_per_second : null;
}
export function providerContextSlowdown(measured, points) {
  const speed = comparableProviderRate(measured);
  if (speed == null) return null;
  const smaller = points.filter(point => point.sample.context_tokens < measured.sample.context_tokens)
    .map(comparableProviderRate).filter(speed => speed != null);
  const reference = Math.max(0, ...smaller);
  return reference > 0 && speed <= 0.7 * reference ? Math.round(100 * (1 - speed / reference)) : null;
}
export function providerContextVerified(measured, points) {
  return comparableProviderRate(measured) != null && providerContextSlowdown(measured, points) == null;
}

export function benchmarkSummary(record) {
  const providerPoints=record?.provider_profile?.points??[];
  const points=record?.memory_profile?.points??providerPoints.map(point=>({
    context_tokens:point.sample.context_tokens,
    generated_tokens_per_second:point.speed_probe?.generation_tokens_per_second,
    approved:providerContextVerified(point,providerPoints)
  }));
  const approved=points.filter(p=>p.approved??(p.cold_isolated&&!p.was_loaded&&p.measured_context_tokens===p.context_tokens&&p.generated_tokens>=64&&Number.isFinite(p.generated_tokens_per_second)&&p.generated_tokens_per_second>0&&p.generation_slowdown_percent==null));
  const maxContext=Math.max(0,...approved.map(p=>p.context_tokens??0));
  const fixed=record?.fixed_comparison?.protocol==='benchmark_v5_fixed_4k'?record.fixed_comparison:null;
  const report=record?.code_mode_benchmark;
  const attempts=(report?.trials??[]).flatMap(t=>[t.off,t.on]).filter(Boolean);
  const passed=attempts.filter(s=>s.passed).length;
  const reviews=report?.review_samples??[];
  const long=report?.long_context_profile??[];
  const longPassed=long.filter(p=>p.passed&&p.fill_verified);
  const latestLong=longPassed.length?Math.max(...longPassed.map(p=>p.target_percent)):null;
  const fixedComplete=fixed?.status==='complete';
  const piKnown=record?.pi_check!=null||Boolean(record?.pi_check_error);
  const quickState=!fixed&&!points.length&&!piKnown?'Нет замера':fixed?.status==='running'?'Выполняется':
    fixedComplete&&points.length&&piKnown?'Замеры сохранены':'Неполные / старые данные';
  const expected=report?.expected_pairs?2*report.expected_pairs:null;
  const fullState=!report?'Нет замера':report.stopped_reason?'Неполный замер':expected!=null&&attempts.length!==expected?'Неполный замер':'Замеры сохранены';
  return {points,maxContext,fixed,report,passed,attempts:attempts.length,expected,reviews:reviews.length,reviewPassed:reviews.filter(s=>s.passed).length,
    latestLong,quickState,fullState,recommendation:comparableCodeMode(report)&&report.recommendation?report.recommendation.toUpperCase():null};
}
function renderBenchmarkOverview(record) {
  const s=benchmarkSummary(record);
  const points=s.points;
  const speed=Math.max(0,...points.map(p=>p.generated_tokens_per_second).filter(Number.isFinite));
  const date=value=>value?new Date(value*1000).toLocaleString('ru-RU',{dateStyle:'short',timeStyle:'short'}):'';
  const fixed=s.fixed?.status==='complete'?s.fixed.summary:null;
  get('benchmark-quick-state').textContent=s.quickState;
  const contextDates=(record?.memory_profile?.points??[]).map(p=>Date.parse(p.measured_at)).filter(Number.isFinite);
  const providerDates=(record?.provider_profile?.points??[]).map(p=>p.sample.measured_at_unix).filter(Number.isFinite);
  const contextDate=Math.max(0,...contextDates.map(ms=>ms/1000),...providerDates);
  get('benchmark-quick-date').textContent=[s.fixed?.measured_at_unix?'4K: '+date(s.fixed.measured_at_unix):'',contextDate?'Контекст: '+date(contextDate):''].filter(Boolean).join(' · ');
  get('benchmark-full-state').textContent=s.fullState;
  get('benchmark-full-date').textContent=s.report?.measured_at_unix?date(s.report.measured_at_unix):'';
  const renderFacts=(id,items)=>{
    const node=get(id);
    node.replaceChildren(...items.filter(([,value])=>value !== '—').map(([title,value])=>{
      const card=element('div','');card.className='benchmark-inline-fact';
      card.append(element('span',title),element('strong',value));return card;
    }));
  };
  renderFacts('benchmark-overview-inline',[
    ['Генерация · 4K',fixed?.warm_observed_decode_tokens_per_second?.median!=null?rate(fixed.warm_observed_decode_tokens_per_second.median)+' т/с':'—'],
    ['Холодный запуск · 4K',elapsed(fixed?.load_ready_ms?.mean)],
    ['Макс. одобренное окно',s.maxContext?whole.format(s.maxContext):'—'],
  ]);
  renderFacts('benchmark-full-inline',[
    ['Задачи',s.attempts?s.passed+'/'+(s.expected??s.attempts):'—'],
    ['Code Mode',s.recommendation??(s.report?'Нет рекомендации':'—')],
    ['Ревью',s.reviews?s.reviewPassed+'/'+s.reviews:'—'],
    ['Длинный контекст',s.latestLong==null?'—':s.latestLong+'%'],
  ]);
  const chart = get('benchmark-context-chart');
  chart.replaceChildren(...points.map(point => {
    const row = element('div', ''); row.className = 'benchmark-chart-row';
    const label = element('span', point.context_tokens == null ? 'Авто' : whole.format(point.context_tokens));
    const bar = element('meter', ''); bar.max = Math.max(1, speed);
    bar.value = Number.isFinite(point.generated_tokens_per_second) ? Math.max(0, point.generated_tokens_per_second) : 0;
    bar.setAttribute('aria-label', label.textContent + ' · генерация, ток/с');
    row.append(label, bar, element('span', rate(point.generated_tokens_per_second)));
    return row;
  }));
  chart.hidden = !points.length;
  get('benchmark-context-empty').hidden = Boolean(points.length || record?.provider_performance);
}
