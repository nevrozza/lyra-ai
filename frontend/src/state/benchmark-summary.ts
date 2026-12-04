import type {BenchmarkRecord} from './model-data';
import {comparableCodeMode} from './benchmark-evidence.ts';
export function benchmarkSummary(record:BenchmarkRecord,pointCount:number){
 const fixed=record.fixed_comparison?.protocol==='benchmark_v5_fixed_4k'?record.fixed_comparison:undefined;
 const report=record.code_mode_benchmark;
 const attempts=(report?.trials??[]).flatMap(t=>[t.off,t.on]).filter(t=>t!=null);
 const expected=report?.expected_pairs?2*report.expected_pairs:undefined;
 const reviews=report?.review_samples??[];
 const native=record.native_long_context;
 const long=(native?.points??report?.long_context_profile??[]).filter(p=>p.passed&&p.fill_verified&&Number.isFinite(p.target_percent));
 const dates=[...(record.memory_profile?.points??[]).map(p=>p.measured_at?Date.parse(p.measured_at)/1000:NaN),...(record.provider_profile?.points??[]).map(p=>p.sample.measured_at_unix??NaN)].filter(Number.isFinite);
 return {quickState:!fixed&&!pointCount?'Нет замера':fixed?.status==='running'?'Выполняется':fixed?.status==='complete'&&pointCount?'Замеры сохранены':'Неполные / старые данные',
 fullState:native?(native.stopped_reason||native.points.length!==4?'Неполный замер':'Замеры сохранены'):report?'Старый агентный замер':'Нет замера',
 contextDate:dates.length?Math.max(...dates):undefined,attempts:attempts.length,passed:attempts.filter(t=>t.passed).length,expected,
 reviews:reviews.length,reviewPassed:reviews.filter(t=>t.passed).length,longPercent:long.length?Math.max(...long.map(p=>p.target_percent)):undefined,
 recommendation:report&&comparableCodeMode(report)&&report.recommendation?report.recommendation.toUpperCase():undefined};
}
