import { useMemo, useState, type FormEvent } from "react";
import { ArrowRight, GitBranch, Play, Square, Trash2 } from "lucide-react";
import { t } from "../lib/i18n";
import type { SessionSummary, UiLanguage } from "../types";

interface WorktreeDashboardProps {
  lang: UiLanguage;
  workspace: string;
  sessions: SessionSummary[];
  activeSessionId: string | null;
  canManageWorktrees: boolean;
  onSelectSession: (s: SessionSummary) => void;
  onCancelSession: (sessionId: string) => Promise<void>;
  onLaunchWorktreeTask?: (slug: string, prompt: string) => Promise<void>;
  onRemoveWorktree?: (slug: string, force: boolean) => Promise<void>;
}

function fmtTok(n: number): string {
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

function statusPriority(status: SessionSummary["status"]): number {
  if (status === "running") return 0;
  if (status === "waiting_approval") return 1;
  if (status === "failed") return 2;
  if (status === "idle") return 3;
  return 4;
}

export function WorktreeDashboard({
  lang,
  workspace,
  sessions,
  activeSessionId,
  canManageWorktrees,
  onSelectSession,
  onCancelSession,
  onLaunchWorktreeTask,
  onRemoveWorktree,
}: WorktreeDashboardProps) {
  const [slug, setSlug] = useState("");
  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const [removingSlug, setRemovingSlug] = useState<string | null>(null);
  const [confirmForceSlug, setConfirmForceSlug] = useState<string | null>(null);
  const [err, setErr] = useState("");

  const sorted = useMemo(() => {
    return [...sessions].sort((a, b) => {
      const pDiff = statusPriority(a.status) - statusPriority(b.status);
      if (pDiff !== 0) return pDiff;
      return b.updated_at.localeCompare(a.updated_at);
    });
  }, [sessions]);

  const handleLaunch = async (e: FormEvent) => {
    e.preventDefault();
    if (!onLaunchWorktreeTask || !slug.trim() || busy) return;
    setErr("");
    setBusy(true);
    try {
      await onLaunchWorktreeTask(slug.trim(), prompt.trim());
      setSlug("");
      setPrompt("");
    } catch (ex) {
      setErr(ex instanceof Error ? ex.message : String(ex));
    } finally {
      setBusy(false);
    }
  };

  const handleRemove = async (s: SessionSummary, force: boolean) => {
    const wtSlug = s.worktree_slug;
    if (!onRemoveWorktree || !wtSlug || removingSlug) return;
    if (s.status === "running" || s.status === "waiting_approval") {
      setErr(t(lang, "stop_agent_first"));
      return;
    }
    setErr("");
    setRemovingSlug(wtSlug);
    try {
      await onRemoveWorktree(wtSlug, force);
      setConfirmForceSlug(null);
    } catch (ex) {
      const msg = ex instanceof Error ? ex.message : String(ex);
      if (!force && /uncommitted|dirty/i.test(msg)) {
        setConfirmForceSlug(wtSlug);
      } else {
        setErr(msg);
      }
    } finally {
      setRemovingSlug(null);
    }
  };

  const runningCount = sessions.filter(
    (s) => s.status === "running" || s.status === "waiting_approval"
  ).length;
  const wtCount = sessions.filter((s) => Boolean(s.worktree_slug)).length;

  return (
    <div className="agents-dash">
      <div className="viewer-header">
        <div className="viewer-path">
          <GitBranch size={14} />
          <strong>{t(lang, "agents_title")}</strong>
          <span className="pill">{runningCount} active</span>
          <span className="pill">{wtCount} wt</span>
        </div>
      </div>

      <div className="agents-body">
        {err && <div className="banner-err">{err}</div>}

        {canManageWorktrees && onLaunchWorktreeTask && workspace && (
          <form className="agents-launch-card" onSubmit={(e) => void handleLaunch(e)}>
            <input
              value={slug}
              onChange={(e) => setSlug(e.target.value)}
              placeholder={t(lang, "worktree_placeholder")}
              className="mono"
              disabled={busy}
            />
            <input
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              placeholder={t(lang, "launch_wt_prompt")}
              disabled={busy}
            />
            <button type="submit" className="btn" disabled={busy || !slug.trim()}>
              <Play size={13} />
              {t(lang, "launch_wt_btn")}
            </button>
          </form>
        )}

        {sorted.length === 0 ? (
          <div className="empty-center">
            <GitBranch size={26} />
            <p>{workspace ? t(lang, "agents_empty") : t(lang, "workspace_missing")}</p>
          </div>
        ) : (
          <div className="agents-grid">
            {sorted.map((s) => {
              const isActiveRun = s.status === "running" || s.status === "waiting_approval";
              const isActive = s.id === activeSessionId;
              const confirmingForce = Boolean(s.worktree_slug && confirmForceSlug === s.worktree_slug);
              return (
                <article
                  key={s.id}
                  className={`agent-card ${isActive ? "active" : ""}`}
                >
                  <div className="agent-card-head">
                    <strong className="agent-card-title">{s.title}</strong>
                    <span
                      className={`pill ${
                        s.status === "running"
                          ? "pill-ok"
                          : s.status === "failed" || s.status === "waiting_approval"
                          ? "pill-warn"
                          : ""
                      }`}
                    >
                      {s.status.replace("_", " ")}
                    </span>
                  </div>
                  <div className="agent-card-meta">
                    <span className="dd-badge">{s.mode}</span>
                    {s.worktree_slug && (
                      <span className="dd-badge">wt:{s.worktree_slug}</span>
                    )}
                    {s.model && <span className="mono">{s.model}</span>}
                    <span className="mono">
                      {fmtTok(s.input_tokens)} / {fmtTok(s.output_tokens)} tok
                    </span>
                  </div>
                  <div className="agent-card-actions">
                    <button
                      type="button"
                      className="btn-ghost"
                      onClick={() => onSelectSession(s)}
                    >
                      <ArrowRight size={13} />
                      {t(lang, "open_chat")}
                    </button>
                    {isActiveRun && (
                      <button
                        type="button"
                        className="btn btn-danger"
                        onClick={() => void onCancelSession(s.id).catch((ex) => setErr(String(ex)))}
                      >
                        <Square size={12} />
                        {t(lang, "stop")}
                      </button>
                    )}
                    {s.worktree_slug && onRemoveWorktree && (
                      confirmingForce ? (
                        <>
                          <button
                            type="button"
                            className="tiny-confirm-btn danger"
                            disabled={Boolean(removingSlug)}
                            onClick={() => void handleRemove(s, true)}
                          >
                            {t(lang, "confirm")}
                          </button>
                          <button
                            type="button"
                            className="tiny-confirm-btn"
                            disabled={Boolean(removingSlug)}
                            onClick={() => setConfirmForceSlug(null)}
                          >
                            {t(lang, "cancel")}
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          className="tiny-icon-btn danger"
                          disabled={Boolean(removingSlug)}
                          title={t(lang, "worktree_remove")}
                          onClick={() => void handleRemove(s, false)}
                        >
                          <Trash2 size={14} />
                        </button>
                      )
                    )}
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
