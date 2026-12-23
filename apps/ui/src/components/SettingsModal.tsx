import { useEffect, useState, type ReactNode } from "react";
import {
  Brain,
  CheckCircle2,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  KeyRound,
  RefreshCw,
  Shield,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { t } from "../lib/i18n";
import type {
  AppConfigPublic,
  ApprovalPolicy,
  ConnectionTestResult,
  MemoryBundle,
  ModelInfo,
  ProviderPreset,
  SaveConfigInput,
  SettingsTab,
  TestConnectionInput,
  UiDensity,
  UiLanguage,
  UiTheme,
  UpdateCheckResult,
} from "../types";
import { Dropdown } from "./ui/Dropdown";
import { Toggle } from "./ui/Toggle";

interface SettingsModalProps {
  config: AppConfigPublic;
  models: ModelInfo[];
  workspace: string;
  initialTab: SettingsTab;
  transportKind: "tauri" | "web";
  updateInfo: UpdateCheckResult | null;
  onSave: (input: SaveConfigInput) => Promise<void>;
  onTestConnection: (input: TestConnectionInput) => Promise<ConnectionTestResult>;
  onGetMemory: () => Promise<MemoryBundle>;
  onSaveMemory: (scope: "global" | "project", content: string) => Promise<MemoryBundle>;
  onCheckUpdates: () => Promise<UpdateCheckResult>;
  onInstallSignedUpdate: (onProgress: (pct: number | null) => void) => Promise<boolean>;
  onClose: () => void;
}

export function SettingsModal({
  config,
  models,
  workspace,
  initialTab,
  transportKind,
  updateInfo,
  onSave,
  onTestConnection,
  onGetMemory,
  onSaveMemory,
  onCheckUpdates,
  onInstallSignedUpdate,
  onClose,
}: SettingsModalProps) {
  const [tab, setTab] = useState<SettingsTab>(initialTab);
  const [lang, setLang] = useState<UiLanguage>(config.ui_language);
  const [theme, setTheme] = useState<UiTheme>(config.ui_theme);
  const [fontSize, setFontSize] = useState<number>(config.ui_font_size);
  const [density, setDensity] = useState<UiDensity>(config.ui_density);
  const [sound, setSound] = useState<boolean>(config.sound_notifications);
  const [autoCheck, setAutoCheck] = useState<boolean>(config.auto_check_updates);

  const [provider, setProvider] = useState<ProviderPreset>(config.provider);
  const [apiKey, setApiKey] = useState("");
  const [clearKey, setClearKey] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [openaiUrl, setOpenaiUrl] = useState(config.custom_openai_base_url);
  const [anthropicUrl, setAnthropicUrl] = useState(config.custom_anthropic_base_url);
  const [model, setModel] = useState(config.default_model);
  const [effort, setEffort] = useState<string>(
    config.thinking_budget ? String(config.thinking_budget) : "off"
  );
  const [policy, setPolicy] = useState<ApprovalPolicy>(config.approval_policy);
  const [lspEnabled, setLspEnabled] = useState(config.lsp_enabled);

  const [saving, setSaving] = useState(false);
  const [err, setErr] = useState("");
  const [testRes, setTestRes] = useState<ConnectionTestResult | null>(null);
  const [testing, setTesting] = useState(false);

  const [localUpdate, setLocalUpdate] = useState<UpdateCheckResult | null>(updateInfo);
  const [checkingUpd, setCheckingUpd] = useState(false);
  const [installingUpd, setInstallingUpd] = useState(false);
  const [updPct, setUpdPct] = useState<number | null>(null);
  const [updErr, setUpdErr] = useState("");

  const [globalMem, setGlobalMem] = useState("");
  const [projectMem, setProjectMem] = useState("");
  const [memLoaded, setMemLoaded] = useState(false);
  const [memSavedScope, setMemSavedScope] = useState<string | null>(null);
  const [memErr, setMemErr] = useState("");

  useEffect(() => {
    if (tab !== "memory") return;
    let alive = true;
    setMemErr("");
    setMemLoaded(false);
    void onGetMemory()
      .then((m) => {
        if (alive) {
          setGlobalMem(m.global_memory);
          setProjectMem(m.project_memory);
          setMemLoaded(true);
        }
      })
      .catch((e) => {
        if (alive) setMemErr(e instanceof Error ? e.message : String(e));
      });
    return () => {
      alive = false;
    };
  }, [tab, workspace, onGetMemory]);

  const handleSaveMemoryScope = async (scope: "global" | "project") => {
    if (!memLoaded) return;
    setMemErr("");
    setMemSavedScope(null);
    try {
      const content = scope === "global" ? globalMem : projectMem;
      const res = await onSaveMemory(scope, content);
      // Update only the scope that was saved so the other editor is never overwritten.
      if (scope === "global") setGlobalMem(res.global_memory);
      else setProjectMem(res.project_memory);
      setMemSavedScope(scope);
      setTimeout(() => setMemSavedScope(null), 1800);
    } catch (e) {
      setMemErr(e instanceof Error ? e.message : String(e));
    }
  };

  const modelOptions = (() => {
    const map = new Map<string, { value: string; label: string; badge?: string }>();
    for (const m of models) {
      map.set(m.id, {
        value: m.id,
        label: m.id,
        badge: m.supports_thinking ? "think" : m.provider,
      });
    }
    if (model && !map.has(model)) {
      map.set(model, { value: model, label: model, badge: "current" });
    }
    return Array.from(map.values());
  })();

  const handleSave = async () => {
    setSaving(true);
    setErr("");
    try {
      const budget = effort === "off" ? null : Number(effort);
      await onSave({
        provider,
        api_key: apiKey.trim() || undefined,
        clear_api_key: clearKey,
        custom_openai_base_url: openaiUrl.trim(),
        custom_anthropic_base_url: anthropicUrl.trim(),
        default_model: model.trim(),
        approval_policy: policy,
        lsp_enabled: lspEnabled,
        thinking_budget: budget,
        clear_thinking_budget: budget === null,
        ui_language: lang,
        ui_theme: theme,
        ui_font_size: fontSize,
        ui_density: density,
        auto_check_updates: autoCheck,
        sound_notifications: sound,
      });
      onClose();
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleTest = async () => {
    setTesting(true);
    setTestRes(null);
    try {
      const res = await onTestConnection({
        provider,
        api_key: apiKey.trim() || undefined,
        custom_openai_base_url: openaiUrl.trim(),
        custom_anthropic_base_url: anthropicUrl.trim(),
      });
      setTestRes(res);
    } catch (e) {
      setTestRes({
        ok: false,
        latency_ms: 0,
        model_count: 0,
        message: e instanceof Error ? e.message : String(e),
      });
    } finally {
      setTesting(false);
    }
  };

  const handleCheckUpdates = async () => {
    setCheckingUpd(true);
    setUpdErr("");
    try {
      const res = await onCheckUpdates();
      setLocalUpdate(res);
    } catch (e) {
      setUpdErr(e instanceof Error ? e.message : String(e));
    } finally {
      setCheckingUpd(false);
    }
  };

  const handleInstallSigned = async () => {
    setInstallingUpd(true);
    setUpdErr("");
    setUpdPct(0);
    try {
      const ok = await onInstallSignedUpdate((pct) => setUpdPct(pct));
      if (!ok) {
        setUpdErr("Signed updater manifest (latest.json) is not yet available — use Open Release Page below.");
      }
    } catch (e) {
      setUpdErr(e instanceof Error ? e.message : String(e));
    } finally {
      setInstallingUpd(false);
    }
  };

  const navItems: { id: SettingsTab; label: string; icon: ReactNode }[] = [
    { id: "general", label: t(lang, "tab_general"), icon: <SlidersHorizontal size={15} /> },
    { id: "provider", label: t(lang, "tab_provider"), icon: <KeyRound size={15} /> },
    { id: "agent", label: t(lang, "tab_agent"), icon: <Shield size={15} /> },
    { id: "memory", label: t(lang, "tab_memory"), icon: <Brain size={15} /> },
    { id: "updates", label: t(lang, "tab_updates"), icon: <Download size={15} /> },
  ];

  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div
        className="settings-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t(lang, "settings_title")}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <nav className="settings-nav">
          <div className="settings-nav-title">{t(lang, "settings_title")}</div>
          {navItems.map((item) => (
            <button
              key={item.id}
              type="button"
              className={`settings-nav-btn ${tab === item.id ? "active" : ""}`}
              onClick={() => setTab(item.id)}
            >
              {item.icon}
              <span>{item.label}</span>
              {item.id === "updates" && localUpdate?.has_update && (
                <span className="nav-dot" />
              )}
            </button>
          ))}
        </nav>

        <div className="settings-content">
          <div className="settings-header">
            <h2>{navItems.find((n) => n.id === tab)?.label}</h2>
            <button type="button" className="icon-btn" onClick={onClose} aria-label={t(lang, "close")}>
              <X size={16} />
            </button>
          </div>

          <div className="settings-scroll">
            {err && <div className="banner-err">{err}</div>}

            {tab === "general" && (
              <div className="settings-stack">
                <div className="field">
                  <label>{t(lang, "language")}</label>
                  <Dropdown
                    fullWidth
                    value={lang}
                    onChange={(v) => setLang(v as UiLanguage)}
                    options={[
                      { value: "en", label: "English" },
                      { value: "ru", label: "Русский" },
                    ]}
                  />
                </div>

                <div className="field">
                  <label>{t(lang, "theme")}</label>
                  <Dropdown
                    fullWidth
                    value={theme}
                    onChange={(v) => setTheme(v as UiTheme)}
                    options={[
                      { value: "obsidian", label: t(lang, "theme_obsidian"), badge: "dark" },
                      { value: "midnight", label: t(lang, "theme_midnight"), badge: "dark" },
                      { value: "light", label: t(lang, "theme_light"), badge: "light" },
                    ]}
                  />
                </div>

                <div className="field-row">
                  <div className="field">
                    <label>{t(lang, "font_size")} ({fontSize}px)</label>
                    <input
                      type="range"
                      min={12}
                      max={18}
                      step={1}
                      value={fontSize}
                      onChange={(e) => setFontSize(Number(e.target.value))}
                      className="range-input"
                    />
                  </div>
                  <div className="field">
                    <label>{t(lang, "density")}</label>
                    <Dropdown
                      fullWidth
                      value={density}
                      onChange={(v) => setDensity(v as UiDensity)}
                      options={[
                        { value: "comfortable", label: t(lang, "density_comfortable") },
                        { value: "compact", label: t(lang, "density_compact") },
                      ]}
                    />
                  </div>
                </div>

                <Toggle
                  checked={sound}
                  onChange={setSound}
                  label={t(lang, "sound_notifications")}
                />

                <div className="shortcuts-box">
                  <div className="side-label">{t(lang, "shortcuts")}</div>
                  <div className="shortcut-row">
                    <span>{t(lang, "shortcut_palette")}</span>
                    <kbd className="kbd">Ctrl/Cmd + K</kbd>
                  </div>
                  <div className="shortcut-row">
                    <span>{t(lang, "shortcut_inspector")}</span>
                    <kbd className="kbd">Ctrl/Cmd + I</kbd>
                  </div>
                  <div className="shortcut-row">
                    <span>{t(lang, "shortcut_settings")}</span>
                    <kbd className="kbd">Ctrl/Cmd + ,</kbd>
                  </div>
                  <div className="shortcut-row">
                    <span>{t(lang, "shortcut_new")}</span>
                    <kbd className="kbd">Ctrl/Cmd + N</kbd>
                  </div>
                </div>
              </div>
            )}

            {tab === "provider" && (
              <div className="settings-stack">
                <div className="field">
                  <label>{t(lang, "provider")}</label>
                  <Dropdown
                    fullWidth
                    value={provider}
                    onChange={(v) => {
                      const next = v as ProviderPreset;
                      if (next !== provider) {
                        setApiKey("");
                        setClearKey(false);
                      }
                      setProvider(next);
                      setTestRes(null);
                    }}
                    options={[
                      { value: "apirf", label: t(lang, "provider_apirf"), badge: "RUB" },
                      { value: "tokion", label: t(lang, "provider_tokion"), badge: "USD" },
                      { value: "custom", label: t(lang, "provider_custom"), badge: "BYOK" },
                    ]}
                  />
                </div>

                <div className="field">
                  <label>
                    {t(lang, "api_key")}{" "}
                    <span className={config.has_api_key && !clearKey ? "txt-ok" : "txt-warn"}>
                      ({config.has_api_key && !clearKey ? t(lang, "key_configured") : t(lang, "key_not_set")})
                    </span>
                  </label>
                  <div className="key-row">
                    <div className="input-with-icon">
                      <input
                        type={showKey ? "text" : "password"}
                        placeholder={config.has_api_key && !clearKey ? "••••••••••••••••" : "sk-..."}
                        value={apiKey}
                        onChange={(e) => {
                          setApiKey(e.target.value);
                          setClearKey(false);
                        }}
                        autoComplete="off"
                      />
                      <button
                        type="button"
                        className="tiny-icon-btn"
                        onClick={() => setShowKey((x) => !x)}
                        aria-label="Toggle API key visibility"
                      >
                        {showKey ? <EyeOff size={14} /> : <Eye size={14} />}
                      </button>
                    </div>
                    {config.has_api_key && (
                      <button
                        type="button"
                        className="btn-ghost"
                        onClick={() => {
                          setApiKey("");
                          setClearKey(true);
                        }}
                      >
                        {t(lang, "clear_key")}
                      </button>
                    )}
                  </div>
                </div>

                {provider === "custom" && (
                  <>
                    <div className="field">
                      <label>{t(lang, "openai_base")}</label>
                      <input
                        value={openaiUrl}
                        onChange={(e) => {
                          setOpenaiUrl(e.target.value);
                          setApiKey("");
                          setTestRes(null);
                        }}
                        placeholder="https://api.example.com/v1"
                      />
                    </div>
                    <div className="field">
                      <label>{t(lang, "anthropic_base")}</label>
                      <input
                        value={anthropicUrl}
                        onChange={(e) => {
                          setAnthropicUrl(e.target.value);
                          setApiKey("");
                          setTestRes(null);
                        }}
                        placeholder="https://api.example.com/api"
                      />
                    </div>
                  </>
                )}

                <div className="test-conn-row">
                  <button
                    type="button"
                    className="btn-ghost"
                    onClick={handleTest}
                    disabled={testing}
                  >
                    <RefreshCw size={13} className={testing ? "spin" : ""} />
                    {testing ? t(lang, "testing") : t(lang, "test_connection")}
                  </button>
                  {testRes && (
                    <span className={testRes.ok ? "txt-ok" : "txt-err"}>
                      {testRes.message}
                    </span>
                  )}
                </div>

                <div className="field-row">
                  <div className="field">
                    <label>{t(lang, "default_model")}</label>
                    <Dropdown
                      fullWidth
                      searchable
                      allowCustom
                      value={model}
                      options={modelOptions}
                      searchPlaceholder={t(lang, "search_models")}
                      customLabel={t(lang, "custom_model")}
                      onChange={setModel}
                    />
                  </div>
                  <div className="field">
                    <label>{t(lang, "thinking_effort")}</label>
                    <Dropdown
                      fullWidth
                      value={effort}
                      onChange={setEffort}
                      options={[
                        { value: "off", label: t(lang, "effort_off") },
                        { value: "2048", label: t(lang, "effort_low") },
                        { value: "8192", label: t(lang, "effort_medium") },
                        { value: "16384", label: t(lang, "effort_high") },
                      ]}
                    />
                  </div>
                </div>
              </div>
            )}

            {tab === "agent" && (
              <div className="settings-stack">
                <div className="field">
                  <label>{t(lang, "approval_policy")}</label>
                  <Dropdown
                    fullWidth
                    value={policy}
                    onChange={(v) => setPolicy(v as ApprovalPolicy)}
                    options={[
                      { value: "safe", label: t(lang, "policy_safe"), badge: "recommended" },
                      { value: "always_ask", label: t(lang, "policy_always_ask") },
                      { value: "auto_approve", label: t(lang, "policy_auto"), badge: "risky" },
                    ]}
                  />
                </div>

                <Toggle
                  checked={lspEnabled}
                  onChange={setLspEnabled}
                  label={t(lang, "lsp_diagnostics")}
                  description={t(lang, "lsp_desc")}
                />

                <div className="field">
                  <label>
                    {t(lang, "configured_mcp")} ({config.mcp_servers.length})
                  </label>
                  <p className="field-hint">{t(lang, "mcp_edit_hint")}</p>
                  {config.mcp_servers.length > 0 && (
                    <div className="settings-mcp-list">
                      {config.mcp_servers.map((s) => (
                        <div key={s.name} className="cp-item">
                          <span className="mono">
                            {s.name} ({s.transport})
                          </span>
                          <span className={s.enabled ? "txt-ok" : "txt-muted"}>
                            {s.enabled ? "enabled" : "disabled"}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            )}

            {tab === "memory" && (
              <div className="settings-stack">
                {memErr && <div className="banner-err">{memErr}</div>}
                <div className="field">
                  <label>
                    {t(lang, "global_memory")} ({new TextEncoder().encode(globalMem).length} / 32768 B)
                  </label>
                  <p className="field-hint">{t(lang, "global_memory_desc")}</p>
                  <textarea
                    className="memory-textarea mono"
                    value={globalMem}
                    onChange={(e) => setGlobalMem(e.target.value)}
                    placeholder={t(lang, "memory_placeholder")}
                    rows={6}
                  />
                  <div className="mem-actions">
                    <button
                      type="button"
                      className="btn-ghost"
                      disabled={!memLoaded}
                      onClick={() => void handleSaveMemoryScope("global")}
                    >
                      {memSavedScope === "global" ? t(lang, "saved") : t(lang, "memory_save")}
                    </button>
                  </div>
                </div>

                <div className="field">
                  <label>
                    {t(lang, "project_memory")} ({new TextEncoder().encode(projectMem).length} / 32768 B)
                  </label>
                  <p className="field-hint">
                    {workspace ? t(lang, "project_memory_desc") : t(lang, "memory_no_ws")}
                  </p>
                  <textarea
                    className="memory-textarea mono"
                    value={projectMem}
                    onChange={(e) => setProjectMem(e.target.value)}
                    placeholder={t(lang, "memory_placeholder")}
                    disabled={!workspace}
                    rows={6}
                  />
                  <div className="mem-actions">
                    <button
                      type="button"
                      className="btn-ghost"
                      disabled={!workspace || !memLoaded}
                      onClick={() => void handleSaveMemoryScope("project")}
                    >
                      {memSavedScope === "project" ? t(lang, "saved") : t(lang, "memory_save")}
                    </button>
                  </div>
                </div>
              </div>
            )}

            {tab === "updates" && (
              <div className="settings-stack">
                <div className="update-card">
                  <div>
                    <div className="side-label">{t(lang, "current_version")}</div>
                    <div className="version-big">
                      v{localUpdate?.current_version ?? "0.3.0"}
                    </div>
                  </div>
                  <button
                    type="button"
                    className="btn-ghost"
                    onClick={handleCheckUpdates}
                    disabled={checkingUpd}
                  >
                    <RefreshCw size={13} className={checkingUpd ? "spin" : ""} />
                    {checkingUpd ? t(lang, "checking") : t(lang, "check_updates")}
                  </button>
                </div>

                <Toggle
                  checked={autoCheck}
                  onChange={setAutoCheck}
                  label={t(lang, "auto_check_updates")}
                />

                {updErr && <div className="banner-err">{updErr}</div>}

                {localUpdate && !localUpdate.has_update && (
                  <div className="banner-ok">
                    <CheckCircle2 size={14} />
                    <span>{t(lang, "up_to_date")} (v{localUpdate.latest_version})</span>
                  </div>
                )}

                {localUpdate && localUpdate.has_update && (
                  <div className="update-available-box">
                    <div className="update-found-head">
                      <strong>
                        {t(lang, "update_found")}: v{localUpdate.latest_version}
                      </strong>
                      <div className="update-btns">
                        {transportKind === "tauri" && (
                          <button
                            type="button"
                            className="btn"
                            disabled={installingUpd}
                            onClick={handleInstallSigned}
                          >
                            <Download size={13} />
                            {installingUpd
                              ? `${t(lang, "installing_update")}${updPct !== null ? ` ${updPct}%` : ""}`
                              : t(lang, "download_restart")}
                          </button>
                        )}
                        <a
                          href={localUpdate.release_url}
                          target="_blank"
                          rel="noreferrer"
                          className="btn-ghost"
                        >
                          <ExternalLink size={13} />
                          {t(lang, "open_release")}
                        </a>
                      </div>
                    </div>
                    {localUpdate.notes && (
                      <pre className="tool-out">{localUpdate.notes}</pre>
                    )}
                  </div>
                )}

                <div className="field">
                  <label>{t(lang, "cli_update_hint")}</label>
                  <div className="cli-box mono">tokion-code update</div>
                </div>
              </div>
            )}
          </div>

          <div className="settings-footer">
            <button type="button" className="btn-ghost" onClick={onClose}>
              {t(lang, "cancel")}
            </button>
            <button type="button" className="btn" onClick={handleSave} disabled={saving}>
              {saving ? t(lang, "saving") : t(lang, "save")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
