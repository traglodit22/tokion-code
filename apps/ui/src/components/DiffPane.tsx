import { useMemo, useState } from "react";
import { Check, RefreshCw, RotateCcw } from "lucide-react";
import { t } from "../lib/i18n";
import type { DiffResult, UiLanguage } from "../types";

export interface ParsedDiffHunk {
  id: string;
  header: string;
  lines: string[];
  patch: string;
  truncated?: boolean;
  unsupported?: boolean;
}

export interface ParsedFileDiff {
  path: string;
  headerLines: string[];
  hunks: ParsedDiffHunk[];
  unsupported: boolean;
}

interface DiffPaneProps {
  lang: UiLanguage;
  diff: DiffResult;
  stale?: boolean;
  onRefresh: () => void;
  onApplyHunk?: (patch: string, action: "stage" | "revert") => Promise<void>;
}

const TRUNCATED_MARKER = "…[diff truncated]";

export function parseStatusLines(statusText: string): { status: string; path: string }[] {
  return statusText
    .split(/\r?\n/)
    .map((line) => line.trimEnd())
    .filter((line) => line.length >= 3)
    .map((line) => {
      const status = line.slice(0, 2).trim() || "M";
      let path = line.slice(3).trim();
      if (path.startsWith('"') && path.endsWith('"') && path.length >= 2) {
        path = path.slice(1, -1).replace(/\\"/g, '"').replace(/\\\\/g, "\\");
      }
      return { status, path };
    });
}

function stripTrailingCr(line: string): string {
  return line.endsWith("\r") ? line.slice(0, -1) : line;
}

function extractPathFromDiffGit(lineNoCr: string): string {
  const rest = lineNoCr.slice("diff --git ".length).trim();
  if (rest.startsWith("a/")) {
    const idx = rest.indexOf(" b/", 2);
    if (idx !== -1) {
      return rest.slice(idx + 3).trim();
    }
  }
  return rest;
}

export function parseDiffHunks(diffText: string): ParsedFileDiff[] {
  const globalTruncated = diffText.includes(TRUNCATED_MARKER);
  const files: ParsedFileDiff[] = [];
  let curFile: ParsedFileDiff | null = null;
  let curHunkHeader: string | null = null;
  let curHunkLines: string[] = [];

  const flushHunk = () => {
    if (!curFile || !curHunkHeader) return;
    const id = `${curFile.path}::${curFile.hunks.length}::${stripTrailingCr(curHunkHeader)}`;
    const patchLines = [...curFile.headerLines, curHunkHeader, ...curHunkLines];
    const truncated =
      globalTruncated || curHunkLines.some((ln) => ln.includes(TRUNCATED_MARKER));
    curFile.hunks.push({
      id,
      header: stripTrailingCr(curHunkHeader),
      lines: [curHunkHeader, ...curHunkLines],
      patch: patchLines.join("\n") + "\n",
      truncated,
      unsupported: curFile.unsupported,
    });
    curHunkHeader = null;
    curHunkLines = [];
  };

  // Split on LF ONLY so original CR bytes inside CRLF patches stay intact!
  const rawLines = diffText.split("\n");
  for (let i = 0; i < rawLines.length; i += 1) {
    const raw = rawLines[i];
    if (i === rawLines.length - 1 && raw === "") continue;
    const clean = stripTrailingCr(raw);
    if (clean.startsWith("diff --git ")) {
      flushHunk();
      const path = extractPathFromDiffGit(clean);
      curFile = { path, headerLines: [raw], hunks: [], unsupported: false };
      files.push(curFile);
      continue;
    }
    if (!curFile) continue;
    if (clean.startsWith("@@ ")) {
      flushHunk();
      curHunkHeader = raw;
      curHunkLines = [];
    } else if (curHunkHeader) {
      curHunkLines.push(raw);
    } else if (clean.startsWith("index ") || clean.startsWith("--- ") || clean.startsWith("+++ ")) {
      if (clean.endsWith("/dev/null")) {
        curFile.unsupported = true;
      }
      curFile.headerLines.push(raw);
    } else if (
      clean.startsWith("GIT binary patch") ||
      clean.startsWith("Binary files ") ||
      clean.startsWith("rename from ") ||
      clean.startsWith("rename to ") ||
      clean.startsWith("copy from ") ||
      clean.startsWith("copy to ") ||
      clean.startsWith("new file mode ") ||
      clean.startsWith("deleted file mode ") ||
      clean.startsWith("old mode ") ||
      clean.startsWith("new mode ")
    ) {
      curFile.unsupported = true;
      curFile.headerLines.push(raw);
    }
  }
  flushHunk();
  return files;
}

export function DiffPane({ lang, diff, stale = false, onRefresh, onApplyHunk }: DiffPaneProps) {
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [busyHunkId, setBusyHunkId] = useState<string | null>(null);
  const [confirmRevertId, setConfirmRevertId] = useState<string | null>(null);
  const [err, setErr] = useState("");
  const isTruncated = useMemo(() => diff.diff.includes(TRUNCATED_MARKER), [diff.diff]);
  const files = useMemo(() => parseStatusLines(diff.status), [diff.status]);
  const parsedFiles = useMemo(() => parseDiffHunks(diff.diff), [diff.diff]);

  const visibleFiles = useMemo(() => {
    if (selectedFile) {
      return parsedFiles.filter((f) => f.path === selectedFile);
    }
    return parsedFiles;
  }, [selectedFile, parsedFiles]);

  const triggerHunk = async (hunk: ParsedDiffHunk, action: "stage" | "revert") => {
    if (!onApplyHunk || busyHunkId || stale || isTruncated || hunk.unsupported) return;
    if (action === "revert" && confirmRevertId !== hunk.id) {
      setConfirmRevertId(hunk.id);
      return;
    }
    setConfirmRevertId(null);
    setErr("");
    setBusyHunkId(hunk.id);
    try {
      await onApplyHunk(hunk.patch, action);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyHunkId(null);
    }
  };

  return (
    <div className="diff-layout">
      <div className="diff-sidebar">
        <div className="diff-side-head">
          <strong>{t(lang, "changed_files")}</strong>
          <button type="button" className="tiny-icon-btn" onClick={onRefresh} title={t(lang, "refresh")}>
            <RefreshCw size={13} />
          </button>
        </div>
        <button
          type="button"
          className={`diff-file-btn ${selectedFile === null ? "active" : ""}`}
          onClick={() => setSelectedFile(null)}
        >
          <span>{t(lang, "all_files")}</span>
          <span className="count-badge">{files.length}</span>
        </button>
        {files.map((f, idx) => (
          <button
            key={`${f.status}-${f.path}-${idx}`}
            type="button"
            className={`diff-file-btn ${selectedFile === f.path ? "active" : ""}`}
            onClick={() => setSelectedFile(f.path)}
            title={f.path}
          >
            <span className="git-flag">{f.status}</span>
            <span className="diff-file-name">{f.path}</span>
          </button>
        ))}
      </div>

      <div className="diff-main">
        <div className="viewer-header">
          <strong className="mono">{selectedFile ?? t(lang, "live_git_diff")}</strong>
          <button type="button" className="btn-ghost" onClick={onRefresh}>
            <RefreshCw size={13} />
            {t(lang, "refresh")}
          </button>
        </div>
        {isTruncated && (
          <div className="banner-err" style={{ margin: "8px 12px 0" }}>
            {t(lang, "diff_truncated_warn")}
          </div>
        )}
        {err && <div className="banner-err" style={{ margin: "8px 12px 0" }}>{err}</div>}
        <div className="viewer-scroll">
          {visibleFiles.length === 0 ? (
            <div className="empty-center">
              <p>
                {files.length > 0
                  ? `${files.length} changed file(s) — no unstaged diff patch`
                  : t(lang, "no_changes")}
              </p>
            </div>
          ) : (
            <div className="diff-hunk-list">
              {visibleFiles.map((file, fIdx) => (
                <section key={`${file.path}-${fIdx}`} className="diff-file-card">
                  <div className="diff-file-card-head mono">{file.path}</div>
                  {file.hunks.length === 0 ? (
                    <pre className="md-code-pre diff-pre">
                      {file.headerLines.map(stripTrailingCr).join("\n")}
                    </pre>
                  ) : (
                    file.hunks.map((hunk) => {
                      const canAct = Boolean(
                        onApplyHunk && !stale && !isTruncated && !hunk.truncated && !hunk.unsupported
                      );
                      const confirming = confirmRevertId === hunk.id;
                      return (
                        <div key={hunk.id} className="diff-hunk-card">
                          <div className="diff-hunk-bar">
                            <code className="diff-hunk-sig">{hunk.header}</code>
                            {canAct && (
                              <div className="diff-hunk-actions">
                                {confirming ? (
                                  <>
                                    <button
                                      type="button"
                                      className="tiny-confirm-btn danger"
                                      disabled={Boolean(busyHunkId)}
                                      onClick={() => void triggerHunk(hunk, "revert")}
                                    >
                                      {t(lang, "confirm")}
                                    </button>
                                    <button
                                      type="button"
                                      className="tiny-confirm-btn"
                                      disabled={Boolean(busyHunkId)}
                                      onClick={() => setConfirmRevertId(null)}
                                    >
                                      {t(lang, "cancel")}
                                    </button>
                                  </>
                                ) : (
                                  <>
                                    <button
                                      type="button"
                                      className="tiny-confirm-btn"
                                      disabled={Boolean(busyHunkId)}
                                      onClick={() => void triggerHunk(hunk, "stage")}
                                    >
                                      <Check size={11} />
                                      {t(lang, "stage_hunk")}
                                    </button>
                                    <button
                                      type="button"
                                      className="tiny-confirm-btn danger"
                                      disabled={Boolean(busyHunkId)}
                                      onClick={() => void triggerHunk(hunk, "revert")}
                                    >
                                      <RotateCcw size={11} />
                                      {t(lang, "revert_hunk")}
                                    </button>
                                  </>
                                )}
                              </div>
                            )}
                          </div>
                          <pre className="md-code-pre diff-pre">
                            {hunk.lines.slice(1).map((rawLn, i) => {
                              const ln = stripTrailingCr(rawLn);
                              const cls =
                                ln.startsWith("+") && !ln.startsWith("+++")
                                  ? "diff-add"
                                  : ln.startsWith("-") && !ln.startsWith("---")
                                  ? "diff-del"
                                  : "";
                              return (
                                <div key={i} className={cls}>
                                  {ln}
                                </div>
                              );
                            })}
                          </pre>
                        </div>
                      );
                    })
                  )}
                </section>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
