import { useMemo, useState } from "react";
import { RefreshCw } from "lucide-react";
import { t } from "../lib/i18n";
import type { DiffResult, UiLanguage } from "../types";

interface DiffPaneProps {
  lang: UiLanguage;
  diff: DiffResult;
  onRefresh: () => void;
}

export function parseStatusLines(statusText: string): { status: string; path: string }[] {
  return statusText
    .split(/\r?\n/)
    .map((line) => line.trimEnd())
    .filter((line) => line.length >= 3)
    .map((line) => ({
      status: line.slice(0, 2).trim() || "M",
      path: line.slice(3).trim(),
    }));
}

function splitDiffByFile(diffText: string): Map<string, string[]> {
  const map = new Map<string, string[]>();
  let current = "";
  for (const line of diffText.split(/\r?\n/)) {
    if (line.startsWith("diff --git ")) {
      const match = line.match(/ b\/(.+)$/);
      current = match ? match[1] : "";
      if (current) map.set(current, [line]);
    } else if (current) {
      map.get(current)?.push(line);
    }
  }
  return map;
}

export function DiffPane({ lang, diff, onRefresh }: DiffPaneProps) {
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const files = useMemo(() => parseStatusLines(diff.status), [diff.status]);
  const perFile = useMemo(() => splitDiffByFile(diff.diff), [diff.diff]);

  const activeLines = useMemo(() => {
    if (selectedFile && perFile.has(selectedFile)) {
      return perFile.get(selectedFile) ?? [];
    }
    return diff.diff.trim() ? diff.diff.split(/\r?\n/) : [];
  }, [selectedFile, perFile, diff.diff]);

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
        {files.map((f) => (
          <button
            key={`${f.status}-${f.path}`}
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
        <div className="viewer-scroll">
          {activeLines.length === 0 ? (
            <div className="empty-center">
              <p>{files.length > 0 ? `${files.length} changed file(s) — no unstaged diff patch` : t(lang, "no_changes")}</p>
            </div>
          ) : (
            <pre className="md-code-pre diff-pre">
              {activeLines.map((ln, i) => {
                const cls =
                  ln.startsWith("+") && !ln.startsWith("+++")
                    ? "diff-add"
                    : ln.startsWith("-") && !ln.startsWith("---")
                    ? "diff-del"
                    : ln.startsWith("@@") || ln.startsWith("diff --git")
                    ? "diff-hunk"
                    : "";
                return (
                  <div key={i} className={cls}>
                    {ln}
                  </div>
                );
              })}
            </pre>
          )}
        </div>
      </div>
    </div>
  );
}
