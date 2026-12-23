import { useEffect, useRef, useState } from "react";
import { AtSign, ChevronDown, ChevronRight, FileCode2, Folder, FolderOpen } from "lucide-react";
import { t } from "../lib/i18n";
import type { UiLanguage, WorkspaceEntry } from "../types";

interface FileExplorerProps {
  lang: UiLanguage;
  workspace: string;
  activeFile: string | null;
  listDir: (workspace: string, relPath: string) => Promise<WorkspaceEntry[]>;
  onOpenFile: (relPath: string) => void;
  onMentionFile: (relPath: string) => void;
}

export function FileExplorer({
  lang,
  workspace,
  activeFile,
  listDir,
  onOpenFile,
  onMentionFile,
}: FileExplorerProps) {
  const [cache, setCache] = useState<Record<string, WorkspaceEntry[]>>({});
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const wsRef = useRef(workspace);
  wsRef.current = workspace;

  useEffect(() => {
    setCache({});
    setExpanded({});
    if (!workspace) return;
    let active = true;
    setLoading({ "": true });
    listDir(workspace, "")
      .then((entries) => {
        if (active) setCache({ "": entries });
      })
      .catch(() => {
        if (active) setCache({ "": [] });
      })
      .finally(() => {
        if (active) setLoading((p) => ({ ...p, "": false }));
      });
    return () => {
      active = false;
    };
  }, [workspace, listDir]);

  const toggleDir = async (relPath: string) => {
    const next = !expanded[relPath];
    setExpanded((p) => ({ ...p, [relPath]: next }));
    if (next && !cache[relPath]) {
      const requestedWs = workspace;
      setLoading((p) => ({ ...p, [relPath]: true }));
      try {
        const entries = await listDir(requestedWs, relPath);
        if (wsRef.current === requestedWs) {
          setCache((p) => ({ ...p, [relPath]: entries }));
        }
      } catch {
        if (wsRef.current === requestedWs) {
          setCache((p) => ({ ...p, [relPath]: [] }));
        }
      } finally {
        if (wsRef.current === requestedWs) {
          setLoading((p) => ({ ...p, [relPath]: false }));
        }
      }
    }
  };

  if (!workspace) {
    return <div className="empty-side">{t(lang, "workspace_missing")}</div>;
  }

  const renderNodes = (relDir: string, depth: number) => {
    const items = cache[relDir] ?? [];
    if (loading[relDir] && items.length === 0) {
      return (
        <div className="empty-side" style={{ paddingLeft: 10 + depth * 12 }}>
          {t(lang, "loading")}
        </div>
      );
    }
    if (items.length === 0) {
      return (
        <div className="empty-side" style={{ paddingLeft: 10 + depth * 12 }}>
          {t(lang, "explorer_empty")}
        </div>
      );
    }
    return items.map((entry) => {
      const isOpen = Boolean(expanded[entry.rel_path]);
      const isSelected = activeFile === entry.rel_path;
      return (
        <div key={entry.rel_path}>
          <div
            className={`tree-row ${isSelected ? "active" : ""}`}
            style={{ paddingLeft: 8 + depth * 12 }}
          >
            <button
              type="button"
              className="tree-main"
              onClick={() => (entry.is_dir ? void toggleDir(entry.rel_path) : onOpenFile(entry.rel_path))}
              title={entry.rel_path}
            >
              {entry.is_dir ? (
                <>
                  {isOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                  {isOpen ? (
                    <FolderOpen size={13} className="tree-ico-dir" />
                  ) : (
                    <Folder size={13} className="tree-ico-dir" />
                  )}
                </>
              ) : (
                <>
                  <span style={{ width: 12, flexShrink: 0 }} />
                  <FileCode2 size={13} className="tree-ico-file" />
                </>
              )}
              <span className="tree-name">{entry.name}</span>
            </button>
            {!entry.is_dir && (
              <button
                type="button"
                className="tree-mention-btn"
                title={t(lang, "mention_in_chat")}
                onClick={(e) => {
                  e.stopPropagation();
                  onMentionFile(entry.rel_path);
                }}
              >
                <AtSign size={12} />
              </button>
            )}
          </div>
          {entry.is_dir && isOpen && renderNodes(entry.rel_path, depth + 1)}
        </div>
      );
    });
  };

  return <div className="tree-root">{renderNodes("", 0)}</div>;
}
