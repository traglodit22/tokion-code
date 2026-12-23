import { GitCompare, Menu, MessageSquare } from "lucide-react";
import type { AgentMode, ModelInfo } from "../types";

interface TopBarProps {
  mode: AgentMode;
  model: string;
  models: ModelInfo[];
  view: "chat" | "diff";
  inputTokens: number;
  outputTokens: number;
  cachedTokens: number;
  transportKind: "tauri" | "web";
  onToggleSidebar: () => void;
  onChangeMode: (m: AgentMode) => void;
  onChangeModel: (m: string) => void;
  onChangeView: (v: "chat" | "diff") => void;
}

export function TopBar({
  mode,
  model,
  models,
  view,
  inputTokens,
  outputTokens,
  cachedTokens,
  transportKind,
  onToggleSidebar,
  onChangeMode,
  onChangeModel,
  onChangeView,
}: TopBarProps) {
  return (
    <header className="topbar">
      <div className="topbar-left">
        <button
          type="button"
          className="btn-ghost btn-icon sidebar-toggle"
          onClick={onToggleSidebar}
          aria-label="Toggle sidebar"
        >
          <Menu size={16} />
        </button>

        <div className="mode-group">
          {(["build", "plan", "review"] as AgentMode[]).map((m) => (
            <button
              key={m}
              type="button"
              className={`mode-btn ${m} ${mode === m ? "active" : ""}`}
              onClick={() => onChangeMode(m)}
            >
              {m.toUpperCase()}
            </button>
          ))}
        </div>

        <select
          className="select-input"
          value={model}
          onChange={(e) => onChangeModel(e.target.value)}
          aria-label="Select model"
        >
          {models.length === 0 && <option value={model}>{model}</option>}
          {models.map((m) => (
            <option key={m.id} value={m.id}>
              {m.id}
            </option>
          ))}
        </select>
      </div>

      <div className="topbar-right">
        <button
          type="button"
          className="btn-ghost"
          onClick={() => onChangeView("chat")}
          style={view === "chat" ? { borderColor: "#d9a05f" } : undefined}
        >
          <MessageSquare size={13} />
          Chat
        </button>
        <button
          type="button"
          className="btn-ghost"
          onClick={() => onChangeView("diff")}
          style={view === "diff" ? { borderColor: "#d9a05f" } : undefined}
        >
          <GitCompare size={13} />
          Diff
        </button>
        <span className="pill">
          tok {inputTokens}/{outputTokens}/{cachedTokens}
        </span>
        <span className="pill">{transportKind === "tauri" ? "Desktop" : "Web"}</span>
      </div>
    </header>
  );
}
