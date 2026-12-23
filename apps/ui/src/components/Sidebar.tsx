import { FolderOpen, Plus, RotateCcw, Settings, CheckCircle2, Circle, Clock } from "lucide-react";
import type { CheckpointInfo, SessionSummary, TodoItem } from "../types";

interface SidebarProps {
  open: boolean;
  workspace: string;
  sessions: SessionSummary[];
  activeSessionId: string | null;
  todos: TodoItem[];
  checkpoints: CheckpointInfo[];
  onPickWorkspace: () => void;
  onNewSession: () => void;
  onSelectSession: (s: SessionSummary) => void;
  onUndoCheckpoint: (cpId: string) => void;
  onOpenSettings: () => void;
}

export function Sidebar({
  open,
  workspace,
  sessions,
  activeSessionId,
  todos,
  checkpoints,
  onPickWorkspace,
  onNewSession,
  onSelectSession,
  onUndoCheckpoint,
  onOpenSettings,
}: SidebarProps) {
  const shortWs = workspace ? workspace.split(/[\\/]/).filter(Boolean).pop() || workspace : "No folder";

  return (
    <aside className={`sidebar ${open ? "open" : ""}`}>
      <div className="brand-row">
        <div className="brand-title">
          <span className="brand-dot" />
          <span>Tokion Code</span>
        </div>
        <button type="button" className="btn-ghost btn-icon" onClick={onOpenSettings} title="Settings">
          <Settings size={15} />
        </button>
      </div>

      <div className="workspace-box">
        <span className="workspace-path" title={workspace}>
          {shortWs}
        </span>
        <button type="button" className="btn-ghost btn-icon" onClick={onPickWorkspace} title="Open folder">
          <FolderOpen size={14} />
        </button>
      </div>

      <button type="button" className="btn" onClick={onNewSession} disabled={!workspace}>
        <Plus size={15} />
        New Session
      </button>

      <div className="side-section">
        <div className="side-label">Sessions</div>
        {sessions.length === 0 ? (
          <div className="session-meta" style={{ padding: "4px 6px" }}>
            No sessions yet
          </div>
        ) : (
          sessions.map((s) => (
            <button
              key={s.id}
              type="button"
              className={`session-item ${s.id === activeSessionId ? "active" : ""}`}
              onClick={() => onSelectSession(s)}
            >
              <span className="session-name">{s.title || "Untitled"}</span>
              <span className="session-meta">
                <span>{s.mode}</span>
                <span>·</span>
                <span>{s.status}</span>
              </span>
            </button>
          ))
        )}
      </div>

      {todos.length > 0 && (
        <div className="side-section">
          <div className="side-label">Todos</div>
          {todos.map((t) => (
            <div key={t.id} className="todo-item">
              {t.status === "completed" ? (
                <CheckCircle2 size={13} color="#22c55e" />
              ) : t.status === "in_progress" ? (
                <Clock size={13} color="#d9a05f" />
              ) : (
                <Circle size={13} />
              )}
              <span>{t.content}</span>
            </div>
          ))}
        </div>
      )}

      {checkpoints.length > 0 && (
        <div className="side-section">
          <div className="side-label">Checkpoints</div>
          {checkpoints.slice(0, 6).map((cp) => (
            <div key={cp.id} className="cp-item">
              <span className="cp-label" title={cp.label}>
                {cp.label}
              </span>
              <button
                type="button"
                className="btn-ghost btn-icon"
                onClick={() => onUndoCheckpoint(cp.id)}
                title="Restore this checkpoint"
              >
                <RotateCcw size={12} />
              </button>
            </div>
          ))}
        </div>
      )}

      <div className="sidebar-footer">
        <button type="button" className="btn-ghost" onClick={onOpenSettings}>
          <Settings size={14} />
          Provider &amp; Settings
        </button>
      </div>
    </aside>
  );
}
