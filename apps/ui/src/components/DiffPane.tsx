import { RefreshCw } from "lucide-react";
import type { DiffResult } from "../types";

interface DiffPaneProps {
  diff: DiffResult;
  onRefresh: () => void;
}

export function DiffPane({ diff, onRefresh }: DiffPaneProps) {
  return (
    <div className="chat-scroll">
      <div className="chat-inner">
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <strong>Live Git Diff</strong>
          <button type="button" className="btn-ghost" onClick={onRefresh}>
            <RefreshCw size={13} />
            Refresh
          </button>
        </div>

        {diff.status.trim() && (
          <div className="md-code-wrap">
            <div className="md-code-head">git status --short</div>
            <pre className="md-code-pre">{diff.status}</pre>
          </div>
        )}

        <div className="md-code-wrap">
          <div className="md-code-head">git diff</div>
          <pre className="md-code-pre">
            {diff.diff.trim() ? (
              diff.diff.split(/\r?\n/).map((ln, i) => {
                const cls =
                  ln.startsWith("+") && !ln.startsWith("+++")
                    ? "diff-add"
                    : ln.startsWith("-") && !ln.startsWith("---")
                    ? "diff-del"
                    : ln.startsWith("@@")
                    ? "diff-hunk"
                    : "";
                return (
                  <div key={i} className={cls}>
                    {ln}
                  </div>
                );
              })
            ) : (
              <span style={{ color: "#8b95ab" }}>No uncommitted changes.</span>
            )}
          </pre>
        </div>
      </div>
    </div>
  );
}
