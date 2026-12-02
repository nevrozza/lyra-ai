export function ModelSelect({ models, labels, value, disabled, onChange }: {
  models: string[]; labels?: Record<string, string>; value: string; disabled?: boolean; onChange(value: string): void;
}) {
  const sections = [
    { title: 'Ollama', names: models.filter(name => !name.startsWith('rustingstrata::')) },
    { title: 'RustingStrata', names: models.filter(name => name.startsWith('rustingstrata::')) },
  ];
  return <select aria-label="Модель" value={value} disabled={disabled || !models.length} onChange={event => onChange(event.target.value)}>
    {!value && <option value="">Нет доступных моделей</option>}
    {value && !models.includes(value) && <option value={value}>{value} · недоступна</option>}
    {sections.filter(section => section.names.length).map(section => <optgroup key={section.title} label={section.title}>
      {section.names.map(name => <option key={name} value={name}>{labels && Object.hasOwn(labels, name) ? labels[name] : name.replace(/^rustingstrata::/, '')}</option>)}
    </optgroup>)}
  </select>;
}
