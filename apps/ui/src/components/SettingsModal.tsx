import { useEffect, useRef, useState, type ReactNode } from "react";
import {
  Brain,
  CheckCircle2,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  FileText,
  KeyRound,
  Plus,
  RefreshCw,
  Server,
  Shield,
  SlidersHorizontal,
  Smartphone,
  Trash2,
  X,
} from "lucide-react";
import { t } from "../lib/i18n";
import {
  buildPresetMcpInput,
  maskSecretArgs,
  MCP_CATALOG,
  type McpCatalogPreset,
} from "../lib/mcpCatalog";
import type {
  AccountBalanceInfo,
  AppConfigPublic,
  ApprovalPolicy,
  ConnectionTestResult,
  CustomizationItem,
  CustomizationsBundle,
  DeviceAuthPollResult,
  DeviceAuthStartResult,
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
  UpsertMcpServerInput,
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
  onUpsertMcp: (input: UpsertMcpServerInput) => Promise<void>;
  onToggleMcp: (name: string, enabled: boolean) => Promise<void>;
  onDeleteMcp: (name: string) => Promise<void>;
  onListCustomizations: () => Promise<CustomizationsBundle>;
  onReadCustomization: (kind: string, scope: string, name: string) => Promise<string>;
  onSaveCustomization: (kind: string, scope: string, name: string, content: string) => Promise<CustomizationsBundle>;
  onDeleteCustomization: (kind: string, scope: string, name: string) => Promise<CustomizationsBundle>;
  onCheckUpdates: () => Promise<UpdateCheckResult>;
  onInstallSignedUpdate: (onProgress: (pct: number | null) => void) => Promise<boolean>;
  onStartDeviceAuth?: (provider: ProviderPreset) => Promise<DeviceAuthStartResult>;
  onPollDeviceAuth?: (flowId: string) => Promise<DeviceAuthPollResult>;
  onDeviceAuthComplete?: (cfg: AppConfigPublic, balance: AccountBalanceInfo | null) => void;
  onOpenExternalUrl?: (url: string) => Promise<void>;
  onClose: () => void;
}

function parseKvLines(raw: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const eq = trimmed.indexOf("=");
    if (eq > 0) {
      out[trimmed.slice(0, eq).trim()] = trimmed.slice(eq + 1).trim();
    }
  }
  return out;
}

function parseShellArgs(raw: string): string[] {
  const args: string[] = [];
  let cur = "";
  let quote: "'" | '"' | null = null;
  let escape = false;
  let started = false;
  for (const ch of raw) {
    if (escape) {
      cur += ch;
      escape = false;
      started = true;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escape = true;
      started = true;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      started = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (started) {
        args.push(cur);
        cur = "";
        started = false;
      }
      continue;
    }
    cur += ch;
    started = true;
  }
  if (started) args.push(cur);
  return args;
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
  onUpsertMcp,
  onToggleMcp,
  onDeleteMcp,
  onListCustomizations,
  onReadCustomization,
  onSaveCustomization,
  onDeleteCustomization,
  onCheckUpdates,
  onInstallSignedUpdate,
  onStartDeviceAuth,
  onPollDeviceAuth,
  onDeviceAuthComplete,
  onOpenExternalUrl,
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

  // 1-Click Device Auth state
  const [devAuth, setDevAuth] = useState<DeviceAuthStartResult | null>(null);
  const [devStatus, setDevStatus] = useState<"" | "polling" | "approved" | "expired" | "error">("");
  const [devErr, setDevErr] = useState("");
  const devPollTimerRef = useRef<number | null>(null);
  const devAttemptRef = useRef(0);

  const stopDevicePoll = () => {
    devAttemptRef.current += 1;
    if (devPollTimerRef.current !== null) {
      window.clearTimeout(devPollTimerRef.current);
      devPollTimerRef.current = null;
    }
  };

  useEffect(() => () => stopDevicePoll(), []);

  const handleStartDeviceAuth = async () => {
    if (!onStartDeviceAuth || !onPollDeviceAuth) return;
    stopDevicePoll();
    const attempt = devAttemptRef.current;
    setDevErr("");
    setDevAuth(null);
    setDevStatus("polling");
    try {
      const targetProvider = provider === "tokion" ? "tokion" : "apirf";
      const res = await onStartDeviceAuth(targetProvider);
      if (devAttemptRef.current !== attempt) return;
      setDevAuth(res);
      if (onOpenExternalUrl) {
        void onOpenExternalUrl(res.verification_url).catch(() => {});
      }
      const baseIntervalMs = Math.max(2000, (res.interval_sec || 3) * 1000);
      const deadline = Date.now() + (res.expires_in || 600) * 1000;

      const scheduleNext = (delayMs: number) => {
        if (devAttemptRef.current !== attempt) return;
        devPollTimerRef.current = window.setTimeout(() => {
          void tick();
        }, delayMs);
      };

      const tick = async () => {
        if (devAttemptRef.current !== attempt) return;
        if (Date.now() > deadline) {
          stopDevicePoll();
          setDevStatus("expired");
          return;
        }
        try {
          const poll = await onPollDeviceAuth(res.flow_id);
          if (devAttemptRef.current !== attempt) return;
          if (poll.status === "approved" && poll.config) {
            stopDevicePoll();
            setDevStatus("approved");
            setApiKey("");
            setClearKey(false);
            onDeviceAuthComplete?.(poll.config, poll.balance);
            return;
          }
          if (
            poll.status === "expired" ||
            poll.status === "denied" ||
            poll.status === "consumed"
          ) {
            stopDevicePoll();
            setDevStatus("expired");
            return;
          }
          scheduleNext(poll.status === "slow_down" ? baseIntervalMs * 2 : baseIntervalMs);
        } catch {
          if (devAttemptRef.current !== attempt) return;
          scheduleNext(baseIntervalMs);
        }
      };

      scheduleNext(baseIntervalMs);
    } catch (e) {
      if (devAttemptRef.current !== attempt) return;
      stopDevicePoll();
      setDevStatus("error");
      setDevErr(e instanceof Error ? e.message : String(e));
    }
  };

  // MCP CRUD + 1-click catalog state
  const [mcpName, setMcpName] = useState("");
  const [mcpCatalogSecretTarget, setMcpCatalogSecretTarget] = useState<string | null>(null);
  const [mcpCatalogSecretVal, setMcpCatalogSecretVal] = useState("");

  const handleInstallPreset = async (preset: McpCatalogPreset) => {
    if (config.mcp_servers.some((s) => s.name === preset.id)) {
      return;
    }
    if (preset.envKey && mcpCatalogSecretTarget !== preset.id) {
      setMcpCatalogSecretTarget(preset.id);
      setMcpCatalogSecretVal("");
      setMcpErr("");
      return;
    }
    if (preset.envKey && !mcpCatalogSecretVal.trim()) {
      setMcpErr(t(lang, "mcp_secret_required"));
      return;
    }
    setMcpErr("");
    try {
      await onUpsertMcp(buildPresetMcpInput(preset, workspace, mcpCatalogSecretVal));
      setMcpCatalogSecretTarget(null);
      setMcpCatalogSecretVal("");
    } catch (e) {
      setMcpErr(e instanceof Error ? e.message : String(e));
    }
  };
  const [mcpTransport, setMcpTransport] = useState<"stdio" | "http">("stdio");
  const [mcpCmd, setMcpCmd] = useState("");
  const [mcpArgs, setMcpArgs] = useState("");
  const [mcpUrl, setMcpUrl] = useState("");
  const [mcpEnv, setMcpEnv] = useState("");
  const [mcpHeaders, setMcpHeaders] = useState("");
  const [mcpErr, setMcpErr] = useState("");

  // Rules & Custom Commands CRUD state
  const [customItems, setCustomItems] = useState<CustomizationItem[]>([]);
  const [selectedCustom, setSelectedCustom] = useState<CustomizationItem | null>(null);
  const [customBody, setCustomBody] = useState("");
  const [customErr, setCustomErr] = useState("");
  const [customSaved, setCustomSaved] = useState(false);
  const [customLoading, setCustomLoading] = useState(false);
  const [customLoaded, setCustomLoaded] = useState(false);
  const [newCustomName, setNewCustomName] = useState("");
  const customReqRef = useRef(0);
  const customSaveTimerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (customSaveTimerRef.current !== null) {
        window.clearTimeout(customSaveTimerRef.current);
      }
    },
    []
  );

  useEffect(() => {
    if (tab !== "rules") return;
    let alive = true;
    setCustomErr("");
    void onListCustomizations()
      .then((res) => {
        if (alive) setCustomItems(res.items);
      })
      .catch((e) => {
        if (alive) setCustomErr(e instanceof Error ? e.message : String(e));
      });
    return () => {
      alive = false;
    };
  }, [tab, workspace, onListCustomizations]);

  const openCustomItem = async (item: CustomizationItem) => {
    const reqId = (customReqRef.current += 1);
    setSelectedCustom(item);
    setCustomBody("");
    setCustomErr("");
    setCustomSaved(false);
    setCustomLoading(true);
    setCustomLoaded(false);
    try {
      const content = await onReadCustomization(item.kind, item.scope, item.name);
      if (customReqRef.current !== reqId) return;
      setCustomBody(content);
      setCustomLoaded(true);
    } catch (e) {
      if (customReqRef.current !== reqId) return;
      setCustomErr(e instanceof Error ? e.message : String(e));
      setCustomLoaded(false);
    } finally {
      if (customReqRef.current === reqId) setCustomLoading(false);
    }
  };

  const handleSaveCustom = async () => {
    if (!selectedCustom || customLoading || !customLoaded) return;
    setCustomErr("");
    setCustomSaved(false);
    try {
      const res = await onSaveCustomization(
        selectedCustom.kind,
        selectedCustom.scope,
        selectedCustom.name,
        customBody
      );
      setCustomItems(res.items);
      setCustomSaved(true);
      if (customSaveTimerRef.current !== null) {
        window.clearTimeout(customSaveTimerRef.current);
      }
      customSaveTimerRef.current = window.setTimeout(() => {
        setCustomSaved(false);
        customSaveTimerRef.current = null;
      }, 1600);
    } catch (e) {
      setCustomErr(e instanceof Error ? e.message : String(e));
    }
  };

  const handleDeleteCustom = async (item: CustomizationItem) => {
    setCustomErr("");
    try {
      const res = await onDeleteCustomization(item.kind, item.scope, item.name);
      setCustomItems(res.items);
      if (selectedCustom?.rel_path === item.rel_path) {
        customReqRef.current += 1;
        setSelectedCustom(null);
        setCustomBody("");
        setCustomLoaded(false);
        setCustomLoading(false);
      }
    } catch (e) {
      setCustomErr(e instanceof Error ? e.message : String(e));
    }
  };

  const handleCreateCustom = (kind: "rule" | "command") => {
    const clean = newCustomName.trim();
    if (!clean) return;
    const scope = kind === "rule" ? "project" : workspace ? "project" : "global";
    const existing = customItems.find(
      (i) => i.kind === kind && i.scope === scope && i.name === clean
    );
    if (existing) {
      setNewCustomName("");
      void openCustomItem(existing);
      return;
    }
    const rel_path =
      kind === "rule"
        ? `.tokion/rules/${clean}.md`
        : scope === "project"
        ? `.tokion/commands/${clean}.md`
        : `~/.config/tokion-code/commands/${clean}.md`;
    customReqRef.current += 1;
    setCustomErr("");
    setCustomSaved(false);
    setCustomLoading(false);
    setCustomLoaded(true);
    setSelectedCustom({ kind, scope, name: clean, rel_path, bytes: 0 });
    setCustomBody(
      kind === "rule"
        ? `# ${clean}\n- Guideline 1\n`
        : `# ${clean}\nRun this workflow for $ARGUMENTS.\n`
    );
    setNewCustomName("");
  };

  const handleAddMcp = async () => {
    setMcpErr("");
    try {
      await onUpsertMcp({
        name: mcpName.trim(),
        transport: mcpTransport,
        command: mcpTransport === "stdio" ? mcpCmd.trim() : undefined,
        args: mcpTransport === "stdio" ? parseShellArgs(mcpArgs) : [],
        env: mcpTransport === "stdio" ? parseKvLines(mcpEnv) : {},
        url: mcpTransport === "http" ? mcpUrl.trim() : undefined,
        headers: mcpTransport === "http" ? parseKvLines(mcpHeaders) : {},
        enabled: true,
      });
      setMcpName("");
      setMcpCmd("");
      setMcpArgs("");
      setMcpUrl("");
      setMcpEnv("");
      setMcpHeaders("");
    } catch (e) {
      setMcpErr(e instanceof Error ? e.message : String(e));
    }
  };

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
    { id: "mcp", label: t(lang, "tab_mcp"), icon: <Server size={15} /> },
    { id: "rules", label: t(lang, "tab_rules"), icon: <FileText size={15} /> },
    { id: "memory", label: t(lang, "tab_memory"), icon: <Brain size={15} /> },
    { id: "remote", label: t(lang, "tab_remote"), icon: <Smartphone size={15} /> },
    { id: "updates", label: t(lang, "tab_updates"), icon: <Download size={15} /> },
  ];

  const isLocalProvider = provider === "ollama" || provider === "lm_studio";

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
                        stopDevicePoll();
                        setDevAuth(null);
                        setDevStatus("");
                        setDevErr("");
                        setApiKey("");
                        setClearKey(false);
                      }
                      setProvider(next);
                      setTestRes(null);
                    }}
                    options={[
                      { value: "apirf", label: t(lang, "provider_apirf"), badge: "RUB" },
                      { value: "tokion", label: t(lang, "provider_tokion"), badge: "USD" },
                      { value: "ollama", label: t(lang, "provider_ollama"), badge: "LOCAL" },
                      { value: "lm_studio", label: t(lang, "provider_lm_studio"), badge: "LOCAL" },
                      { value: "custom", label: t(lang, "provider_custom"), badge: "BYOK" },
                    ]}
                  />
                </div>

                {isLocalProvider ? (
                  <div className="banner-ok">{t(lang, "local_no_key")}</div>
                ) : (
                  <>
                    {(provider === "apirf" || provider === "tokion") && onStartDeviceAuth && (
                      <div className="device-auth-box">
                        <div className="device-auth-head">
                          <button
                            type="button"
                            className="btn"
                            disabled={transportKind !== "tauri" || devStatus === "polling"}
                            onClick={() => void handleStartDeviceAuth()}
                          >
                            <ExternalLink size={13} />
                            {t(lang, "device_login_btn")}
                          </button>
                          {devStatus === "polling" && (
                            <button
                              type="button"
                              className="btn-ghost"
                              onClick={() => {
                                stopDevicePoll();
                                setDevStatus("");
                              }}
                            >
                              {t(lang, "cancel")}
                            </button>
                          )}
                        </div>
                        {devStatus === "polling" && devAuth && (
                          <div className="device-auth-wait">
                            <span>{t(lang, "device_login_waiting")}:</span>
                            <code className="device-code-pill">{devAuth.user_code}</code>
                            <button
                              type="button"
                              className="link-btn"
                              onClick={() => void onOpenExternalUrl?.(devAuth.verification_url)}
                            >
                              {devAuth.verification_url}
                            </button>
                          </div>
                        )}
                        {devStatus === "approved" && (
                          <div className="txt-ok" style={{ fontSize: 12 }}>{t(lang, "device_login_ok")}</div>
                        )}
                        {devStatus === "expired" && (
                          <div className="txt-warn" style={{ fontSize: 12 }}>{t(lang, "device_login_expired")}</div>
                        )}
                        {devErr && <div className="txt-err" style={{ fontSize: 12 }}>{devErr}</div>}
                      </div>
                    )}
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
                  </>
                )}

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

            {tab === "mcp" && (
              <div className="settings-stack">
                {mcpErr && <div className="banner-err">{mcpErr}</div>}

                <div className="shortcuts-box">
                  <div className="side-label">{t(lang, "mcp_catalog")}</div>
                  <div className="mcp-catalog-grid">
                    {MCP_CATALOG.map((preset) => {
                      const installed = config.mcp_servers.some((s) => s.name === preset.id);
                      const needsInput = mcpCatalogSecretTarget === preset.id && Boolean(preset.envKey);
                      return (
                        <div key={preset.id} className="mcp-cat-card">
                          <div className="mcp-cat-head">
                            <strong>{preset.title}</strong>
                            {installed && (
                              <span className="dd-badge txt-ok">{t(lang, "mcp_installed")}</span>
                            )}
                          </div>
                          <div className="dd-opt-desc">
                            {lang === "ru" ? preset.descRu : preset.descEn}
                          </div>
                          {needsInput && (
                            <input
                              type="password"
                              value={mcpCatalogSecretVal}
                              onChange={(e) => setMcpCatalogSecretVal(e.target.value)}
                              placeholder={preset.envPlaceholder || preset.envKey}
                              autoComplete="off"
                            />
                          )}
                          <div className="mcp-cat-foot">
                            <button
                              type="button"
                              className={installed ? "btn-ghost" : "btn"}
                              disabled={transportKind !== "tauri" || installed}
                              onClick={() => void handleInstallPreset(preset)}
                            >
                              <Plus size={12} />
                              {installed
                                ? t(lang, "mcp_installed")
                                : needsInput
                                ? t(lang, "save")
                                : t(lang, "mcp_install")}
                            </button>
                            {needsInput && (
                              <button
                                type="button"
                                className="btn-ghost"
                                onClick={() => setMcpCatalogSecretTarget(null)}
                              >
                                {t(lang, "cancel")}
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>

                {config.mcp_servers.length === 0 ? (
                  <p className="field-hint">{t(lang, "mcp_empty")}</p>
                ) : (
                  <div className="settings-mcp-list">
                    {config.mcp_servers.map((s) => (
                      <div key={s.name} className="mcp-row-card">
                        <div className="mcp-row-main">
                          <div className="mcp-row-top">
                            <strong className="mono">{s.name}</strong>
                            <span className="dd-badge">{s.transport}</span>
                            {s.env_keys?.map((k) => (
                              <span key={k} className="dd-badge">{k}</span>
                            ))}
                            {s.header_keys?.map((k) => (
                              <span key={k} className="dd-badge">{k}</span>
                            ))}
                          </div>
                          <div className="dd-opt-desc">
                            {s.transport === "stdio"
                              ? `${s.command ?? ""} ${maskSecretArgs(s.args)}`.trim()
                              : s.url_host ?? ""}
                          </div>
                        </div>
                        <div className="mcp-row-actions">
                          <Toggle
                            checked={s.enabled}
                            onChange={(next) => {
                              setMcpErr("");
                              void onToggleMcp(s.name, next).catch((e) =>
                                setMcpErr(e instanceof Error ? e.message : String(e))
                              );
                            }}
                          />
                          <button
                            type="button"
                            className="tiny-icon-btn danger"
                            title={t(lang, "delete")}
                            disabled={transportKind !== "tauri"}
                            onClick={() => {
                              setMcpErr("");
                              void onDeleteMcp(s.name).catch((e) =>
                                setMcpErr(e instanceof Error ? e.message : String(e))
                              );
                            }}
                          >
                            <Trash2 size={14} />
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}

                <div className="shortcuts-box">
                  <div className="side-label">{t(lang, "mcp_add")}</div>
                  <div className="field-row">
                    <div className="field">
                      <label>{t(lang, "mcp_name")}</label>
                      <input
                        value={mcpName}
                        onChange={(e) => setMcpName(e.target.value)}
                        placeholder="filesystem"
                      />
                    </div>
                    <div className="field">
                      <label>{t(lang, "mcp_transport")}</label>
                      <Dropdown
                        fullWidth
                        value={mcpTransport}
                        onChange={(v) => setMcpTransport(v as "stdio" | "http")}
                        options={[
                          { value: "stdio", label: "stdio (local command)" },
                          { value: "http", label: "http (HTTPS / localhost)" },
                        ]}
                      />
                    </div>
                  </div>
                  {mcpTransport === "stdio" ? (
                    <div className="field-row">
                      <div className="field">
                        <label>{t(lang, "mcp_command")}</label>
                        <input
                          value={mcpCmd}
                          onChange={(e) => setMcpCmd(e.target.value)}
                          placeholder="npx"
                        />
                      </div>
                      <div className="field">
                        <label>{t(lang, "mcp_args")}</label>
                        <input
                          value={mcpArgs}
                          onChange={(e) => setMcpArgs(e.target.value)}
                          placeholder="-y @modelcontextprotocol/server-filesystem ."
                        />
                      </div>
                    </div>
                  ) : (
                    <div className="field">
                      <label>{t(lang, "mcp_url")}</label>
                      <input
                        value={mcpUrl}
                        onChange={(e) => setMcpUrl(e.target.value)}
                        placeholder="https://mcp.example.com/sse"
                      />
                    </div>
                  )}
                  <div className="field">
                    <label>{mcpTransport === "stdio" ? t(lang, "mcp_env") : "HTTP Headers (KEY=value)"}</label>
                    <textarea
                      className="memory-textarea mono"
                      rows={2}
                      value={mcpTransport === "stdio" ? mcpEnv : mcpHeaders}
                      onChange={(e) =>
                        mcpTransport === "stdio"
                          ? setMcpEnv(e.target.value)
                          : setMcpHeaders(e.target.value)
                      }
                      placeholder={
                        mcpTransport === "stdio"
                          ? "API_TOKEN=..."
                          : "Authorization=Bearer ..."
                      }
                    />
                  </div>
                  <div className="mem-actions">
                    <button
                      type="button"
                      className="btn"
                      disabled={
                        transportKind !== "tauri" ||
                        !mcpName.trim() ||
                        (mcpTransport === "stdio" ? !mcpCmd.trim() : !mcpUrl.trim())
                      }
                      onClick={() => void handleAddMcp()}
                    >
                      <Plus size={13} />
                      {t(lang, "mcp_add")}
                    </button>
                  </div>
                </div>
              </div>
            )}

            {tab === "rules" && (
              <div className="rules-layout">
                <div className="rules-list">
                  <div className="rules-new-row">
                    <input
                      className="search-input"
                      style={{ paddingLeft: 8 }}
                      value={newCustomName}
                      onChange={(e) => setNewCustomName(e.target.value)}
                      placeholder="name"
                    />
                    <div className="rules-new-btns">
                      <button
                        type="button"
                        className="btn-ghost"
                        disabled={!workspace || !newCustomName.trim()}
                        onClick={() => handleCreateCustom("rule")}
                      >
                        {t(lang, "rules_new_rule")}
                      </button>
                      <button
                        type="button"
                        className="btn-ghost"
                        disabled={!newCustomName.trim()}
                        onClick={() => handleCreateCustom("command")}
                      >
                        {t(lang, "rules_new_cmd")}
                      </button>
                    </div>
                  </div>
                  {customItems.map((item) => (
                    <button
                      key={`${item.scope}-${item.kind}-${item.name}`}
                      type="button"
                      className={`diff-file-btn ${selectedCustom?.rel_path === item.rel_path ? "active" : ""}`}
                      onClick={() => void openCustomItem(item)}
                    >
                      <span className="dd-badge">{item.kind}</span>
                      <span className="diff-file-name">{item.name}</span>
                    </button>
                  ))}
                </div>
                <div className="rules-editor">
                  {customErr && <div className="banner-err">{customErr}</div>}
                  {!selectedCustom ? (
                    <p className="field-hint">{t(lang, "rules_select_hint")}</p>
                  ) : (
                    <>
                      <div className="viewer-header" style={{ padding: "6px 0", background: "transparent" }}>
                        <span className="mono">{selectedCustom.rel_path}</span>
                        <div className="update-btns">
                          {selectedCustom.kind !== "agents" && (
                            <button
                              type="button"
                              className="btn-ghost"
                              onClick={() => void handleDeleteCustom(selectedCustom)}
                            >
                              <Trash2 size={12} />
                              {t(lang, "delete")}
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn"
                            disabled={transportKind !== "tauri" || customLoading || !customLoaded}
                            onClick={() => void handleSaveCustom()}
                          >
                            {customSaved ? t(lang, "saved") : t(lang, "save")}
                          </button>
                        </div>
                      </div>
                      <textarea
                        className="memory-textarea mono"
                        style={{ flex: 1, minHeight: 280 }}
                        disabled={customLoading || !customLoaded}
                        value={customBody}
                        onChange={(e) => setCustomBody(e.target.value)}
                      />
                    </>
                  )}
                </div>
              </div>
            )}

            {tab === "remote" && (
              <div className="settings-stack">
                <div className="shortcuts-box">
                  <div className="side-label">{t(lang, "remote_title")}</div>
                  <p className="field-hint">{t(lang, "remote_desc")}</p>
                  <div className="field">
                    <label>1. Start 24/7 daemon with zero-knowledge E2E relay</label>
                    <div className="cli-box mono">tokion-code serve --workspace /path/to/repo</div>
                  </div>
                  <div className="field">
                    <label>2. Pair phone (QR / 5-min one-time URI)</label>
                    <div className="cli-box mono">tokion-code pair</div>
                  </div>
                  <div className="field">
                    <label>3. Install background service (systemd / launchd)</label>
                    <div className="cli-box mono">tokion-code install-service --write</div>
                  </div>
                  <div className="update-btns">
                    <a
                      href="https://apirf.ru/code/app"
                      target="_blank"
                      rel="noreferrer"
                      className="btn-ghost"
                    >
                      <ExternalLink size={13} />
                      apirf.ru/code/app
                    </a>
                    <a
                      href="https://tokion.io/code/app"
                      target="_blank"
                      rel="noreferrer"
                      className="btn-ghost"
                    >
                      <ExternalLink size={13} />
                      tokion.io/code/app
                    </a>
                  </div>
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
