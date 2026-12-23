import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Download,
  FolderOpen,
  GitCompare,
  MessageSquare,
  PanelRight,
  Plus,
  Settings,
  Sparkles,
  SunMoon,
} from "lucide-react";
import { ActivityRail } from "./components/ActivityRail";
import { ApprovalModal } from "./components/ApprovalModal";
import { ChatPane } from "./components/ChatPane";
import { DiffPane, parseStatusLines } from "./components/DiffPane";
import { FileViewerPane } from "./components/FileViewerPane";
import { InspectorPanel } from "./components/InspectorPanel";
import { SettingsModal } from "./components/SettingsModal";
import { Sidebar } from "./components/Sidebar";
import { TerminalPane } from "./components/TerminalPane";
import { TopBar } from "./components/TopBar";
import { WorktreeDashboard } from "./components/WorktreeDashboard";
import { CommandPalette, type PaletteAction } from "./components/ui/CommandPalette";
import { t } from "./lib/i18n";
import { applyDaemonEventToChat, hydrateMessagesToChat } from "./lib/reducer";
import { createTransport } from "./lib/transport";
import type {
  AccountBalanceInfo,
  AgentMode,
  AppConfigPublic,
  ApprovalRequest,
  CenterView,
  ChatEntry,
  CheckpointInfo,
  DiffResult,
  ImageAttachment,
  ModelInfo,
  SaveConfigInput,
  SessionStatus,
  SessionSummary,
  SettingsTab,
  SidebarTab,
  SlashCommandInfo,
  TodoItem,
  UpdateCheckResult,
  WorkspaceContextInfo,
  WorkspaceFileContent,
} from "./types";

const DEFAULT_CONFIG: AppConfigPublic = {
  provider: "apirf",
  has_api_key: false,
  custom_openai_base_url: "",
  custom_anthropic_base_url: "",
  default_model: "claude-sonnet-5.5",
  approval_policy: "safe",
  lsp_enabled: true,
  thinking_budget: null,
  last_workspace: "",
  recent_workspaces: [],
  ui_language: "en",
  ui_theme: "obsidian",
  ui_font_size: 14,
  ui_density: "comfortable",
  auto_check_updates: true,
  sound_notifications: false,
  mcp_servers: [],
};

const EMPTY_CONTEXT: WorkspaceContextInfo = {
  git_branch: null,
  instruction_files: [],
  lsp_servers: [],
  mcp_count: 0,
};

function playChime() {
  try {
    const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
    if (!AudioCtx) return;
    const ctx = new AudioCtx();
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.type = "sine";
    osc.frequency.value = 660;
    gain.gain.value = 0.04;
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start();
    osc.stop(ctx.currentTime + 0.11);
  } catch {
    // Ignore audio errors on headless environments.
  }
}

export function App() {
  const transport = useMemo(() => createTransport(), []);
  const [config, setConfig] = useState<AppConfigPublic>(DEFAULT_CONFIG);
  const [workspace, setWorkspace] = useState("");
  const [models, setModels] = useState<ModelInfo[]>([]);
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [entries, setEntries] = useState<ChatEntry[]>([]);
  const [todos, setTodos] = useState<TodoItem[]>([]);
  const [checkpoints, setCheckpoints] = useState<CheckpointInfo[]>([]);
  const [context, setContext] = useState<WorkspaceContextInfo>(EMPTY_CONTEXT);
  const [mode, setMode] = useState<AgentMode>("build");
  const [model, setModel] = useState("claude-sonnet-5.5");
  const [status, setStatus] = useState<SessionStatus>("idle");
  const [tokens, setTokens] = useState({ in: 0, out: 0, cached: 0 });
  const [view, setView] = useState<CenterView>("chat");
  const [diff, setDiff] = useState<DiffResult>({ status: "", diff: "" });
  const [diffWorkspace, setDiffWorkspace] = useState("");
  const [openFile, setOpenFile] = useState<WorkspaceFileContent | null>(null);
  const [highlightLine, setHighlightLine] = useState<number | null>(null);
  const [slashCommands, setSlashCommands] = useState<SlashCommandInfo[]>([]);
  const [pendingMention, setPendingMention] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [sidebarTab, setSidebarTab] = useState<SidebarTab>("sessions");
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [approvals, setApprovals] = useState<ApprovalRequest[]>([]);
  const [balance, setBalance] = useState<AccountBalanceInfo | null>(null);
  const [draftsByKey, setDraftsByKey] = useState<Record<string, string>>({});
  const [imagesByKey, setImagesByKey] = useState<Record<string, ImageAttachment[]>>({});

  const activeIdRef = useRef<string | null>(null);
  const workspaceRef = useRef("");
  const providerRef = useRef<AppConfigPublic["provider"]>(config.provider);
  const loadGenRef = useRef(0);
  const metaGenRef = useRef(0);
  const fileGenRef = useRef(0);
  const balanceGenRef = useRef(0);
  const soundRef = useRef(false);
  activeIdRef.current = activeSessionId;
  workspaceRef.current = workspace;
  providerRef.current = config.provider;
  soundRef.current = config.sound_notifications;

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeSessionId) ?? null,
    [sessions, activeSessionId]
  );
  const effectiveWorkspace = activeSession?.workspace || workspace;
  const effectiveWorkspaceRef = useRef("");
  effectiveWorkspaceRef.current = effectiveWorkspace;

  const lang = config.ui_language;
  const changedFiles = useMemo(() => parseStatusLines(diff.status), [diff.status]);
  const draftKey = activeSessionId || workspace || "none";
  const currentDraft = draftsByKey[draftKey] ?? "";
  const currentImages = imagesByKey[draftKey] ?? [];

  const handleGetMemory = useCallback(
    () => transport.getMemory(workspace || undefined),
    [transport, workspace]
  );
  const handleSaveMemory = useCallback(
    (scope: "global" | "project", content: string) =>
      transport.saveMemory(scope, scope === "project" ? workspace : null, content),
    [transport, workspace]
  );
  const handleSearchFiles = useCallback(
    (q: string) => transport.searchWorkspaceFiles(workspace, q),
    [transport, workspace]
  );
  const handleListCustomizations = useCallback(
    () => transport.listCustomizations(workspace || undefined),
    [transport, workspace]
  );
  const handleReadCustomization = useCallback(
    (kind: string, scope: string, name: string) =>
      transport.readCustomization(kind, scope, name, workspace || undefined),
    [transport, workspace]
  );
  const handleSubscribeTerminal = useCallback(
    (cb: Parameters<typeof transport.subscribeTerminal>[0]) => transport.subscribeTerminal(cb),
    [transport]
  );
  const handleSubscribePty = useCallback(
    (cb: Parameters<typeof transport.subscribePty>[0]) => transport.subscribePty(cb),
    [transport]
  );
  const handleSpawnPty = useCallback(
    (ws: string, cols: number, rows: number) => transport.spawnPty(ws, cols, rows),
    [transport]
  );
  const handleWritePty = useCallback(
    (ptyId: string, dataB64: string) => transport.writePty(ptyId, dataB64),
    [transport]
  );
  const handleResizePty = useCallback(
    (ptyId: string, cols: number, rows: number) => transport.resizePty(ptyId, cols, rows),
    [transport]
  );
  const handleKillPty = useCallback(
    (ptyId: string) => transport.killPty(ptyId),
    [transport]
  );
  const refreshBalance = useCallback((overrideProvider?: AppConfigPublic["provider"]) => {
    if (transport.kind !== "tauri") return;
    const bgen = (balanceGenRef.current += 1);
    const expectedProvider = overrideProvider ?? providerRef.current;
    void transport
      .getAccountBalance()
      .then((b) => {
        if (balanceGenRef.current !== bgen || providerRef.current !== expectedProvider) return;
        if (b && b.provider !== expectedProvider) {
          setBalance(null);
          return;
        }
        setBalance(b);
      })
      .catch(() => {
        if (balanceGenRef.current !== bgen || providerRef.current !== expectedProvider) return;
        setBalance(null);
      });
  }, [transport]);

  // Apply theme, density, language, and font size to document root for global CSS tokens.
  useEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = config.ui_theme;
    root.dataset.density = config.ui_density;
    root.lang = config.ui_language;
    root.style.setProperty("--ui-font-size", `${config.ui_font_size}px`);
  }, [config.ui_theme, config.ui_density, config.ui_font_size, config.ui_language]);

  const listDir = useCallback(
    (ws: string, relPath: string) => transport.listWorkspaceDir(ws, relPath),
    [transport]
  );

  const refreshWorkspaceMeta = useCallback(
    async (ws: string) => {
      const mgen = (metaGenRef.current += 1);
      if (!ws) {
        setContext(EMPTY_CONTEXT);
        setDiff({ status: "", diff: "" });
        setDiffWorkspace("");
        return;
      }
      const [ctx, d, cmds] = await Promise.all([
        transport.getWorkspaceContext(ws).catch(() => EMPTY_CONTEXT),
        transport.getDiff(ws).catch(() => ({ status: "", diff: "" })),
        transport.listSlashCommands(ws).catch(() => []),
      ]);
      if (metaGenRef.current !== mgen || effectiveWorkspaceRef.current !== ws) return;
      setContext(ctx);
      setDiff(d);
      setDiffWorkspace(ws);
      setSlashCommands(cmds);
    },
    [transport]
  );

  const handleSaveCustomization = useCallback(
    async (kind: string, scope: string, name: string, content: string) => {
      const res = await transport.saveCustomization(
        kind,
        scope,
        name,
        scope === "project" ? workspace : null,
        content
      );
      if (workspace) void refreshWorkspaceMeta(workspace);
      return res;
    },
    [transport, workspace, refreshWorkspaceMeta]
  );

  const handleDeleteCustomization = useCallback(
    async (kind: string, scope: string, name: string) => {
      const res = await transport.deleteCustomization(
        kind,
        scope,
        name,
        scope === "project" ? workspace : null
      );
      if (workspace) void refreshWorkspaceMeta(workspace);
      return res;
    },
    [transport, workspace, refreshWorkspaceMeta]
  );

  const loadWorkspaceSessions = useCallback(
    async (ws: string) => {
      const gen = (loadGenRef.current += 1);
      fileGenRef.current += 1;
      setSessions([]);
      setActiveSessionId(null);
      setEntries([]);
      setCheckpoints([]);
      setTodos([]);
      setOpenFile(null);
      setContext(EMPTY_CONTEXT);
      setDiff({ status: "", diff: "" });
      setDiffWorkspace("");
      setStatus("idle");
      if (!ws) return;
      void refreshWorkspaceMeta(ws);
      const list = await transport.listSessions(ws).catch(() => []);
      if (loadGenRef.current !== gen) return;
      setSessions(list);
      if (list.length > 0) {
        const first = list[0];
        setActiveSessionId(first.id);
        setMode(first.mode);
        if (first.model) setModel(first.model);
        setStatus(first.status);
        setTokens({
          in: first.input_tokens,
          out: first.output_tokens,
          cached: first.cached_tokens,
        });
        if (first.workspace && first.workspace !== ws) {
          effectiveWorkspaceRef.current = first.workspace;
          void refreshWorkspaceMeta(first.workspace);
        }
        const [msgs, cps, tds] = await Promise.all([
          transport.getMessages(first.id).catch(() => []),
          transport.getCheckpoints(first.id).catch(() => []),
          transport.getTodos(first.id).catch(() => []),
        ]);
        if (loadGenRef.current !== gen) return;
        setEntries(hydrateMessagesToChat(msgs));
        setCheckpoints(cps);
        setTodos(tds);
      }
    },
    [transport, refreshWorkspaceMeta]
  );

  useEffect(() => {
    let mounted = true;
    (async () => {
      const cfg = await transport.getConfig().catch(() => DEFAULT_CONFIG);
      if (!mounted) return;
      setConfig(cfg);
      setModel(cfg.default_model || "claude-sonnet-5.5");
      if (cfg.last_workspace) {
        setWorkspace(cfg.last_workspace);
        workspaceRef.current = cfg.last_workspace;
        effectiveWorkspaceRef.current = cfg.last_workspace;
        await loadWorkspaceSessions(cfg.last_workspace);
      }
      const list = await transport.listModels().catch(() => []);
      if (mounted) setModels(list);
      if (mounted && transport.kind === "tauri") {
        providerRef.current = cfg.provider;
        refreshBalance(cfg.provider);
      }
      if (mounted && cfg.auto_check_updates && transport.kind === "tauri") {
        transport
          .checkReleaseUpdate()
          .then((res) => {
            if (mounted) setUpdateInfo(res);
          })
          .catch(() => {});
      }
    })();
    return () => {
      mounted = false;
    };
  }, [transport, loadWorkspaceSessions]);

  useEffect(() => {
    let cancelled = false;
    let unsub: (() => void) | undefined;
    transport
      .subscribeEvents((ev) => {
        if (cancelled) return;
        if (ev.type === "session_created") {
          const normCur = workspaceRef.current.replace(/[\\/]+$/, "");
          const normEv = ev.session.workspace.replace(/[\\/]+$/, "");
          const inWorktree =
            normEv.startsWith(`${normCur}/.tokion-worktrees/`) ||
            normEv.startsWith(`${normCur}\\.tokion-worktrees\\`);
          // Strictly isolate to native agent sessions belonging to the active workspace (or its worktrees).
          if (ev.session.agent !== "native" || !normCur || (normEv !== normCur && !inWorktree)) {
            return;
          }
          setSessions((prev) => [ev.session, ...prev.filter((s) => s.id !== ev.session.id)]);
          return;
        }
        if (ev.type === "session_status_changed") {
          setSessions((prev) =>
            prev.map((s) => (s.id === ev.session_id ? { ...s, status: ev.status } : s))
          );
          if (ev.status === "completed") {
            refreshBalance();
          }
          if (ev.session_id === activeIdRef.current) {
            setStatus(ev.status);
            if (soundRef.current && (ev.status === "completed" || ev.status === "failed")) {
              playChime();
            }
          }
        }
        if (ev.type === "mode_changed") {
          setSessions((prev) =>
            prev.map((s) => (s.id === ev.session_id ? { ...s, mode: ev.mode } : s))
          );
          if (ev.session_id === activeIdRef.current) setMode(ev.mode);
        }
        if (ev.type === "usage_updated") {
          setSessions((prev) =>
            prev.map((s) =>
              s.id === ev.session_id
                ? {
                    ...s,
                    input_tokens: ev.input_tokens,
                    output_tokens: ev.output_tokens,
                    cached_tokens: ev.cached_tokens,
                  }
                : s
            )
          );
          if (ev.session_id === activeIdRef.current) {
            setTokens({
              in: ev.input_tokens,
              out: ev.output_tokens,
              cached: ev.cached_tokens,
            });
          }
        }
        if (ev.type === "checkpoint_created" && ev.session_id === activeIdRef.current) {
          setCheckpoints((prev) => [ev.checkpoint, ...prev]);
        }
        if (ev.type === "todo_updated" && ev.session_id === activeIdRef.current) {
          setTodos(ev.todos);
        }
        if (ev.type === "diff_updated" && ev.session_id === activeIdRef.current) {
          metaGenRef.current += 1;
          setDiff({ status: ev.status, diff: ev.diff });
          setDiffWorkspace(effectiveWorkspaceRef.current);
        }
        if (ev.type === "approval_requested") {
          setApprovals((prev) => [...prev, ev.request]);
          if (ev.request.session_id === activeIdRef.current) {
            setStatus("waiting_approval");
          }
          if (soundRef.current) playChime();
        }
        if (ev.type === "approval_resolved") {
          setApprovals((prev) => prev.filter((r) => r.id !== ev.decision.request_id));
        }
        if (activeIdRef.current) {
          setEntries((prev) => applyDaemonEventToChat(prev, ev, activeIdRef.current!));
        }
      })
      .then((fn) => {
        if (cancelled) fn();
        else unsub = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      if (unsub) unsub();
    };
  }, [transport, refreshBalance]);

  const openSettings = useCallback((initial: SettingsTab = "general") => {
    setSettingsTab(initial);
    setSettingsOpen(true);
  }, []);

  const handleSelectWorkspace = useCallback(
    async (picked: string) => {
      if (!picked) return;
      setWorkspace(picked);
      workspaceRef.current = picked;
      effectiveWorkspaceRef.current = picked;
      const loadTask = loadWorkspaceSessions(picked);
      if (transport.kind === "tauri") {
        const updated = await transport
          .saveConfig({ provider: config.provider, last_workspace: picked })
          .catch(() => null);
        if (updated) setConfig(updated);
      }
      await loadTask;
    },
    [transport, config.provider, loadWorkspaceSessions]
  );

  const handlePickWorkspace = useCallback(async () => {
    const picked = await transport.pickWorkspace();
    if (picked) await handleSelectWorkspace(picked);
  }, [transport, handleSelectWorkspace]);

  const handleNewSession = useCallback(async () => {
    if (!workspace) return;
    const s = await transport.createSession(workspace, mode, model);
    setSessions((prev) => [s, ...prev.filter((x) => x.id !== s.id)]);
    setActiveSessionId(s.id);
    setEntries([]);
    setTodos([]);
    setCheckpoints([]);
    setStatus("idle");
    setTokens({ in: 0, out: 0, cached: 0 });
    setView("chat");
  }, [transport, workspace, mode, model]);

  // Global keyboard shortcuts (Ctrl/Cmd+K, Ctrl/Cmd+I, Ctrl/Cmd+,, Ctrl/Cmd+N).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (settingsOpen || paletteOpen || approvals.length > 0) {
        if (e.key === "Escape") {
          if (paletteOpen) setPaletteOpen(false);
          else if (settingsOpen) setSettingsOpen(false);
        }
        return;
      }
      const mod = e.metaKey || e.ctrlKey;
      if (!mod) return;
      const k = e.key.toLowerCase();
      if (k === "k") {
        e.preventDefault();
        setPaletteOpen(true);
      } else if (k === "i") {
        e.preventDefault();
        setInspectorOpen((x) => !x);
      } else if (e.key === ",") {
        e.preventDefault();
        openSettings("general");
      } else if (k === "n" && workspace) {
        e.preventDefault();
        void handleNewSession();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [openSettings, handleNewSession, workspace, settingsOpen, paletteOpen, approvals.length]);

  const handleSelectSession = async (s: SessionSummary) => {
    const gen = (loadGenRef.current += 1);
    setActiveSessionId(s.id);
    setMode(s.mode);
    if (s.model) setModel(s.model);
    setStatus(s.status);
    setTokens({ in: s.input_tokens, out: s.output_tokens, cached: s.cached_tokens });
    const [msgs, cps, tds] = await Promise.all([
      transport.getMessages(s.id).catch(() => []),
      transport.getCheckpoints(s.id).catch(() => []),
      transport.getTodos(s.id).catch(() => []),
    ]);
    if (loadGenRef.current !== gen) return;
    setEntries(hydrateMessagesToChat(msgs));
    setCheckpoints(cps);
    setTodos(tds);
    setView("chat");
    const nextWs = s.workspace || workspaceRef.current;
    if (nextWs !== effectiveWorkspaceRef.current) {
      setDiff({ status: "", diff: "" });
      setDiffWorkspace("");
    }
    effectiveWorkspaceRef.current = nextWs;
    if (s.workspace) {
      void refreshWorkspaceMeta(s.workspace);
    }
  };

  const handleRenameSession = async (id: string, title: string) => {
    const updated = await transport.renameSession(id, title).catch(() => null);
    if (!updated) return;
    setSessions((prev) => prev.map((s) => (s.id === id ? { ...s, title: updated.title } : s)));
  };

  const handleDeleteSession = async (id: string) => {
    try {
      await transport.deleteSession(id);
    } catch (e) {
      setEntries((prev) => [
        ...prev,
        {
          kind: "system",
          id: `del_err_${Date.now()}`,
          text: `[${t(lang, "error_prefix")}] ${e instanceof Error ? e.message : String(e)}`,
        },
      ]);
      return;
    }
    setSessions((prev) => prev.filter((s) => s.id !== id));
    if (activeSessionId === id) {
      setActiveSessionId(null);
      setEntries([]);
      setCheckpoints([]);
      setTodos([]);
      setStatus("idle");
      setTokens({ in: 0, out: 0, cached: 0 });
    }
  };

  const handleOpenFile = async (relPath: string, line?: number) => {
    const requestedWs = effectiveWorkspace;
    if (!requestedWs) return;
    const fgen = (fileGenRef.current += 1);
    try {
      const content = await transport.readWorkspaceFile(requestedWs, relPath);
      if (fileGenRef.current !== fgen || effectiveWorkspaceRef.current !== requestedWs) return;
      setOpenFile(content);
      setHighlightLine(line ?? null);
      setView("file");
    } catch (e) {
      if (fileGenRef.current !== fgen) return;
      setEntries((prev) => [
        ...prev,
        {
          kind: "system",
          id: `file_err_${Date.now()}`,
          text: `[${t(lang, "error_prefix")}] ${e instanceof Error ? e.message : String(e)}`,
        },
      ]);
      setView("chat");
    }
  };

  const handleSend = async (text: string, images: ImageAttachment[] = []) => {
    if (!workspace) return;
    const targetDraftKey = draftKey;
    const tempEntryId = `u_${Date.now()}`;
    let sid = activeSessionId;
    let addedTemp = false;
    try {
      if (!sid) {
        const created = await transport.createSession(workspace, mode, model);
        sid = created.id;
        setActiveSessionId(sid);
        setSessions((prev) => [created, ...prev.filter((x) => x.id !== created.id)]);
      }
      if (!text.startsWith("/")) {
        addedTemp = true;
        setEntries((prev) => [
          ...prev,
          {
            kind: "user",
            id: tempEntryId,
            text,
            images: images.length > 0 ? images : undefined,
          },
        ]);
        setSessions((prev) =>
          prev.map((s) =>
            s.id === sid && s.title === "New session"
              ? { ...s, title: (text || "[Image]").slice(0, 48) }
              : s
          )
        );
      }
      setView("chat");
      await transport.sendPrompt(sid, text, images);
      setDraftsByKey((prev) => ({ ...prev, [targetDraftKey]: "" }));
      setImagesByKey((prev) => ({ ...prev, [targetDraftKey]: [] }));
    } catch (e) {
      if (addedTemp) {
        setEntries((prev) => prev.filter((en) => en.id !== tempEntryId));
      }
      setEntries((prev) => [
        ...prev,
        {
          kind: "system",
          id: `send_err_${Date.now()}`,
          text: `[${t(lang, "error_prefix")}] ${e instanceof Error ? e.message : String(e)}`,
        },
      ]);
    }
  };

  const handleCancel = async () => {
    if (activeSessionId) {
      await transport.cancelSession(activeSessionId);
    }
  };

  const handleChangeMode = async (m: AgentMode) => {
    setMode(m);
    if (activeSessionId) {
      await transport.setMode(activeSessionId, m).catch(() => {});
    }
  };

  const handleChangeModel = async (m: string) => {
    setModel(m);
    if (activeSessionId) {
      await transport.sendPrompt(activeSessionId, `/model ${m}`).catch(() => {});
    }
  };

  const handleUndo = async (cpId: string) => {
    if (!activeSessionId) return;
    await transport.undoCheckpoint(activeSessionId, cpId);
    if (effectiveWorkspace) void refreshWorkspaceMeta(effectiveWorkspace);
  };

  const handleRefreshDiff = async () => {
    const requestedWs = effectiveWorkspace;
    if (!requestedWs) return;
    const mgen = (metaGenRef.current += 1);
    const d = await transport.getDiff(requestedWs).catch(() => ({ status: "", diff: "" }));
    if (metaGenRef.current !== mgen || effectiveWorkspaceRef.current !== requestedWs) return;
    setDiff(d);
    setDiffWorkspace(requestedWs);
  };

  const handleApplyDiffHunk = async (patch: string, action: "stage" | "revert") => {
    const requestedWs = effectiveWorkspace;
    if (!requestedWs || diffWorkspace !== requestedWs) return;
    const d = await transport.applyDiffHunk(requestedWs, patch, action);
    if (effectiveWorkspaceRef.current !== requestedWs) return;
    metaGenRef.current += 1;
    setDiff(d);
    setDiffWorkspace(requestedWs);
  };

  const handleLaunchWorktreeTask = async (slug: string, initialPrompt: string) => {
    const targetWs = workspace;
    if (!targetWs) return;
    const gen = loadGenRef.current;
    const created = await transport.createWorktreeSession(targetWs, slug, null, mode, model);
    if (workspaceRef.current !== targetWs || loadGenRef.current !== gen) return;
    setSessions((prev) => [created, ...prev.filter((s) => s.id !== created.id)]);
    await handleSelectSession(created);
    const trimmed = initialPrompt.trim();
    if (trimmed && activeIdRef.current === created.id) {
      setEntries((prev) => [
        ...prev,
        { kind: "user", id: `wt_u_${Date.now()}`, text: trimmed },
      ]);
      try {
        await transport.sendPrompt(created.id, trimmed);
      } catch (e) {
        setEntries((prev) => [
          ...prev,
          {
            kind: "system",
            id: `wt_err_${Date.now()}`,
            text: `[${t(lang, "error_prefix")}] ${e instanceof Error ? e.message : String(e)}`,
          },
        ]);
      }
    }
  };

  const handleSaveConfig = async (input: SaveConfigInput) => {
    const authChanged =
      input.provider !== config.provider || Boolean(input.clear_api_key) || Boolean(input.api_key);
    const updated = await transport.saveConfig(input);
    providerRef.current = updated.provider;
    setConfig(updated);
    if (updated.default_model) setModel(updated.default_model);
    if (authChanged) {
      balanceGenRef.current += 1;
      setBalance(null);
    }
    const list = await transport.listModels().catch(() => []);
    if (providerRef.current === updated.provider && list.length > 0) setModels(list);
    refreshBalance(updated.provider);
  };

  const handleCreateWorktree = async (slug: string) => {
    const targetWs = workspace;
    if (!targetWs) return;
    const gen = loadGenRef.current;
    const created = await transport.createWorktreeSession(targetWs, slug, null, mode, model);
    if (workspaceRef.current !== targetWs || loadGenRef.current !== gen) return;
    setSessions((prev) => [created, ...prev.filter((s) => s.id !== created.id)]);
    await handleSelectSession(created);
  };

  const handleRemoveWorktree = async (slug: string, force: boolean) => {
    const targetWs = workspace;
    if (!targetWs) return;
    await transport.removeWorktree(targetWs, slug, force);
    if (workspaceRef.current === targetWs) {
      await loadWorkspaceSessions(targetWs);
    }
  };

  const handleApproval = async (approved: boolean, remember: boolean) => {
    const cur = approvals[0];
    if (!cur) return;
    await transport.resolveApproval({
      request_id: cur.id,
      approved,
      remember_for_session: remember,
      decided_by: "desktop-ui",
    });
    setApprovals((prev) => prev.filter((r) => r.id !== cur.id));
  };

  const paletteActions: PaletteAction[] = useMemo(() => {
    const nextTheme =
      config.ui_theme === "obsidian"
        ? "midnight"
        : config.ui_theme === "midnight"
        ? "light"
        : "obsidian";
    return [
      {
        id: "new-chat",
        group: t(lang, "conversations"),
        label: t(lang, "new_conversation"),
        shortcut: "Ctrl+N",
        icon: <Plus size={14} />,
        run: () => void handleNewSession(),
      },
      {
        id: "open-ws",
        group: t(lang, "explorer"),
        label: t(lang, "open_folder"),
        icon: <FolderOpen size={14} />,
        run: () => void handlePickWorkspace(),
      },
      {
        id: "view-chat",
        group: "View",
        label: t(lang, "chat"),
        icon: <MessageSquare size={14} />,
        run: () => setView("chat"),
      },
      {
        id: "view-diff",
        group: "View",
        label: t(lang, "live_git_diff"),
        icon: <GitCompare size={14} />,
        run: () => {
          setView("diff");
          void handleRefreshDiff();
        },
      },
      {
        id: "toggle-insp",
        group: "View",
        label: t(lang, "inspector"),
        shortcut: "Ctrl+I",
        icon: <PanelRight size={14} />,
        run: () => setInspectorOpen((x) => !x),
      },
      {
        id: "cycle-theme",
        group: t(lang, "settings"),
        label: `${t(lang, "theme")} → ${nextTheme}`,
        icon: <SunMoon size={14} />,
        run: () => {
          void handleSaveConfig({ provider: config.provider, ui_theme: nextTheme });
        },
      },
      {
        id: "toggle-lang",
        group: t(lang, "settings"),
        label: `${t(lang, "language")} → ${lang === "en" ? "Русский" : "English"}`,
        icon: <Sparkles size={14} />,
        run: () => {
          void handleSaveConfig({
            provider: config.provider,
            ui_language: lang === "en" ? "ru" : "en",
          });
        },
      },
      {
        id: "open-settings",
        group: t(lang, "settings"),
        label: t(lang, "settings_title"),
        shortcut: "Ctrl+,",
        icon: <Settings size={14} />,
        run: () => openSettings("general"),
      },
      {
        id: "check-updates",
        group: t(lang, "settings"),
        label: t(lang, "check_updates"),
        icon: <Download size={14} />,
        run: () => openSettings("updates"),
      },
      ...sessions.slice(0, 8).map((s) => ({
        id: `sess-${s.id}`,
        group: t(lang, "conversations"),
        label: s.title || "Untitled",
        icon: <MessageSquare size={13} />,
        run: () => void handleSelectSession(s),
      })),
    ];
  }, [lang, config.provider, config.ui_theme, sessions, openSettings, handleNewSession, handlePickWorkspace]);

  const handleCycleThinkingEffort = () => {
    const order: (number | null)[] = [null, 2048, 8192, 16384];
    const curIdx = order.indexOf(config.thinking_budget);
    const next = order[(curIdx + 1) % order.length];
    void handleSaveConfig({
      provider: config.provider,
      thinking_budget: next,
      clear_thinking_budget: next === null,
    });
  };

  const activeContextWindow =
    models.find((m) => m.id === model)?.context_window ?? 128_000;

  const currentApproval = settingsOpen ? null : approvals[0] ?? null;
  const approvalSessionLabel = currentApproval
    ? (() => {
        const s = sessions.find((x) => x.id === currentApproval.session_id);
        return s ? `${s.title} (${s.workspace.split(/[\\/]/).filter(Boolean).pop()})` : `session ${currentApproval.session_id.slice(0, 8)}`;
      })()
    : undefined;

  return (
    <div className="app-shell">
      <ActivityRail
        lang={lang}
        sidebarOpen={sidebarOpen}
        sidebarTab={sidebarTab}
        view={view}
        hasUpdate={Boolean(updateInfo?.has_update)}
        onSelectSidebarTab={(nextTab) => {
          if (sidebarOpen && sidebarTab === nextTab && view !== "diff") {
            setSidebarOpen(false);
          } else {
            setSidebarTab(nextTab);
            setSidebarOpen(true);
            if (view === "diff") setView("chat");
          }
        }}
        onOpenDiff={() => {
          setView("diff");
          void handleRefreshDiff();
        }}
        onOpenTerminal={() => setView("terminal")}
        onOpenPalette={() => setPaletteOpen(true)}
        onOpenSettings={() => openSettings("general")}
      />

      {sidebarOpen && (
        <Sidebar
          open={sidebarOpen}
          lang={lang}
          tab={sidebarTab}
          workspace={workspace}
          recentWorkspaces={config.recent_workspaces}
          sessions={sessions}
          activeSessionId={activeSessionId}
          activeFile={openFile?.rel_path ?? null}
          listDir={listDir}
          onChangeTab={setSidebarTab}
          onSelectWorkspace={(ws) => void handleSelectWorkspace(ws)}
          onPickWorkspace={() => void handlePickWorkspace()}
          onNewSession={() => void handleNewSession()}
          onCreateWorktree={transport.kind === "tauri" ? handleCreateWorktree : undefined}
          onRemoveWorktree={transport.kind === "tauri" ? handleRemoveWorktree : undefined}
          onSelectSession={(s) => void handleSelectSession(s)}
          onRenameSession={(id, title) => void handleRenameSession(id, title)}
          onDeleteSession={(id) => void handleDeleteSession(id)}
          onOpenFile={(rel) => void handleOpenFile(rel)}
          onMentionFile={(rel) => {
            setPendingMention(rel);
            setView("chat");
          }}
        />
      )}

      <div className="main-col">
        <TopBar
          lang={lang}
          mode={mode}
          model={model}
          models={models}
          view={view}
          openFileName={openFile?.rel_path ?? null}
          gitBranch={context.git_branch}
          changedCount={changedFiles.length}
          agentsBadgeCount={sessions.filter((s) => s.status === "running" || Boolean(s.worktree_slug)).length}
          inputTokens={tokens.in}
          outputTokens={tokens.out}
          inspectorOpen={inspectorOpen}
          updateVersion={updateInfo?.has_update ? updateInfo.latest_version : null}
          balance={balance}
          onRefreshBalance={refreshBalance}
          onOpenTopUp={(url) => void transport.openExternalUrl(url)}
          onToggleSidebar={() => setSidebarOpen((x) => !x)}
          onToggleInspector={() => setInspectorOpen((x) => !x)}
          onChangeMode={(m) => void handleChangeMode(m)}
          onChangeModel={(m) => void handleChangeModel(m)}
          onChangeView={(v) => {
            setView(v);
            if (v === "diff") void handleRefreshDiff();
          }}
          onCloseFile={() => {
            setOpenFile(null);
            if (view === "file") setView("chat");
          }}
          onOpenUpdates={() => openSettings("updates")}
        />

        <div className="workspace-row">
          <main className="center-pane">
            {view === "chat" && (
              <ChatPane
                lang={lang}
                draftKey={draftKey}
                entries={entries}
                status={status}
                hasApiKey={config.has_api_key}
                workspace={workspace}
                thinkingBudget={config.thinking_budget}
                inputTokens={tokens.in}
                contextWindow={activeContextWindow}
                supportsVision={transport.kind === "tauri"}
                slashCommands={slashCommands}
                pendingMention={pendingMention}
                draft={currentDraft}
                images={currentImages}
                onChangeDraft={(txt) =>
                  setDraftsByKey((prev) => ({ ...prev, [draftKey]: txt }))
                }
                onChangeImages={(imgs) =>
                  setImagesByKey((prev) => ({ ...prev, [draftKey]: imgs }))
                }
                onConsumeMention={() => setPendingMention(null)}
                onSearchFiles={handleSearchFiles}
                onOpenFileAtLine={(rel, ln) => void handleOpenFile(rel, ln)}
                onCycleThinkingEffort={handleCycleThinkingEffort}
                onSend={(text, imgs) => void handleSend(text, imgs)}
                onCancel={() => void handleCancel()}
                onOpenSettings={() => openSettings("provider")}
                onPickWorkspace={() => void handlePickWorkspace()}
              />
            )}
            {view === "file" && (
              <FileViewerPane
                lang={lang}
                file={openFile}
                highlightLine={highlightLine}
                onMention={(rel) => {
                  setPendingMention(rel);
                  setView("chat");
                }}
              />
            )}
            {view === "diff" && (
              <DiffPane
                lang={lang}
                diff={diff}
                stale={Boolean(effectiveWorkspace) && diffWorkspace !== effectiveWorkspace}
                onRefresh={() => void handleRefreshDiff()}
                onApplyHunk={transport.kind === "tauri" ? handleApplyDiffHunk : undefined}
              />
            )}
            {view === "agents" && (
              <WorktreeDashboard
                lang={lang}
                workspace={workspace}
                sessions={sessions}
                activeSessionId={activeSessionId}
                canManageWorktrees={transport.kind === "tauri"}
                onSelectSession={(s) => void handleSelectSession(s)}
                onCancelSession={(sid) => transport.cancelSession(sid)}
                onLaunchWorktreeTask={transport.kind === "tauri" ? handleLaunchWorktreeTask : undefined}
                onRemoveWorktree={transport.kind === "tauri" ? handleRemoveWorktree : undefined}
              />
            )}
            <TerminalPane
              hidden={view !== "terminal"}
              lang={lang}
              theme={config.ui_theme}
              workspace={effectiveWorkspace}
              supportsPty={transport.kind === "tauri"}
              onRunCommand={(ws, cmd, rid) => transport.runTerminalCommand(ws, cmd, rid)}
              onCancelCommand={(rid) => transport.cancelTerminalCommand(rid)}
              onSubscribe={handleSubscribeTerminal}
              onSpawnPty={handleSpawnPty}
              onWritePty={handleWritePty}
              onResizePty={handleResizePty}
              onKillPty={handleKillPty}
              onSubscribePty={handleSubscribePty}
            />
          </main>

          <InspectorPanel
            open={inspectorOpen}
            lang={lang}
            todos={todos}
            changedFiles={changedFiles}
            checkpoints={checkpoints}
            context={context}
            onUndoCheckpoint={(id) => void handleUndo(id)}
            onOpenDiff={() => {
              setView("diff");
              void handleRefreshDiff();
            }}
            onOpenFile={(rel) => void handleOpenFile(rel)}
            onOpenMemory={() => openSettings("memory")}
          />
        </div>
      </div>

      {currentApproval && (
        <ApprovalModal
          lang={lang}
          request={currentApproval}
          sessionLabel={approvalSessionLabel}
          onDecide={(ok, rem) => void handleApproval(ok, rem)}
        />
      )}

      {settingsOpen && (
        <SettingsModal
          config={config}
          models={models}
          workspace={workspace}
          initialTab={settingsTab}
          transportKind={transport.kind}
          updateInfo={updateInfo}
          onSave={handleSaveConfig}
          onTestConnection={(inp) => transport.testConnection(inp)}
          onGetMemory={handleGetMemory}
          onSaveMemory={handleSaveMemory}
          onUpsertMcp={async (inp) => {
            const updated = await transport.upsertMcpServer(inp);
            setConfig(updated);
            if (workspace) void refreshWorkspaceMeta(workspace);
          }}
          onToggleMcp={async (name, enabled) => {
            const updated = await transport.toggleMcpServer(name, enabled);
            setConfig(updated);
          }}
          onDeleteMcp={async (name) => {
            const updated = await transport.deleteMcpServer(name);
            setConfig(updated);
            if (workspace) void refreshWorkspaceMeta(workspace);
          }}
          onListCustomizations={handleListCustomizations}
          onReadCustomization={handleReadCustomization}
          onSaveCustomization={handleSaveCustomization}
          onDeleteCustomization={handleDeleteCustomization}
          onCheckUpdates={async () => {
            const res = await transport.checkReleaseUpdate();
            setUpdateInfo(res);
            return res;
          }}
          onInstallSignedUpdate={(cb) => transport.installSignedUpdate(cb)}
          onStartDeviceAuth={(p) => transport.startDeviceAuth(p)}
          onPollDeviceAuth={(flowId) => transport.pollDeviceAuth(flowId)}
          onDeviceAuthComplete={(cfg, bal) => {
            balanceGenRef.current += 1;
            providerRef.current = cfg.provider;
            setConfig(cfg);
            setBalance(bal && bal.provider === cfg.provider ? bal : null);
            void transport.listModels().then((list) => {
              if (providerRef.current === cfg.provider && list.length > 0) setModels(list);
            }).catch(() => {});
          }}
          onOpenExternalUrl={(url) => transport.openExternalUrl(url)}
          onClose={() => setSettingsOpen(false)}
        />
      )}

      <CommandPalette
        open={paletteOpen}
        actions={paletteActions}
        placeholder={t(lang, "palette_placeholder")}
        emptyText={t(lang, "palette_empty")}
        onClose={() => setPaletteOpen(false)}
      />
    </div>
  );
}
