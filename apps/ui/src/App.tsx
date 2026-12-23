import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApprovalModal } from "./components/ApprovalModal";
import { ChatPane } from "./components/ChatPane";
import { DiffPane } from "./components/DiffPane";
import { SettingsModal } from "./components/SettingsModal";
import { Sidebar } from "./components/Sidebar";
import { TopBar } from "./components/TopBar";
import { applyDaemonEventToChat, hydrateMessagesToChat } from "./lib/reducer";
import { createTransport } from "./lib/transport";
import type {
  AgentMode,
  AppConfigPublic,
  ApprovalRequest,
  ChatEntry,
  CheckpointInfo,
  DiffResult,
  ModelInfo,
  SaveConfigInput,
  SessionStatus,
  SessionSummary,
  TodoItem,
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
  mcp_servers: [],
};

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
  const [mode, setMode] = useState<AgentMode>("build");
  const [model, setModel] = useState("claude-sonnet-5.5");
  const [status, setStatus] = useState<SessionStatus>("idle");
  const [tokens, setTokens] = useState({ in: 0, out: 0, cached: 0 });
  const [view, setView] = useState<"chat" | "diff">("chat");
  const [diff, setDiff] = useState<DiffResult>({ status: "", diff: "" });
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [approvals, setApprovals] = useState<ApprovalRequest[]>([]);
  const activeIdRef = useRef<string | null>(null);
  const loadGenRef = useRef(0);
  activeIdRef.current = activeSessionId;

  const loadWorkspaceSessions = useCallback(
    async (ws: string) => {
      const gen = (loadGenRef.current += 1);
      // Synchronously clear previous workspace state so prompts can never leak across projects.
      setActiveSessionId(null);
      setEntries([]);
      setCheckpoints([]);
      setTodos([]);
      setStatus("idle");
      if (!ws) {
        setSessions([]);
        return;
      }
      const list = await transport.listSessions(ws).catch(() => []);
      if (loadGenRef.current !== gen) return;
      setSessions(list);
      if (list.length > 0) {
        const first = list[0];
        setActiveSessionId(first.id);
        setMode(first.mode);
        if (first.model) setModel(first.model);
        setStatus(first.status);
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
    [transport]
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
        await loadWorkspaceSessions(cfg.last_workspace);
      }
      const list = await transport.listModels().catch(() => []);
      if (mounted) setModels(list);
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
          setSessions((prev) => [ev.session, ...prev.filter((s) => s.id !== ev.session.id)]);
          return;
        }
        if (ev.type === "session_status_changed") {
          setSessions((prev) =>
            prev.map((s) => (s.id === ev.session_id ? { ...s, status: ev.status } : s))
          );
          if (ev.session_id === activeIdRef.current) setStatus(ev.status);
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
          setDiff({ status: ev.status, diff: ev.diff });
        }
        if (ev.type === "approval_requested") {
          setApprovals((prev) => [...prev, ev.request]);
          if (ev.request.session_id === activeIdRef.current) {
            setStatus("waiting_approval");
          }
        }
        if (ev.type === "approval_resolved") {
          setApprovals((prev) => prev.filter((r) => r.id !== ev.decision.request_id));
        }
        if (activeIdRef.current) {
          setEntries((prev) => applyDaemonEventToChat(prev, ev, activeIdRef.current!));
        }
      })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unsub = fn;
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      if (unsub) unsub();
    };
  }, [transport]);

  const handlePickWorkspace = async () => {
    const picked = await transport.pickWorkspace();
    if (!picked) return;
    setWorkspace(picked);
    if (transport.kind === "tauri") {
      const updated = await transport
        .saveConfig({ provider: config.provider, last_workspace: picked })
        .catch(() => config);
      setConfig(updated);
    }
    await loadWorkspaceSessions(picked);
    setSidebarOpen(false);
  };

  const handleNewSession = async () => {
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
    setSidebarOpen(false);
  };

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
    setSidebarOpen(false);
  };

  const handleSend = async (text: string) => {
    if (!workspace) return;
    let sid = activeSessionId;
    if (!sid) {
      const created = await transport.createSession(workspace, mode, model);
      sid = created.id;
      setActiveSessionId(sid);
      setSessions((prev) => [created, ...prev.filter((x) => x.id !== created.id)]);
    }
    if (!text.startsWith("/")) {
      setEntries((prev) => [...prev, { kind: "user", id: `u_${Date.now()}`, text }]);
    }
    setView("chat");
    await transport.sendPrompt(sid, text);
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
  };

  const handleRefreshDiff = async () => {
    if (!workspace) return;
    const d = await transport.getDiff(workspace).catch(() => ({ status: "", diff: "" }));
    setDiff(d);
  };

  const handleSaveConfig = async (input: SaveConfigInput) => {
    const updated = await transport.saveConfig(input);
    setConfig(updated);
    if (updated.default_model) setModel(updated.default_model);
    const list = await transport.listModels().catch(() => []);
    if (list.length > 0) setModels(list);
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

  const currentApproval = settingsOpen ? null : approvals[0] ?? null;

  return (
    <div className="app-shell">
      <Sidebar
        open={sidebarOpen}
        workspace={workspace}
        sessions={sessions}
        activeSessionId={activeSessionId}
        todos={todos}
        checkpoints={checkpoints}
        onPickWorkspace={handlePickWorkspace}
        onNewSession={handleNewSession}
        onSelectSession={handleSelectSession}
        onUndoCheckpoint={handleUndo}
        onOpenSettings={() => setSettingsOpen(true)}
      />

      <div className="main-col">
        <TopBar
          mode={mode}
          model={model}
          models={models}
          view={view}
          inputTokens={tokens.in}
          outputTokens={tokens.out}
          cachedTokens={tokens.cached}
          transportKind={transport.kind}
          onToggleSidebar={() => setSidebarOpen((x) => !x)}
          onChangeMode={handleChangeMode}
          onChangeModel={handleChangeModel}
          onChangeView={(v) => {
            setView(v);
            if (v === "diff") void handleRefreshDiff();
          }}
        />

        {view === "chat" ? (
          <ChatPane
            entries={entries}
            status={status}
            hasApiKey={config.has_api_key}
            workspace={workspace}
            onSend={handleSend}
            onCancel={handleCancel}
            onOpenSettings={() => setSettingsOpen(true)}
            onPickWorkspace={handlePickWorkspace}
          />
        ) : (
          <DiffPane diff={diff} onRefresh={handleRefreshDiff} />
        )}
      </div>

      {currentApproval && (
        <ApprovalModal request={currentApproval} onDecide={handleApproval} />
      )}

      {settingsOpen && (
        <SettingsModal
          config={config}
          onSave={handleSaveConfig}
          onClose={() => setSettingsOpen(false)}
        />
      )}
    </div>
  );
}
