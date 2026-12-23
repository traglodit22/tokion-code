interface ToggleProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label?: string;
  description?: string;
  disabled?: boolean;
}

export function Toggle({ checked, onChange, label, description, disabled = false }: ToggleProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      className="toggle-row"
      onClick={() => onChange(!checked)}
    >
      {(label || description) && (
        <span className="toggle-copy">
          {label && <span className="toggle-label">{label}</span>}
          {description && <span className="toggle-desc">{description}</span>}
        </span>
      )}
      <span className={`toggle-track ${checked ? "on" : ""}`}>
        <span className="toggle-thumb" />
      </span>
    </button>
  );
}
