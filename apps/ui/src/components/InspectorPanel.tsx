import { useState } from "react";
import {
  Brain,
  CheckCircle2,
  Circle,
  Clock,
  Cpu,
  FileDiff,
  History,
  RotateCcw,
  ScrollText,
  Server,
} from "lucide-react";
import { t } from "../lib/i18n";
import type {
  CheckpointInfo,
  TodoItem,
  UiLanguage,
  WorkspaceContextInfo,
} from "../types";

interface InspectorPanelProps {
  open: boolean;
  lang: UiLanguage;
  todos: TodoItem[];
  changedFiles: { status: string; path: string }[];
  checkpoints: CheckpointInfo[];
  context: WorkspaceContextInfo;
  onUndoCheckpoint: (id: string) => void;
  onOpenDiff: () => void;
  onOpenFile: (relPath: string) => void;
  onOpenMemory: () => void;
}

export function InspectorPanel({
  open,
  lang,
  todos,
  changedFiles,
  checkpoints,
  context,
  onUndoCheckpoint,
  onOpenDiff,
  onOpenFile,
  onOpenMemory,
}: InspectorPanelProps) {
  const [confirmCpId, setConfirmCpId] = useState<string | null>(null);
  if (!open) return null;
  const doneCount = todos.filter((x) => x.status === "completed").length;

  return (
    <aside className="inspector">
      <section className="insp-section">
        <div className="insp-head">
          <span className="insp-title">
            <CheckCircle2 size={13} />
            {t(lang, "steps_todos")}
          </span>
          {todos.length > 0 && (
            <span className="count-badge">
              {doneCount}/{todos.length}
            </span>
          )}
        </div>
        {todos.length === 0 ? (
          <div className="insp-empty">{t(lang, "no_steps")}</div>
        ) : (
          <div className="insp-list">
            {todos.map((item) => (
              <div key={item.id} className="todo-item">
                {item.status === "completed" ? (
                  <CheckCircle2 size={13} className="ico-ok" />
                ) : item.status === "in_progress" ? (
                  <Clock size={13} className="ico-accent" />
                ) : (
                  <Circle size={13} className="ico-muted" />
                )}
                <span className={item.status === "completed" ? "todo-done" : ""}>
                  {item.content}
                </span>
              </div>
            ))}
          </div>
        )}
      </section>

      <section className="insp-section">
        <div className="insp-head">
          <span className="insp-title">
            <FileDiff size={13} />
            {t(lang, "changed_files")}
          </span>
          {changedFiles.length > 0 && (
            <button type="button" className="link-btn" onClick={onOpenDiff}>
              {changedFiles.length}
            </button>
          )}
        </div>
        {changedFiles.length === 0 ? (
          <div className="insp-empty">{t(lang, "no_changes")}</div>
        ) : (
          <div className="insp-list">
            {changedFiles.slice(0, 12).map((f) => (
              <button
                key={`${f.status}-${f.path}`}
                type="button"
                className="insp-file-row"
                onClick={() => onOpenFile(f.path)}
              >
                <span className="git-flag">{f.status}</span>
                <span className="insp-file-name">{f.path}</span>
              </button>
            ))}
          </div>
        )}
      </section>

      <section className="insp-section">
        <div className="insp-head">
          <span className="insp-title">
            <History size={13} />
            {t(lang, "checkpoints")}
          </span>
        </div>
        {checkpoints.length === 0 ? (
          <div className="insp-empty">{t(lang, "no_checkpoints")}</div>
        ) : (
          <div className="insp-list">
            {checkpoints.slice(0, 8).map((cp) => (
              <div key={cp.id} className="cp-item">
                <span className="cp-label" title={cp.label}>
                  {cp.label}
                </span>
                {confirmCpId === cp.id ? (
                  <span className="cp-confirm-row">
                    <button
                      type="button"
                      className="tiny-confirm-btn danger"
                      onClick={() => {
                        setConfirmCpId(null);
                        onUndoCheckpoint(cp.id);
                      }}
                    >
                      {t(lang, "restore")}
                    </button>
                    <button
                      type="button"
                      className="tiny-confirm-btn"
                      onClick={() => setConfirmCpId(null)}
                    >
                      ×
                    </button>
                  </span>
                ) : (
                  <button
                    type="button"
                    className="tiny-icon-btn"
                    title={t(lang, "restore")}
                    onClick={() => setConfirmCpId(cp.id)}
                  >
                    <RotateCcw size={12} />
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
      </section>

      <section className="insp-section">
        <div className="insp-head">
          <span className="insp-title">
            <ScrollText size={13} />
            {t(lang, "active_context")}
          </span>
        </div>
        <div className="insp-meta-grid">
          <div className="insp-meta-row">
            <span className="insp-meta-key">{t(lang, "rules_loaded")}</span>
            <span className="insp-meta-val">{context.instruction_files.length}</span>
          </div>
          {context.instruction_files.map((f) => (
            <button
              key={f.rel_path}
              type="button"
              className="insp-chip"
              onClick={() => onOpenFile(f.rel_path)}
              title={`${f.bytes} bytes`}
            >
              {f.rel_path}
            </button>
          ))}
          <div className="insp-meta-row">
            <span className="insp-meta-key">
              <Cpu size={11} /> {t(lang, "lsp_detected")}
            </span>
            <span className="insp-meta-val">{context.lsp_servers.length}</span>
          </div>
          {context.lsp_servers.length > 0 ? (
            <div className="insp-tags">
              {context.lsp_servers.map((s) => (
                <span key={s} className="dd-badge">
                  {s}
                </span>
              ))}
            </div>
          ) : (
            <div className="insp-empty">{t(lang, "none_detected")}</div>
          )}
          <div className="insp-meta-row">
            <span className="insp-meta-key">
              <Server size={11} /> {t(lang, "mcp_servers")}
            </span>
            <span className="insp-meta-val">{context.mcp_count}</span>
          </div>
          <button type="button" className="btn-ghost btn-full" onClick={onOpenMemory}>
            <Brain size={13} />
            {t(lang, "memory_link")}
          </button>
        </div>
      </section>
    </aside>
  );
}
