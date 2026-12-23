import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type {
  AgentMode,
  AppConfigPublic,
  ApprovalDecision,
  CheckpointInfo,
  DaemonEvent,
  DiffResult,
  ModelInfo,
  SaveConfigInput,
  SessionMessage,
  SessionSummary,
  TodoItem,
} from "../types";

export interface TokionTransport {
  readonly kind: "tauri" | "web";
  getConfig(): Promise<AppConfigPublic>;
  saveConfig(input: SaveConfigInput): Promise<AppConfigPublic>;
  pickWorkspace(): Promise<string | null>;
  listModels(): Promise<ModelInfo[]>;
  listSessions(workspace: string): Promise<SessionSummary[]>;
  createSession(workspace: string, mode: AgentMode, model?: string): Promise<SessionSummary>;
  getMessages(sessionId: string): Promise<SessionMessage[]>;
  getCheckpoints(sessionId: string): Promise<CheckpointInfo[]>;
  getTodos(sessionId: string): Promise<TodoItem[]>;
  sendPrompt(sessionId: string, text: string): Promise<void>;
  cancelSession(sessionId: string): Promise<void>;
  setMode(sessionId: string, mode: AgentMode): Promise<void>;
  undoCheckpoint(sessionId: string, checkpointId: string): Promise<void>;
  compactSession(sessionId: string): Promise<void>;
  getDiff(workspace: string): Promise<DiffResult>;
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
  async pickWorkspace(): Promise<string | null> {
    const selected = await openDialog({ directory: true, multiple: false });
    if (typeof selected === "string" && selected.trim()) {
      return selected;
    }
    return null;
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
  getMessages(sessionId: string): Promise<SessionMessage[]> {
    return invoke("get_session_messages", { sessionId });
  }
  getCheckpoints(sessionId: string): Promise<CheckpointInfo[]> {
    return invoke("get_session_checkpoints", { sessionId });
  }
  getTodos(sessionId: string): Promise<TodoItem[]> {
    return invoke("get_session_todos", { sessionId });
  }
  sendPrompt(sessionId: string, text: string): Promise<void> {
    return invoke("send_prompt", { sessionId, text });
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
  getDiff(workspace: string): Promise<DiffResult> {
    return invoke("get_workspace_diff", { workspace });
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
      mcp_servers: mcp.servers || [],
    };
  }

  async saveConfig(_input: SaveConfigInput): Promise<AppConfigPublic> {
    throw new Error("Configure daemon settings in config.toml when using Web mode.");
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
    const normWs = workspace.replace(/[\\/]+$/, "");
    // Strictly isolate to native agent sessions in the selected workspace so prompts never enter PTY shells.
    return (data.sessions || []).filter(
      (s) => s.agent === "native" && (!normWs || s.workspace.replace(/[\\/]+$/, "") === normWs)
    );
  }

  async createSession(workspace: string, mode: AgentMode, model?: string): Promise<SessionSummary> {
    const data = await this.req<{ session: SessionSummary }>("/api/sessions", {
      method: "POST",
      body: JSON.stringify({ agent: "native", workspace, mode, model: model ?? null }),
    });
    return data.session;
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

  async sendPrompt(sessionId: string, text: string): Promise<void> {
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

  async getDiff(workspace: string): Promise<DiffResult> {
    const sessions = await this.listSessions(workspace);
    const active = sessions.find((s) => s.workspace === workspace) || sessions[0];
    if (!active) return { status: "", diff: "" };
    return this.req(`/api/sessions/${encodeURIComponent(active.id)}/diff`);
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
