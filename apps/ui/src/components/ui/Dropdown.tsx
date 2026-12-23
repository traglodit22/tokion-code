import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Check, ChevronDown, Search } from "lucide-react";

export interface DropdownOption {
  value: string;
  label: string;
  description?: string;
  badge?: string;
  icon?: ReactNode;
}

export function filterDropdownOptions(options: DropdownOption[], query: string): DropdownOption[] {
  const q = query.trim().toLowerCase();
  if (!q) return options;
  return options.filter(
    (o) =>
      o.label.toLowerCase().includes(q) ||
      o.value.toLowerCase().includes(q) ||
      (o.description && o.description.toLowerCase().includes(q)) ||
      (o.badge && o.badge.toLowerCase().includes(q))
  );
}

interface DropdownProps {
  value: string;
  options: DropdownOption[];
  onChange: (value: string) => void;
  placeholder?: string;
  searchable?: boolean;
  searchPlaceholder?: string;
  allowCustom?: boolean;
  customLabel?: string;
  compact?: boolean;
  ariaLabel?: string;
  fullWidth?: boolean;
  disabled?: boolean;
}

export function Dropdown({
  value,
  options,
  onChange,
  placeholder = "Select…",
  searchable = false,
  searchPlaceholder = "Search…",
  allowCustom = false,
  customLabel = "Use custom",
  compact = false,
  ariaLabel,
  fullWidth = false,
  disabled = false,
}: DropdownProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  const selected = useMemo(
    () => options.find((o) => o.value === value) ?? null,
    [options, value]
  );

  const filtered = useMemo(() => {
    const base = filterDropdownOptions(options, query);
    if (allowCustom && query.trim() && !base.some((o) => o.value === query.trim())) {
      return [
        ...base,
        { value: query.trim(), label: `${customLabel}: ${query.trim()}`, badge: "custom" },
      ];
    }
    return base;
  }, [options, query, allowCustom, customLabel]);

  useEffect(() => {
    if (!open) return;
    setActiveIdx(0);
    if (searchable) {
      requestAnimationFrame(() => searchRef.current?.focus());
    }
    const onDocDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
        setQuery("");
      }
    };
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
        setQuery("");
      }
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onEsc);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onEsc);
    };
  }, [open, searchable]);

  const pick = (val: string) => {
    onChange(val);
    setOpen(false);
    setQuery("");
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!open) {
      if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
        e.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIdx((i) => Math.min(filtered.length - 1, i + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIdx((i) => Math.max(0, i - 1));
    } else if (e.key === "Enter" && filtered[activeIdx]) {
      e.preventDefault();
      pick(filtered[activeIdx].value);
    }
  };

  return (
    <div
      ref={rootRef}
      className={`dd-root ${fullWidth ? "dd-full" : ""} ${compact ? "dd-compact" : ""}`}
      onKeyDown={onKeyDown}
    >
      <button
        type="button"
        className={`dd-trigger ${open ? "open" : ""}`}
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
      >
        <span className="dd-value">
          {selected?.icon}
          <span className="dd-label">{selected ? selected.label : value || placeholder}</span>
          {selected?.badge && <span className="dd-badge">{selected.badge}</span>}
        </span>
        <ChevronDown size={13} className={`dd-chevron ${open ? "rot" : ""}`} />
      </button>

      {open && (
        <div className="dd-menu" role="listbox">
          {searchable && (
            <div className="dd-search-wrap">
              <Search size={13} className="dd-search-icon" />
              <input
                ref={searchRef}
                className="dd-search"
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setActiveIdx(0);
                }}
                placeholder={searchPlaceholder}
              />
            </div>
          )}
          <div className="dd-list">
            {filtered.length === 0 ? (
              <div className="dd-empty">—</div>
            ) : (
              filtered.map((opt, idx) => {
                const isSelected = opt.value === value;
                const isActive = idx === activeIdx;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    className={`dd-option ${isSelected ? "selected" : ""} ${isActive ? "active" : ""}`}
                    onMouseEnter={() => setActiveIdx(idx)}
                    onFocus={() => setActiveIdx(idx)}
                    onClick={() => pick(opt.value)}
                  >
                    <div className="dd-opt-main">
                      <div className="dd-opt-top">
                        {opt.icon}
                        <span className="dd-opt-label">{opt.label}</span>
                        {opt.badge && <span className="dd-badge">{opt.badge}</span>}
                      </div>
                      {opt.description && <div className="dd-opt-desc">{opt.description}</div>}
                    </div>
                    {isSelected && <Check size={13} className="dd-check" />}
                  </button>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
}
