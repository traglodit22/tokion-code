export type AgentKind = "native" | "claude_code" | "codex_cli" | "open_code" | "pty";
export type AgentMode = "build" | "plan" | "review";
export type ApprovalPolicy = "safe" | "always_ask" | "auto_approve";
export type ApprovalRisk = "low" | "medium" | "high";
export type SessionStatus =
  | "idle"
  | "running"
  | "waiting_approval"
  | "completed"
  | "failed"
  | "canceled";

export type ProviderPreset = "apirf" | "tokion" | "custom";

export interface ApprovalRequest {
  id: string;
  session_id: string;
  tool_name: string;
  summary: string;
  command_preview: string;
  risk: ApprovalRisk;
  created_at: string;
}

export interface ApprovalDecision {
  request_id: string;
  approved: boolean;
  remember_for_session: boolean;
  decided_by: string;
}

export interface SessionSummary {
  id: string;
  title: string;
  agent: AgentKind;
  mode: AgentMode;
  model: string | null;
  workspace: string;
  worktree_slug: string | null;
  status: SessionStatus;
  created_at: string;
  updated_at: string;
  input_tokens: number;
  output_tokens: number;
  cached_tokens: number;
  estimated_cost_usd: number;
}

export interface SessionMessage {
  id: string;
  session_id: string;
  role: string;
  content_json: string;
  input_tokens: number;
  output_tokens: number;
  cost_micros: number;
  created_at: string;
}

export interface CheckpointInfo {
  id: string;
  session_id: string;
  tree_oid: string;
  label: string;
  created_at: string;
}

export interface TodoItem {
  id: string;
  content: string;
  status: "pending" | "in_progress" | "completed" | string;
}

export interface ModelInfo {
  id: string;
  name: string;
  provider: string;
  context_window: number | null;
  supports_tools: boolean;
  supports_thinking: boolean;
}

export interface McpServerSummary {
  name: string;
  transport: string;
  enabled: boolean;
  url_host: string | null;
  has_env: boolean;
  has_headers: boolean;
  args_count: number;
}

export interface AppConfigPublic {
  provider: ProviderPreset;
  has_api_key: boolean;
  custom_openai_base_url: string;
  custom_anthropic_base_url: string;
  default_model: string;
  approval_policy: ApprovalPolicy;
  lsp_enabled: boolean;
  thinking_budget: number | null;
  last_workspace: string;
  mcp_servers: McpServerSummary[];
}

export interface SaveConfigInput {
  provider: ProviderPreset;
  /** Leave empty/undefined to keep the existing stored API key. */
  api_key?: string;
  clear_api_key?: boolean;
  custom_openai_base_url?: string;
  custom_anthropic_base_url?: string;
  default_model?: string;
  approval_policy?: ApprovalPolicy;
  lsp_enabled?: boolean;
  thinking_budget?: number | null;
  last_workspace?: string;
}

export interface DiffResult {
  status: string;
  diff: string;
}

export type DaemonEvent =
  | { type: "session_created"; session: SessionSummary }
  | { type: "session_status_changed"; session_id: string; status: SessionStatus; reason: string | null }
  | { type: "text_delta"; session_id: string; text: string }
  | { type: "thinking_delta"; session_id: string; text: string }
  | { type: "tool_call"; session_id: string; call_id: string; name: string; input_preview: string }
  | { type: "tool_result"; session_id: string; call_id: string; is_error: boolean; output_preview: string }
  | { type: "pty_output"; session_id: string; data: string }
  | { type: "diff_updated"; session_id: string; status: string; diff: string }
  | { type: "approval_requested"; request: ApprovalRequest }
  | { type: "approval_resolved"; decision: ApprovalDecision }
  | { type: "usage_updated"; session_id: string; input_tokens: number; output_tokens: number; cached_tokens: number; cost_usd: number }
  | { type: "checkpoint_created"; session_id: string; checkpoint: CheckpointInfo }
  | { type: "session_compacted"; session_id: string; removed_messages: number; summary_preview: string }
  | { type: "mode_changed"; session_id: string; mode: AgentMode }
  | { type: "todo_updated"; session_id: string; todos: TodoItem[] }
  | { type: "error"; session_id: string | null; message: string };

export type ChatEntry =
  | { kind: "user"; id: string; text: string }
  | { kind: "assistant"; id: string; text: string; thinking: string }
  | {
      kind: "tool";
      id: string;
      call_id: string;
      name: string;
      input_preview: string;
      output_preview: string | null;
      is_error: boolean;
      finished: boolean;
    }
  | { kind: "system"; id: string; text: string };
