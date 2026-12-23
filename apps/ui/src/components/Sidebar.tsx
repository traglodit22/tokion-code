import { useMemo, useState } from "react";
import { FolderOpen, GitBranch, Pencil, Plus, Search, Trash2 } from "lucide-react";
import { t } from "../lib/i18n";
import type { SessionSummary, SidebarTab, UiLanguage, WorkspaceEntry } from "../types";
import { FileExplorer } from "./FileExplorer";
import { Dropdown, type DropdownOption } from "./ui/Dropdown";

interface SidebarProps {
  open: boolean;
  lang: UiLanguage;
  tab: SidebarTab;
  workspace: string;
  recentWorkspaces: string[];
  sessions: SessionSummary[];
  activeSessionId: string | null;
  activeFile: string | null;
  listDir: (workspace: string, relPath: string) => Promise<WorkspaceEntry[]>;
  onChangeTab: (tab: SidebarTab) => void;
  onSelectWorkspace: (ws: string) => void;
  onPickWorkspace: () => void;
  onNewSession: () => void;
  onCreateWorktree?: (slug: string) => Promise<void>;
  onRemoveWorktree?: (slug: string, force: boolean) => Promise<void>;
  onSelectSession: (s: SessionSummary) => void;
  onRenameSession: (id: string, title: string) => void;
  onDeleteSession: (id: string) => void;
  onOpenFile: (relPath: string) => void;
  onMentionFile: (relPath: string) => void;
}

const OPEN_PICKER_VAL = "__pick_folder__";

function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() || p;
}

export function Sidebar({
  open,
  lang,
  tab,
  workspace,
  recentWorkspaces,
  sessions,
  activeSessionId,
  activeFile,
  listDir,
  onChangeTab,
  onSelectWorkspace,
  onPickWorkspace,
  onNewSession,
  onCreateWorktree,
  onRemoveWorktree,
  onSelectSession,
  onRenameSession,
  onDeleteSession,
  onOpenFile,
  onMentionFile,
}: SidebarProps) {
  const [query, setQuery] = useState("");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [confirmForceWtSlug, setConfirmForceWtSlug] = useState<string | null>(null);
  const [showWtForm, setShowWtForm] = useState(false);
  const [wtSlug, setWtSlug] = useState("");
  const [wtErr, setWtErr] = useState("");
  const [wtBusy, setWtBusy] = useState(false);

  const wsOptions: DropdownOption[] = useMemo(() => {
    const items: DropdownOption[] = recentWorkspaces.map((ws) => ({
      value: ws,
      label: baseName(ws),
      description: ws,
    }));
    if (workspace && !recentWorkspaces.includes(workspace)) {
      items.unshift({ value: workspace, label: baseName(workspace), description: workspace });
    }
    items.push({
      value: OPEN_PICKER_VAL,
      label: t(lang, "open_folder"),
      icon: <FolderOpen size={13} />,
    });
    return items;
  }, [recentWorkspaces, workspace, lang]);

  const filteredSessions = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return sessions;
    return sessions.filter(
      (s) =>
        (s.title || "").toLowerCase().includes(q) ||
        (s.model || "").toLowerCase().includes(q)
    );
  }, [sessions, query]);

  const commitRename = (id: string) => {
    const trimmed = editTitle.trim();
    setEditingId(null);
    if (trimmed) onRenameSession(id, trimmed);
  };

  return (
    <aside className={`sidebar ${open ? "open" : ""}`}>
      <div className="sidebar-head">
        <Dropdown
          value={workspace}
          options={wsOptions}
          placeholder={t(lang, "no_folder")}
          ariaLabel={t(lang, "switch_workspace")}
          compact
          fullWidth
          onChange={(val) => {
            if (val === OPEN_PICKER_VAL) onPickWorkspace();
            else onSelectWorkspace(val);
          }}
        />
        <div className="seg-tabs">
          <button
            type="button"
            className={`seg-tab ${tab === "sessions" ? "active" : ""}`}
            onClick={() => onChangeTab("sessions")}
          >
            {t(lang, "conversations")}
          </button>
          <button
            type="button"
            className={`seg-tab ${tab === "explorer" ? "active" : ""}`}
            onClick={() => onChangeTab("explorer")}
          >
            {t(lang, "files")}
          </button>
        </div>
      </div>

      {tab === "sessions" ? (
        <div className="sidebar-body">
          <div className="sidebar-new-row">
            <button
              type="button"
              className="btn btn-full"
              onClick={onNewSession}
              disabled={!workspace}
            >
              <Plus size={14} />
              {t(lang, "new_conversation")}
            </button>
            {onCreateWorktree && (
              <button
                type="button"
                className="btn-ghost wt-toggle-btn"
                disabled={!workspace}
                title={t(lang, "worktree_new")}
                onClick={() => {
                  setWtErr("");
                  setShowWtForm((x) => !x);
                }}
              >
                <GitBranch size={13} />
              </button>
            )}
          </div>

          {showWtForm && onCreateWorktree && (
            <div className="wt-form">
              <div className="wt-form-row">
                <input
                  className="search-input mono"
                  style={{ paddingLeft: 8 }}
                  value={wtSlug}
                  onChange={(e) => setWtSlug(e.target.value)}
                  placeholder={t(lang, "worktree_placeholder")}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && wtSlug.trim() && !wtBusy) {
                      e.preventDefault();
                      setWtBusy(true);
                      setWtErr("");
                      void onCreateWorktree(wtSlug.trim())
                        .then(() => {
                          setWtSlug("");
                          setShowWtForm(false);
                        })
                        .catch((err) => setWtErr(err instanceof Error ? err.message : String(err)))
                        .finally(() => setWtBusy(false));
                    }
                  }}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={!wtSlug.trim() || wtBusy}
                  onClick={() => {
                    setWtBusy(true);
                    setWtErr("");
                    void onCreateWorktree(wtSlug.trim())
                      .then(() => {
                        setWtSlug("");
                        setShowWtForm(false);
                      })
                      .catch((err) => setWtErr(err instanceof Error ? err.message : String(err)))
                      .finally(() => setWtBusy(false));
                  }}
                >
                  {t(lang, "worktree_create")}
                </button>
              </div>
              {wtErr && <div className="txt-err" style={{ fontSize: 11 }}>{wtErr}</div>}
            </div>
          )}

          <div className="search-field">
            <Search size={13} className="dd-search-icon" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t(lang, "search_sessions")}
              className="search-input"
            />
          </div>

          <div className="session-list">
            {filteredSessions.length === 0 ? (
              <div className="empty-side">
                {sessions.length === 0 ? t(lang, "no_sessions") : t(lang, "no_matches")}
              </div>
            ) : (
              filteredSessions.map((s) => (
                <div
                  key={s.id}
                  className={`session-item ${s.id === activeSessionId ? "active" : ""}`}
                  onClick={() => {
                    if (editingId !== s.id) onSelectSession(s);
                  }}
                >
                  {editingId === s.id ? (
                    <input
                      autoFocus
                      className="session-rename-input"
                      value={editTitle}
                      onClick={(e) => e.stopPropagation()}
                      onChange={(e) => setEditTitle(e.target.value)}
                      onBlur={() => commitRename(s.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") commitRename(s.id);
                        if (e.key === "Escape") setEditingId(null);
                      }}
                    />
                  ) : (
                    <>
                      <div className="session-top-row">
                        <span className={`status-dot ${s.status}`} />
                        <span className="session-name">{s.title || "Untitled"}</span>
                        <div className="session-actions">
                          {confirmDeleteId === s.id ? (
                            <>
                              <button
                                type="button"
                                className="tiny-confirm-btn danger"
                                title={t(lang, "delete")}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setConfirmDeleteId(null);
                                  onDeleteSession(s.id);
                                }}
                              >
                                {t(lang, "delete")}
                              </button>
                              <button
                                type="button"
                                className="tiny-confirm-btn"
                                title={t(lang, "cancel")}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setConfirmDeleteId(null);
                                }}
                              >
                                ×
                              </button>
                            </>
                          ) : (
                            <>
                              <button
                                type="button"
                                className="tiny-icon-btn"
                                title={t(lang, "rename")}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setConfirmDeleteId(null);
                                  setEditingId(s.id);
                                  setEditTitle(s.title);
                                }}
                              >
                                <Pencil size={11} />
                              </button>
                              <button
                                type="button"
                                className="tiny-icon-btn danger"
                                title={t(lang, "delete")}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setConfirmDeleteId(s.id);
                                }}
                              >
                                <Trash2 size={11} />
                              </button>
                            </>
                          )}
                        </div>
                      </div>
                      <span className="session-meta">
                        <span>{s.mode}</span>
                        <span>·</span>
                        <span>{s.status.replace("_", " ")}</span>
                        {s.worktree_slug && (
                          <>
                            <span className="dd-badge">wt:{s.worktree_slug}</span>
                            {onRemoveWorktree && (
                              confirmForceWtSlug === s.worktree_slug ? (
                                <>
                                  <button
                                    type="button"
                                    className="tiny-confirm-btn danger"
                                    title={t(lang, "worktree_confirm_force")}
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      const slug = s.worktree_slug!;
                                      setWtErr("");
                                      void onRemoveWorktree(slug, true)
                                        .then(() => setConfirmForceWtSlug(null))
                                        .catch((err2) => {
                                          setWtErr(err2 instanceof Error ? err2.message : String(err2));
                                          setConfirmForceWtSlug(null);
                                        });
                                    }}
                                  >
                                    {t(lang, "confirm")}
                                  </button>
                                  <button
                                    type="button"
                                    className="tiny-confirm-btn"
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      setConfirmForceWtSlug(null);
                                    }}
                                  >
                                    {t(lang, "cancel")}
                                  </button>
                                </>
                              ) : (
                                <button
                                  type="button"
                                  className="tiny-confirm-btn danger"
                                  title={wtErr || t(lang, "worktree_remove")}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    const slug = s.worktree_slug!;
                                    setWtErr("");
                                    void onRemoveWorktree(slug, false).catch((err) => {
                                      const msg = err instanceof Error ? err.message : String(err);
                                      if (/uncommitted|dirty/i.test(msg)) {
                                        setConfirmForceWtSlug(slug);
                                      } else {
                                        setWtErr(msg);
                                      }
                                    });
                                  }}
                                >
                                  ×wt
                                </button>
                              )
                            )}
                          </>
                        )}
                      </span>
                    </>
                  )}
                </div>
              ))
            )}
          </div>
        </div>
      ) : (
        <div className="sidebar-body explorer-body">
          <FileExplorer
            lang={lang}
            workspace={workspace}
            activeFile={activeFile}
            listDir={listDir}
            onOpenFile={onOpenFile}
            onMentionFile={onMentionFile}
          />
        </div>
      )}
    </aside>
  );
}
