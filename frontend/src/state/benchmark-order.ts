export function selectedModels(names: string[], current: string | undefined, custom?: string[]) {
  return custom === undefined ? names.filter(name => name === current) : [...new Set(custom)].filter(name => names.includes(name));
}
export function moveModel(order: string[], name: string, delta: number) {
  const next = [...order];
  const index = next.indexOf(name);
  if (index >= 0 && index + delta >= 0 && index + delta < next.length)
    [next[index], next[index + delta]] = [next[index + delta], next[index]];
  return next;
}
export function benchmarkMemoryBlocked(data: {
  models: { name: string; context_profile?: boolean; expires_at?: string }[] | null;
  ollama_confirmed_stopped?: boolean;
  rustingstrata_confirmed_stopped?: boolean;
  rustingstrata_residency?: { pinned: boolean; loading: boolean; busy: number; model: string | null } | null;
}, selected: string[], now = Date.now()) {
  const same = (a: string, b: string) => a === b || a === b + ':latest' || a + ':latest' === b;
  const ollama = data.models == null ? !data.ollama_confirmed_stopped :
    data.models.some(entry => (!entry.context_profile && !selected.some(name => !name.startsWith('rustingstrata::') && same(entry.name, name))) ||
      Date.parse(entry.expires_at ?? '') - now > 100 * 365 * 86400_000);
  const rs = data.rustingstrata_residency;
  const strata = !rs ? !data.rustingstrata_confirmed_stopped :
    Boolean(rs.pinned || rs.loading || rs.busy || (rs.model && !selected.includes(rs.model)));
  return ollama || strata;
}
