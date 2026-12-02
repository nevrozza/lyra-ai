import { memo, useState } from 'react';
import type { BenchmarkRecord, ContextEstimate, ProviderPoint } from '../state/model-data';
const fmt = (n?: number) => n == null || !Number.isFinite(n) ? '—' : n.toLocaleString('ru-RU', { maximumFractionDigits: 1 });
const mem = (n?: number) => n == null ? '—' : fmt(n / 2 ** 30) + ' GiB';
const seconds = (n?: number) => n == null ? '—' : fmt(n / 1000) + ' с';
function comparable(point: ProviderPoint) {
  const p = point.speed_probe;
  return p && p.context_tokens === point.sample.context_tokens && (p.output_tokens ?? 0) >= 64 &&
    Number.isFinite(p.generation_tokens_per_second) && (p.generation_tokens_per_second ?? 0) > 0 ? p.generation_tokens_per_second : undefined;
}
export const BenchmarkResults = memo(function BenchmarkResults({ record, estimate }: { record: BenchmarkRecord; estimate?: ContextEstimate }) {
  const providers = record.provider_profile?.points ?? [];
  const rows = record.memory_profile?.points?.map(point => ({
    context: point.context_tokens, input: point.prompt_tokens_per_second, output: point.generated_tokens_per_second,
    vram: point.profile_gpu_bytes, ram: point.profile_ram_bytes, time: point.load_ms,
    approved: Boolean(point.cold_isolated && !point.was_loaded && point.measured_context_tokens === point.context_tokens &&
      (point.generated_tokens ?? 0) >= 64 && Number.isFinite(point.generated_tokens_per_second) &&
      (point.generated_tokens_per_second ?? 0) > 0 && point.generation_slowdown_percent == null),
    note: point.profile_failure_reason ?? point.profile_fill?.error,
  })) ?? providers.map(point => {
    const speed = comparable(point);
    const reference = Math.max(0, ...providers.filter(p => p.sample.context_tokens < point.sample.context_tokens).map(p => comparable(p) ?? 0));
    return { context: point.sample.context_tokens, input: point.speed_probe?.prefill_tokens_per_second,
      output: speed, vram: point.verified_gpu_bytes, ram: point.sample.memory?.ram_peak_delta_bytes,
      time: point.sample.preparation_ms, approved: speed != null && (!reference || speed > 0.7 * reference), note: undefined };
  });
  const fixed = record.fixed_comparison?.protocol === 'benchmark_v5_fixed_4k' ? record.fixed_comparison : undefined;
  const summary = fixed?.status === 'complete' ? fixed.summary : undefined;
  const report = record.code_mode_benchmark;
  const attempts = (report?.trials ?? []).flatMap(trial => [trial.off, trial.on]).filter(Boolean);
  return <div className="react-editor-body">
    <h3>Бенчмарк</h3>
    <p className="secondary">{record.pi_check === true ? '✓ Поддержка Pi подтверждена' : record.pi_check === false || record.pi_check_error ? 'Поддержка Pi не подтверждена' : 'Поддержка Pi не проверена'}</p>
    {record.pi_check_error && <p className="secondary">{record.pi_check_error}</p>}
    <div className="react-benchmark-facts">
      <span>Генерация 4K <strong>{fmt(summary?.warm_observed_decode_tokens_per_second?.median)} т/с</strong></span>
      <span>Холодный запуск 4K <strong>{seconds(summary?.load_ready_ms?.mean)}</strong></span>
      <span>Макс. одобренное окно <strong>{Math.max(0, ...rows.filter(row => row.approved).map(row => row.context)) || '—'}</strong></span>
    </div>
    {rows.length > 0 && <details><summary>Профиль контекста · {rows.length} замеров</summary>
      <p className="secondary">Галочка означает подтверждённую скорость, а не гарантию достаточной памяти.</p>
      <div className="markdown-table-scroll"><table className="react-benchmark-table"><thead><tr><th>Контекст</th><th>VRAM / RAM</th><th>↑ / ↓ ток/с</th><th>Подготовка</th><th>Скорость</th></tr></thead>
      <tbody>{rows.map((row, i) => <tr key={row.context + ':' + i}>
        <th>{row.context}{row.approved && estimate?.auto_context_source === 'measured' && estimate.auto_context_tokens === row.context && ' · Auto'}</th>
        <td>{mem(row.vram)} / {mem(row.ram)}</td><td>{fmt(row.input)} / {fmt(row.output)}</td><td>{seconds(row.time)}</td><td title={row.note}>{row.approved ? '✓' : '✕'}</td>
      </tr>)}</tbody></table></div>
      {(record.memory_profile?.stopped_reason ?? record.provider_profile?.stopped_reason) && <p className="secondary">{record.memory_profile?.stopped_reason ?? record.provider_profile?.stopped_reason}</p>}
    </details>}
    {report && <details><summary>Полный бенчмарк · {attempts.filter(t => t?.passed).length}/{report.expected_pairs ? 2 * report.expected_pairs : attempts.length}</summary>
      <p className="secondary">{report.stopped_reason || 'Сохранённые результаты'}</p>
      <p>Ревью: {report.review_samples?.filter(t => t.passed).length ?? 0}/{report.review_samples?.length ?? 0}</p>
      <p>Длинный контекст: {Math.max(0, ...(report.long_context_profile ?? []).filter(t => t.passed && t.fill_verified).map(t => t.target_percent ?? 0))}%</p>
      <details><summary>Исходные результаты</summary><RawResults record={report}/></details>
    </details>}
    {!fixed && !rows.length && !report && <p className="secondary">Нет сохранённых замеров.</p>}
  </div>;
});
function RawResults({ record }: { record: object }) {
  // Avoid serializing the full report on every telemetry/SSE update.
  return <RawDisclosure record={record}/>;
}
function RawDisclosure({ record }: { record: object }) {
  const [open, setOpen] = useState(false);
  return <details onToggle={event => setOpen(event.currentTarget.open)}><summary>JSON</summary>{open && <pre className="react-message-text">{JSON.stringify(record, null, 2)}</pre>}</details>;
}
