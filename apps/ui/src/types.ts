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

export type ProviderPreset = "apirf" | "tokion" | "ollama" | "lm_studio" | "custom";
export type UiLanguage = "en" | "ru";
export type UiTheme = "obsidian" | "midnight" | "light";
export type UiDensity = "comfortable" | "compact";
export type SettingsTab =
  | "general"
  | "provider"
  | "agent"
  | "mcp"
  | "rules"
  | "memory"
  | "remote"
  | "updates";
export type CenterView = "chat" | "file" | "diff" | "terminal" | "agents";
export type SidebarTab = "sessions" | "explorer";

export interface ImageAttachment {
  media_type: string;
  data_base64: string;
  name?: string;
}

export interface SlashCommandInfo {
  name: string;
  description: string;
  scope: "builtin" | "project" | "global" | string;
}

export interface MemoryBundle {
  global_memory: string;
  project_memory: string;
  global_bytes: number;
  project_bytes: number;
}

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
  command: string | null;
  args: string[];
  url_host: string | null;
  has_env: boolean;
  env_keys: string[];
  has_headers: boolean;
  header_keys: string[];
  args_count: number;
}

export interface UpsertMcpServerInput {
  name: string;
  transport: "stdio" | "http";
  command?: string;
  args: string[];
  env: Record<string, string>;
  url?: string;
  headers: Record<string, string>;
  enabled: boolean;
}

export interface CustomizationItem {
  kind: "agents" | "rule" | "command" | string;
  scope: "project" | "global" | string;
  name: string;
  rel_path: string;
  bytes: number;
}

export interface CustomizationsBundle {
  items: CustomizationItem[];
}

export interface TerminalChunkEvent {
  run_id: string;
  stream: "stdout" | "stderr" | string;
  data: string;
}

export interface TerminalRunResult {
  run_id: string;
  exit_code: number | null;
  timed_out: boolean;
  canceled: boolean;
  truncated: boolean;
}

export interface PtyOutputEvent {
  pty_id: string;
  data_b64: string;
  exited: boolean;
}

export interface DeviceAuthStartResult {
  flow_id: string;
  user_code: string;
  verification_url: string;
  expires_in: number;
  interval_sec: number;
}

export interface AccountBalanceInfo {
  provider: ProviderPreset;
  balance_rub: number | null;
  balance_usd: number | null;
  topup_url: string;
}

export interface DeviceAuthPollResult {
  status: "pending" | "approved" | "expired" | string;
  config: AppConfigPublic | null;
  balance: AccountBalanceInfo | null;
}

export interface WorktreeInfo {
  slug: string;
  path: string;
  branch: string;
  head: string;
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
  recent_workspaces: string[];
  ui_language: UiLanguage;
  ui_theme: UiTheme;
  ui_font_size: number;
  ui_density: UiDensity;
  auto_check_updates: boolean;
  sound_notifications: boolean;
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
  clear_thinking_budget?: boolean;
  last_workspace?: string;
  ui_language?: UiLanguage;
  ui_theme?: UiTheme;
  ui_font_size?: number;
  ui_density?: UiDensity;
  auto_check_updates?: boolean;
  sound_notifications?: boolean;
}

export interface TestConnectionInput {
  provider: ProviderPreset;
  api_key?: string;
  custom_openai_base_url?: string;
  custom_anthropic_base_url?: string;
}

export interface ConnectionTestResult {
  ok: boolean;
  latency_ms: number;
  model_count: number;
  message: string;
}

export interface WorkspaceEntry {
  name: string;
  rel_path: string;
  is_dir: boolean;
  size: number;
}

export interface WorkspaceFileContent {
  rel_path: string;
  content: string;
  language: string;
  size: number;
  truncated: boolean;
  is_binary: boolean;
}

export interface InstructionFileInfo {
  rel_path: string;
  bytes: number;
}

export interface WorkspaceContextInfo {
  git_branch: string | null;
  instruction_files: InstructionFileInfo[];
  lsp_servers: string[];
  mcp_count: number;
}

export interface UpdateCheckResult {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  release_url: string;
  notes: string;
  published_at: string | null;
  platform: string;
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
  | { kind: "user"; id: string; text: string; images?: ImageAttachment[] }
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
