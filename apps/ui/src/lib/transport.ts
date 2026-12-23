import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { relaunch } from "@tauri-apps/plugin-process";
import { check as checkUpdater } from "@tauri-apps/plugin-updater";
import type {
  AccountBalanceInfo,
  AgentMode,
  AppConfigPublic,
  ApprovalDecision,
  CheckpointInfo,
  ConnectionTestResult,
  CustomizationsBundle,
  DaemonEvent,
  DeviceAuthPollResult,
  DeviceAuthStartResult,
  DiffResult,
  ImageAttachment,
  MemoryBundle,
  ModelInfo,
  ProviderPreset,
  PtyOutputEvent,
  SaveConfigInput,
  SessionMessage,
  SessionSummary,
  SlashCommandInfo,
  TerminalChunkEvent,
  TerminalRunResult,
  TestConnectionInput,
  TodoItem,
  UiDensity,
  UiLanguage,
  UiTheme,
  UpdateCheckResult,
  UpsertMcpServerInput,
  WorkspaceContextInfo,
  WorkspaceEntry,
  WorkspaceFileContent,
  WorktreeInfo,
} from "../types";

export interface TokionTransport {
  readonly kind: "tauri" | "web";
  getConfig(): Promise<AppConfigPublic>;
  saveConfig(input: SaveConfigInput): Promise<AppConfigPublic>;
  testConnection(input: TestConnectionInput): Promise<ConnectionTestResult>;
  pickWorkspace(): Promise<string | null>;
  listModels(): Promise<ModelInfo[]>;
  listSessions(workspace: string): Promise<SessionSummary[]>;
  createSession(workspace: string, mode: AgentMode, model?: string): Promise<SessionSummary>;
  renameSession(sessionId: string, title: string): Promise<SessionSummary>;
  deleteSession(sessionId: string): Promise<void>;
  getMessages(sessionId: string): Promise<SessionMessage[]>;
  getCheckpoints(sessionId: string): Promise<CheckpointInfo[]>;
  getTodos(sessionId: string): Promise<TodoItem[]>;
  sendPrompt(sessionId: string, text: string, images?: ImageAttachment[]): Promise<void>;
  cancelSession(sessionId: string): Promise<void>;
  setMode(sessionId: string, mode: AgentMode): Promise<void>;
  undoCheckpoint(sessionId: string, checkpointId: string): Promise<void>;
  compactSession(sessionId: string): Promise<void>;
  listWorkspaceDir(workspace: string, relPath: string): Promise<WorkspaceEntry[]>;
  readWorkspaceFile(workspace: string, relPath: string): Promise<WorkspaceFileContent>;
  searchWorkspaceFiles(workspace: string, query: string): Promise<string[]>;
  listSlashCommands(workspace?: string): Promise<SlashCommandInfo[]>;
  getMemory(workspace?: string): Promise<MemoryBundle>;
  saveMemory(scope: "global" | "project", workspace: string | null, content: string): Promise<MemoryBundle>;
  upsertMcpServer(input: UpsertMcpServerInput): Promise<AppConfigPublic>;
  toggleMcpServer(name: string, enabled: boolean): Promise<AppConfigPublic>;
  deleteMcpServer(name: string): Promise<AppConfigPublic>;
  listCustomizations(workspace?: string): Promise<CustomizationsBundle>;
  readCustomization(kind: string, scope: string, name: string, workspace?: string): Promise<string>;
  saveCustomization(kind: string, scope: string, name: string, workspace: string | null, content: string): Promise<CustomizationsBundle>;
  deleteCustomization(kind: string, scope: string, name: string, workspace: string | null): Promise<CustomizationsBundle>;
  runTerminalCommand(workspace: string, command: string, runId?: string): Promise<TerminalRunResult>;
  cancelTerminalCommand(runId: string): Promise<void>;
  subscribeTerminal(cb: (ev: TerminalChunkEvent) => void): Promise<() => void>;
  spawnPty(workspace: string, cols: number, rows: number): Promise<string>;
  writePty(ptyId: string, dataB64: string): Promise<void>;
  resizePty(ptyId: string, cols: number, rows: number): Promise<void>;
  killPty(ptyId: string): Promise<void>;
  subscribePty(cb: (ev: PtyOutputEvent) => void): Promise<() => void>;
  startDeviceAuth(provider: ProviderPreset): Promise<DeviceAuthStartResult>;
  pollDeviceAuth(flowId: string): Promise<DeviceAuthPollResult>;
  getAccountBalance(): Promise<AccountBalanceInfo | null>;
  openExternalUrl(url: string): Promise<void>;
  listWorktrees(workspace: string): Promise<WorktreeInfo[]>;
  createWorktreeSession(workspace: string, slug: string, baseRef: string | null, mode: AgentMode, model?: string): Promise<SessionSummary>;
  removeWorktree(workspace: string, slug: string, force: boolean): Promise<void>;
  getWorkspaceContext(workspace: string): Promise<WorkspaceContextInfo>;
  getDiff(workspace: string): Promise<DiffResult>;
  applyDiffHunk(workspace: string, patch: string, action: "stage" | "revert"): Promise<DiffResult>;
  checkReleaseUpdate(): Promise<UpdateCheckResult>;
  installSignedUpdate(onProgress?: (pct: number | null) => void): Promise<boolean>;
  resolveApproval(decision: ApprovalDecision): Promise<void>;
  subscribeEvents(cb: (ev: DaemonEvent) => void): Promise<() => void>;
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

class TauriTransport implements TokionTransport {
  readonly kind = "tauri" as const;

  getConfig(): Promise<AppConfigPublic> {
    return invoke("get_config");
  }
  saveConfig(input: SaveConfigInput): Promise<AppConfigPublic> {
    return invoke("save_config", { input });
  }
  testConnection(input: TestConnectionInput): Promise<ConnectionTestResult> {
    return invoke("test_provider_connection", { input });
  }
  async pickWorkspace(): Promise<string | null> {
    return invoke<string | null>("pick_workspace_folder");
  }
  listModels(): Promise<ModelInfo[]> {
    return invoke("list_models");
  }
  listSessions(workspace: string): Promise<SessionSummary[]> {
    return invoke("list_sessions", { workspace });
  }
  createSession(workspace: string, mode: AgentMode, model?: string): Promise<SessionSummary> {
    return invoke("create_session", { workspace, mode, model: model ?? null });
  }
  renameSession(sessionId: string, title: string): Promise<SessionSummary> {
    return invoke("rename_session", { sessionId, title });
  }
  deleteSession(sessionId: string): Promise<void> {
    return invoke("delete_session", { sessionId });
  }
  getMessages(sessionId: string): Promise<SessionMessage[]> {
    return invoke("get_session_messages", { sessionId });
  }
  getCheckpoints(sessionId: string): Promise<CheckpointInfo[]> {
    return invoke("get_session_checkpoints", { sessionId });
  }
  getTodos(sessionId: string): Promise<TodoItem[]> {
    return invoke("get_session_todos", { sessionId });
  }
  sendPrompt(sessionId: string, text: string, images?: ImageAttachment[]): Promise<void> {
    return invoke("send_prompt", {
      sessionId,
      text,
      images: images && images.length > 0 ? images : null,
    });
  }
  cancelSession(sessionId: string): Promise<void> {
    return invoke("cancel_session", { sessionId });
  }
  setMode(sessionId: string, mode: AgentMode): Promise<void> {
    return invoke("set_session_mode", { sessionId, mode });
  }
  undoCheckpoint(sessionId: string, checkpointId: string): Promise<void> {
    return invoke("undo_checkpoint", { sessionId, checkpointId });
  }
  compactSession(sessionId: string): Promise<void> {
    return invoke("compact_session", { sessionId });
  }
  listWorkspaceDir(workspace: string, relPath: string): Promise<WorkspaceEntry[]> {
    return invoke("list_workspace_dir", { workspace, relPath });
  }
  readWorkspaceFile(workspace: string, relPath: string): Promise<WorkspaceFileContent> {
    return invoke("read_workspace_file", { workspace, relPath });
  }
  searchWorkspaceFiles(workspace: string, query: string): Promise<string[]> {
    return invoke("search_workspace_files", { workspace, query, limit: 24 });
  }
  listSlashCommands(workspace?: string): Promise<SlashCommandInfo[]> {
    return invoke("list_slash_commands", { workspace: workspace || null });
  }
  getMemory(workspace?: string): Promise<MemoryBundle> {
    return invoke("get_memory", { workspace: workspace || null });
  }
  saveMemory(
    scope: "global" | "project",
    workspace: string | null,
    content: string
  ): Promise<MemoryBundle> {
    return invoke("save_memory", { scope, workspace, content });
  }
  upsertMcpServer(input: UpsertMcpServerInput): Promise<AppConfigPublic> {
    return invoke("upsert_mcp_server", { input });
  }
  toggleMcpServer(name: string, enabled: boolean): Promise<AppConfigPublic> {
    return invoke("toggle_mcp_server", { name, enabled });
  }
  deleteMcpServer(name: string): Promise<AppConfigPublic> {
    return invoke("delete_mcp_server", { name });
  }
  listCustomizations(workspace?: string): Promise<CustomizationsBundle> {
    return invoke("list_customizations", { workspace: workspace || null });
  }
  readCustomization(
    kind: string,
    scope: string,
    name: string,
    workspace?: string
  ): Promise<string> {
    return invoke("read_customization", { kind, scope, name, workspace: workspace || null });
  }
  saveCustomization(
    kind: string,
    scope: string,
    name: string,
    workspace: string | null,
    content: string
  ): Promise<CustomizationsBundle> {
    return invoke("save_customization", { kind, scope, name, workspace, content });
  }
  deleteCustomization(
    kind: string,
    scope: string,
    name: string,
    workspace: string | null
  ): Promise<CustomizationsBundle> {
    return invoke("delete_customization", { kind, scope, name, workspace });
  }
  runTerminalCommand(
    workspace: string,
    command: string,
    runId?: string
  ): Promise<TerminalRunResult> {
    return invoke("run_terminal_command", { workspace, command, runId: runId ?? null });
  }
  cancelTerminalCommand(runId: string): Promise<void> {
    return invoke("cancel_terminal_command", { runId });
  }
  async subscribeTerminal(cb: (ev: TerminalChunkEvent) => void): Promise<() => void> {
    const unlisten = await listen<TerminalChunkEvent>("tokion://term", (event) => {
      cb(event.payload);
    });
    return unlisten;
  }
  spawnPty(workspace: string, cols: number, rows: number): Promise<string> {
    return invoke("spawn_pty", { workspace, cols, rows });
  }
  writePty(ptyId: string, dataB64: string): Promise<void> {
    return invoke("write_pty", { ptyId, dataB64 });
  }
  resizePty(ptyId: string, cols: number, rows: number): Promise<void> {
    return invoke("resize_pty", { ptyId, cols, rows });
  }
  killPty(ptyId: string): Promise<void> {
    return invoke("kill_pty", { ptyId });
  }
  async subscribePty(cb: (ev: PtyOutputEvent) => void): Promise<() => void> {
    const unlisten = await listen<PtyOutputEvent>("tokion://pty", (event) => {
      cb(event.payload);
    });
    return unlisten;
  }
  startDeviceAuth(provider: ProviderPreset): Promise<DeviceAuthStartResult> {
    return invoke("start_device_auth", { provider });
  }
  pollDeviceAuth(flowId: string): Promise<DeviceAuthPollResult> {
    return invoke("poll_device_auth", { flowId });
  }
  getAccountBalance(): Promise<AccountBalanceInfo | null> {
    return invoke("get_account_balance");
  }
  openExternalUrl(url: string): Promise<void> {
    return invoke("open_external_url", { url });
  }
  listWorktrees(workspace: string): Promise<WorktreeInfo[]> {
    return invoke("list_worktrees", { workspace });
  }
  createWorktreeSession(
    workspace: string,
    slug: string,
    baseRef: string | null,
    mode: AgentMode,
    model?: string
  ): Promise<SessionSummary> {
    return invoke("create_worktree_session", {
      workspace,
      slug,
      baseRef,
      mode,
      model: model ?? null,
    });
  }
  removeWorktree(workspace: string, slug: string, force: boolean): Promise<void> {
    return invoke("remove_worktree", { workspace, slug, force });
  }
  getWorkspaceContext(workspace: string): Promise<WorkspaceContextInfo> {
    return invoke("get_workspace_context", { workspace });
  }
  getDiff(workspace: string): Promise<DiffResult> {
    return invoke("get_workspace_diff", { workspace });
  }
  applyDiffHunk(workspace: string, patch: string, action: "stage" | "revert"): Promise<DiffResult> {
    return invoke("apply_diff_hunk", { workspace, patch, action });
  }
  checkReleaseUpdate(): Promise<UpdateCheckResult> {
    return invoke("check_release_update");
  }
  async installSignedUpdate(onProgress?: (pct: number | null) => void): Promise<boolean> {
    const update = await checkUpdater();
    if (!update) return false;
    let total = 0;
    let downloaded = 0;
    await update.downloadAndInstall((event) => {
      if (event.event === "Started") {
        total = event.data.contentLength ?? 0;
        downloaded = 0;
        onProgress?.(total > 0 ? 0 : null);
      } else if (event.event === "Progress") {
        downloaded += event.data.chunkLength;
        onProgress?.(total > 0 ? Math.min(100, Math.round((downloaded / total) * 100)) : null);
      } else if (event.event === "Finished") {
        onProgress?.(100);
      }
    });
    await relaunch();
    return true;
  }
  resolveApproval(decision: ApprovalDecision): Promise<void> {
    return invoke("resolve_approval", { decision });
  }
  async subscribeEvents(cb: (ev: DaemonEvent) => void): Promise<() => void> {
    const unlisten = await listen<DaemonEvent>("tokion://event", (event) => {
      cb(event.payload);
    });
    return unlisten;
  }
}

class WebDaemonTransport implements TokionTransport {
  readonly kind = "web" as const;

  private get baseUrl(): string {
    return (
      localStorage.getItem("tokion_daemon_url") ||
      (typeof window !== "undefined" ? window.location.origin : "http://127.0.0.1:7337")
    ).replace(/\/$/, "");
  }

  private get token(): string {
    return localStorage.getItem("tokion_auth_token") || "";
  }

  private getUiPrefs() {
    return {
      ui_language: (localStorage.getItem("tokion_ui_lang") === "ru" ? "ru" : "en") as UiLanguage,
      ui_theme: (["obsidian", "midnight", "light"].includes(
        localStorage.getItem("tokion_ui_theme") || ""
      )
        ? localStorage.getItem("tokion_ui_theme")
        : "obsidian") as UiTheme,
      ui_font_size: Math.min(
        18,
        Math.max(12, Number(localStorage.getItem("tokion_ui_font_size") || 14))
      ),
      ui_density: (localStorage.getItem("tokion_ui_density") === "compact"
        ? "compact"
        : "comfortable") as UiDensity,
    };
  }

  private async req<T>(path: string, init?: RequestInit): Promise<T> {
    const resp = await fetch(`${this.baseUrl}${path}`, {
      ...init,
      headers: {
        "Content-Type": "application/json",
        ...(this.token ? { Authorization: `Bearer ${this.token}` } : {}),
        ...(init?.headers ?? {}),
      },
    });
    if (!resp.ok) {
      const text = await resp.text();
      throw new Error(`HTTP ${resp.status}: ${text}`);
    }
    return (await resp.json()) as T;
  }

  async getConfig(): Promise<AppConfigPublic> {
    const status = await this.req<{
      provider: "apirf" | "tokion" | "custom";
      default_model: string;
      approval_policy: "safe" | "always_ask" | "auto_approve";
      allowed_roots: string[];
    }>("/api/status");
    const mcp = await this.req<{ servers: AppConfigPublic["mcp_servers"] }>("/api/mcp/servers").catch(
      () => ({ servers: [] })
    );
    const prefs = this.getUiPrefs();
    return {
      provider: status.provider,
      has_api_key: true,
      custom_openai_base_url: "",
      custom_anthropic_base_url: "",
      default_model: status.default_model || "claude-sonnet-5.5",
      approval_policy: status.approval_policy || "safe",
      lsp_enabled: true,
      thinking_budget: null,
      last_workspace: status.allowed_roots?.[0] || "",
      recent_workspaces: status.allowed_roots || [],
      auto_check_updates: true,
      sound_notifications: false,
      mcp_servers: mcp.servers || [],
      ...prefs,
    };
  }

  async saveConfig(input: SaveConfigInput): Promise<AppConfigPublic> {
    if (input.ui_language) localStorage.setItem("tokion_ui_lang", input.ui_language);
    if (input.ui_theme) localStorage.setItem("tokion_ui_theme", input.ui_theme);
    if (input.ui_font_size) localStorage.setItem("tokion_ui_font_size", String(input.ui_font_size));
    if (input.ui_density) localStorage.setItem("tokion_ui_density", input.ui_density);
    return this.getConfig();
  }

  async testConnection(): Promise<ConnectionTestResult> {
    const started = performance.now();
    await this.req("/api/status");
    const ms = Math.round(performance.now() - started);
    return { ok: true, latency_ms: ms, model_count: 0, message: `Daemon reachable (${ms} ms)` };
  }

  async pickWorkspace(): Promise<string | null> {
    const val = window.prompt("Workspace path on daemon host:", "");
    return val && val.trim() ? val.trim() : null;
  }

  async listModels(): Promise<ModelInfo[]> {
    const data = await this.req<{ models: ModelInfo[] }>("/api/models");
    return data.models || [];
  }

  async listSessions(workspace: string): Promise<SessionSummary[]> {
    const data = await this.req<{ sessions: SessionSummary[] }>("/api/sessions");
    const normWs = workspace === "/" ? "/" : workspace.replace(/[\\/]+$/, "");
    // Strictly isolate to native agent sessions in the selected workspace or its child worktrees.
    return (data.sessions || []).filter((s) => {
      if (s.agent !== "native") return false;
      if (!normWs) return true;
      const sw = s.workspace === "/" ? "/" : s.workspace.replace(/[\\/]+$/, "");
      if (sw === normWs) return true;
      return Boolean(
        s.worktree_slug &&
          !s.worktree_slug.includes("/") &&
          !s.worktree_slug.includes("\\") &&
          s.worktree_slug !== ".." &&
          (sw === `${normWs}/.tokion-worktrees/${s.worktree_slug}` ||
            sw === `${normWs}\\.tokion-worktrees\\${s.worktree_slug}`)
      );
    });
  }

  async createSession(workspace: string, mode: AgentMode, model?: string): Promise<SessionSummary> {
    const data = await this.req<{ session: SessionSummary }>("/api/sessions", {
      method: "POST",
      body: JSON.stringify({ agent: "native", workspace, mode, model: model ?? null }),
    });
    return data.session;
  }

  async renameSession(): Promise<SessionSummary> {
    throw new Error("Rename is available in Desktop mode.");
  }

  async deleteSession(): Promise<void> {
    throw new Error("Delete is available in Desktop mode.");
  }

  async getMessages(sessionId: string): Promise<SessionMessage[]> {
    const data = await this.req<{ messages: SessionMessage[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/messages`
    );
    return data.messages || [];
  }

  async getCheckpoints(sessionId: string): Promise<CheckpointInfo[]> {
    const data = await this.req<{ checkpoints: CheckpointInfo[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/checkpoints`
    );
    return data.checkpoints || [];
  }

  async getTodos(_sessionId: string): Promise<TodoItem[]> {
    return [];
  }

  async sendPrompt(sessionId: string, text: string, _images?: ImageAttachment[]): Promise<void> {
    await this.req(`/api/sessions/${encodeURIComponent(sessionId)}/prompt`, {
      method: "POST",
      body: JSON.stringify({ text }),
    });
  }

  async cancelSession(sessionId: string): Promise<void> {
    await this.req(`/api/sessions/${encodeURIComponent(sessionId)}/cancel`, {
      method: "POST",
    });
  }

  async setMode(sessionId: string, mode: AgentMode): Promise<void> {
    await this.req(`/api/sessions/${encodeURIComponent(sessionId)}/mode`, {
      method: "POST",
      body: JSON.stringify({ mode }),
    });
  }

  async undoCheckpoint(sessionId: string, checkpointId: string): Promise<void> {
    await this.req(`/api/sessions/${encodeURIComponent(sessionId)}/undo`, {
      method: "POST",
      body: JSON.stringify({ checkpoint_id: checkpointId }),
    });
  }

  async compactSession(sessionId: string): Promise<void> {
    await this.req(`/api/sessions/${encodeURIComponent(sessionId)}/compact`, {
      method: "POST",
    });
  }

  async listWorkspaceDir(): Promise<WorkspaceEntry[]> {
    return [];
  }

  async readWorkspaceFile(): Promise<WorkspaceFileContent> {
    throw new Error("File viewer is available in Desktop mode.");
  }

  async searchWorkspaceFiles(): Promise<string[]> {
    return [];
  }

  async listSlashCommands(): Promise<SlashCommandInfo[]> {
    return [
      { name: "build", description: "Switch to BUILD mode", scope: "builtin" },
      { name: "plan", description: "Switch to PLAN mode", scope: "builtin" },
      { name: "review", description: "Switch to REVIEW mode", scope: "builtin" },
      { name: "compact", description: "Compact history", scope: "builtin" },
      { name: "undo", description: "Restore latest checkpoint", scope: "builtin" },
      { name: "clear", description: "Clear session history", scope: "builtin" },
      { name: "remember", description: "Save note to memory", scope: "builtin" },
      { name: "memory", description: "Show persistent memory", scope: "builtin" },
      { name: "help", description: "Show commands", scope: "builtin" },
    ];
  }

  async getMemory(): Promise<MemoryBundle> {
    return { global_memory: "", project_memory: "", global_bytes: 0, project_bytes: 0 };
  }

  async saveMemory(): Promise<MemoryBundle> {
    throw new Error("Memory editor is available in Desktop mode.");
  }

  async upsertMcpServer(): Promise<AppConfigPublic> {
    throw new Error("MCP editor is available in Desktop mode.");
  }
  async toggleMcpServer(): Promise<AppConfigPublic> {
    throw new Error("MCP editor is available in Desktop mode.");
  }
  async deleteMcpServer(): Promise<AppConfigPublic> {
    throw new Error("MCP editor is available in Desktop mode.");
  }
  async listCustomizations(): Promise<CustomizationsBundle> {
    return { items: [] };
  }
  async readCustomization(): Promise<string> {
    return "";
  }
  async saveCustomization(): Promise<CustomizationsBundle> {
    throw new Error("Rules editor is available in Desktop mode.");
  }
  async deleteCustomization(): Promise<CustomizationsBundle> {
    throw new Error("Rules editor is available in Desktop mode.");
  }
  async runTerminalCommand(): Promise<TerminalRunResult> {
    throw new Error("Integrated terminal is available in Desktop mode.");
  }
  async cancelTerminalCommand(): Promise<void> {}
  async subscribeTerminal(): Promise<() => void> {
    return () => {};
  }
  async spawnPty(): Promise<string> {
    throw new Error("Interactive PTY terminal is available in Desktop mode.");
  }
  async writePty(): Promise<void> {}
  async resizePty(): Promise<void> {}
  async killPty(): Promise<void> {}
  async subscribePty(): Promise<() => void> {
    return () => {};
  }
  async startDeviceAuth(): Promise<DeviceAuthStartResult> {
    throw new Error("1-click browser sign-in is available in Desktop mode.");
  }
  async pollDeviceAuth(): Promise<DeviceAuthPollResult> {
    return { status: "expired", config: null, balance: null };
  }
  async getAccountBalance(): Promise<AccountBalanceInfo | null> {
    return null;
  }
  async openExternalUrl(url: string): Promise<void> {
    if (typeof window !== "undefined" && url.startsWith("https://")) {
      window.open(url, "_blank", "noopener,noreferrer");
    }
  }
  async listWorktrees(): Promise<WorktreeInfo[]> {
    return [];
  }
  async createWorktreeSession(): Promise<SessionSummary> {
    throw new Error("Git worktree sessions are available in Desktop mode.");
  }
  async removeWorktree(): Promise<void> {
    throw new Error("Git worktree sessions are available in Desktop mode.");
  }

  async getWorkspaceContext(): Promise<WorkspaceContextInfo> {
    return { git_branch: null, instruction_files: [], lsp_servers: [], mcp_count: 0 };
  }

  async getDiff(workspace: string): Promise<DiffResult> {
    const sessions = await this.listSessions(workspace);
    const normWs = workspace === "/" ? "/" : workspace.replace(/[\\/]+$/, "");
    const active = sessions.find(
      (s) => (s.workspace === "/" ? "/" : s.workspace.replace(/[\\/]+$/, "")) === normWs
    );
    if (!active) return { status: "", diff: "" };
    return this.req(`/api/sessions/${encodeURIComponent(active.id)}/diff`);
  }

  async applyDiffHunk(): Promise<DiffResult> {
    throw new Error("Diff hunk staging/reverting is available in Desktop mode.");
  }

  async checkReleaseUpdate(): Promise<UpdateCheckResult> {
    return {
      current_version: "0.6.1",
      latest_version: "0.6.1",
      has_update: false,
      release_url: "https://github.com/traglodit22/tokion-code/releases/latest",
      notes: "",
      published_at: null,
      platform: "web",
    };
  }

  async installSignedUpdate(): Promise<boolean> {
    return false;
  }

  async resolveApproval(decision: ApprovalDecision): Promise<void> {
    await this.req(`/api/approvals/${encodeURIComponent(decision.request_id)}`, {
      method: "POST",
      body: JSON.stringify({
        approved: decision.approved,
        remember_for_session: decision.remember_for_session,
      }),
    });
  }

  async subscribeEvents(cb: (ev: DaemonEvent) => void): Promise<() => void> {
    const wsUrl = this.baseUrl.replace(/^http/, "ws") + `/ws?token=${encodeURIComponent(this.token)}`;
    const ws = new WebSocket(wsUrl);
    ws.onmessage = (msg) => {
      try {
        const parsed = JSON.parse(String(msg.data)) as { kind?: string; event?: DaemonEvent };
        if (parsed.kind === "event" && parsed.event) {
          cb(parsed.event);
        }
      } catch {
        // Ignore malformed messages.
      }
    };
    return () => ws.close();
  }
}

export function createTransport(): TokionTransport {
  return isTauriRuntime() ? new TauriTransport() : new WebDaemonTransport();
}
