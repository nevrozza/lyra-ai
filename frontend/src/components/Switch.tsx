import { useId } from 'react';
export function Switch({ label, checked, disabled, onChange, help }: {
  label: string; checked: boolean; disabled?: boolean; onChange(value: boolean): void; help?: string;
}) {
  const id = useId();
  return <div className="resource-toggle-row">
    <label htmlFor={id} title={help}>{label}</label>
    {help && <span className="resource-help" tabIndex={0} aria-label={help} data-tooltip={help}>ⓘ</span>}
    <label className="pin-switch resource-switch"><input id={id} className="visually-hidden" type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={event => onChange(event.target.checked)}/><span className="settings-switch" aria-hidden="true"/></label>
  </div>;
}
