import { useEffect, useRef, useState } from "react";
import { AtSign, Check, Copy, FileCode2 } from "lucide-react";
import { t } from "../lib/i18n";
import type { UiLanguage, WorkspaceFileContent } from "../types";

interface FileViewerPaneProps {
  lang: UiLanguage;
  file: WorkspaceFileContent | null;
  highlightLine?: number | null;
  onMention: (relPath: string) => void;
}

export function FileViewerPane({ lang, file, highlightLine, onMention }: FileViewerPaneProps) {
  const [copied, setCopied] = useState(false);
  const hlRef = useRef<HTMLTableRowElement>(null);

  useEffect(() => {
    if (highlightLine && hlRef.current) {
      hlRef.current.scrollIntoView({ block: "center", behavior: "smooth" });
    }
  }, [file?.rel_path, highlightLine]);

  if (!file) {
    return (
      <div className="empty-center">
        <FileCode2 size={28} />
        <p>{t(lang, "select_file_hint")}</p>
      </div>
    );
  }

  const lines = file.content.split(/\r?\n/);

  const handleCopy = () => {
    void navigator.clipboard.writeText(file.content).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <div className="viewer-wrap">
      <div className="viewer-header">
        <div className="viewer-path">
          <FileCode2 size={14} />
          <span className="mono">{file.rel_path}</span>
          <span className="pill">{file.language}</span>
          {file.truncated && <span className="pill pill-warn">{t(lang, "truncated_file")}</span>}
        </div>
        <div className="viewer-actions">
          <button type="button" className="btn-ghost" onClick={() => onMention(file.rel_path)}>
            <AtSign size={13} />
            {t(lang, "mention_in_chat")}
          </button>
          {!file.is_binary && (
            <button type="button" className="btn-ghost" onClick={handleCopy}>
              {copied ? <Check size={13} /> : <Copy size={13} />}
              {copied ? t(lang, "copied") : t(lang, "copy")}
            </button>
          )}
        </div>
      </div>

      <div className="viewer-scroll">
        {file.is_binary ? (
          <div className="empty-center">
            <p>{t(lang, "binary_file")}</p>
          </div>
        ) : (
          <table className="code-table">
            <tbody>
              {lines.map((ln, idx) => {
                const lineNo = idx + 1;
                const isHl = highlightLine === lineNo;
                return (
                  <tr
                    key={idx}
                    ref={isHl ? hlRef : undefined}
                    className={isHl ? "line-highlight" : undefined}
                  >
                    <td className="line-num">{lineNo}</td>
                    <td className="line-code">{ln || " "}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
