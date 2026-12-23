import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Play, Square, TerminalSquare, Trash2 } from "lucide-react";
import { t } from "../lib/i18n";
import type {
  PtyOutputEvent,
  TerminalChunkEvent,
  TerminalRunResult,
  UiLanguage,
  UiTheme,
} from "../types";
import { PtyTerminal } from "./PtyTerminal";

const MAX_BLOCK_OUTPUT_BYTES = 256 * 1024;
// eslint-disable-next-line no-control-regex
const ANSI_RE = /\x1b\[[0-9;?]*[ -/]*[@-~]/g;

interface TermBlock {
  id: string;
  command: string;
  stdout: string;
  stderr: string;
  order: { stream: "stdout" | "stderr"; data: string }[];
  bytes: number;
  running: boolean;
  result?: TerminalRunResult;
}

interface WorkspaceTermState {
  blocks: TermBlock[];
  history: string[];
  cmd: string;
  activeRunId: string | null;
}

const EMPTY_WS_TERM: WorkspaceTermState = {
  blocks: [],
  history: [],
  cmd: "",
  activeRunId: null,
};

interface TerminalPaneProps {
  lang: UiLanguage;
  theme?: UiTheme;
  workspace: string;
  hidden?: boolean;
  supportsPty?: boolean;
  onRunCommand: (workspace: string, command: string, runId: string) => Promise<TerminalRunResult>;
  onCancelCommand: (runId: string) => Promise<void>;
  onSubscribe: (cb: (ev: TerminalChunkEvent) => void) => Promise<() => void>;
  onSpawnPty?: (workspace: string, cols: number, rows: number) => Promise<string>;
  onWritePty?: (ptyId: string, dataB64: string) => Promise<void>;
  onResizePty?: (ptyId: string, cols: number, rows: number) => Promise<void>;
  onKillPty?: (ptyId: string) => Promise<void>;
  onSubscribePty?: (cb: (ev: PtyOutputEvent) => void) => Promise<() => void>;
}

function makeRunId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `term_${crypto.randomUUID()}`;
  }
  return `term_${Date.now()}_${Math.random().toString(36).slice(2, 10)}`;
}

export function TerminalPane({
  lang,
  theme = "obsidian",
  workspace,
  hidden = false,
  supportsPty = false,
  onRunCommand,
  onCancelCommand,
  onSubscribe,
  onSpawnPty,
  onWritePty,
  onResizePty,
  onKillPty,
  onSubscribePty,
}: TerminalPaneProps) {
  const canPty = Boolean(supportsPty && onSpawnPty && onWritePty && onResizePty && onKillPty && onSubscribePty);
  const [termMode, setTermMode] = useState<"pty" | "cmd">(canPty ? "pty" : "cmd");
  const [ptyMounted, setPtyMounted] = useState(false);
  const [byWs, setByWs] = useState<Record<string, WorkspaceTermState>>({});

  // Lazy-start interactive PTY only when Terminal is first opened; keep mounted across tab/mode switches.
  useEffect(() => {
    if (canPty && !hidden && termMode === "pty" && workspace && !ptyMounted) {
      setPtyMounted(true);
    }
  }, [canPty, hidden, termMode, workspace, ptyMounted]);
  const [histIdx, setHistIdx] = useState(-1);
  const [subReady, setSubReady] = useState(false);
  const [termErr, setTermErr] = useState("");
  const scrollRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const wsRunMapRef = useRef<Map<string, string>>(new Map());

  const wsState = byWs[workspace] ?? EMPTY_WS_TERM;
  const { blocks, history, cmd, activeRunId } = wsState;

  const updateWs = (ws: string, updater: (prev: WorkspaceTermState) => WorkspaceTermState) => {
    setByWs((prev) => ({
      ...prev,
      [ws]: updater(prev[ws] ?? EMPTY_WS_TERM),
    }));
  };

  useEffect(() => {
    setHistIdx(-1);
    stickToBottomRef.current = true;
  }, [workspace]);

  useEffect(() => {
    let alive = true;
    let unsub: (() => void) | undefined;
    void onSubscribe((ev) => {
      if (!alive) return;
      const targetWs = wsRunMapRef.current.get(ev.run_id);
      if (!targetWs) return;
      const clean = ev.data.replace(ANSI_RE, "");
      if (!clean) return;
      const stream: "stdout" | "stderr" = ev.stream === "stderr" ? "stderr" : "stdout";
      setByWs((prev) => {
        const cur = prev[targetWs];
        if (!cur) return prev;
        let changed = false;
        const nextBlocks = cur.blocks.map((b) => {
          if (b.id !== ev.run_id || b.bytes >= MAX_BLOCK_OUTPUT_BYTES) return b;
          changed = true;
          const rem = MAX_BLOCK_OUTPUT_BYTES - b.bytes;
          const piece = clean.length > rem ? clean.slice(0, rem) : clean;
          const last = b.order[b.order.length - 1];
          const nextOrder =
            last && last.stream === stream
              ? [...b.order.slice(0, -1), { stream, data: last.data + piece }]
              : [...b.order, { stream, data: piece }];
          return {
            ...b,
            stdout: stream === "stdout" ? b.stdout + piece : b.stdout,
            stderr: stream === "stderr" ? b.stderr + piece : b.stderr,
            order: nextOrder,
            bytes: b.bytes + piece.length,
          };
        });
        if (!changed) return prev;
        return { ...prev, [targetWs]: { ...cur, blocks: nextBlocks } };
      });
    })
      .then((fn) => {
        if (alive) {
          unsub = fn;
          setSubReady(true);
        } else {
          fn();
        }
      })
      .catch((e) => {
        if (alive) setTermErr(e instanceof Error ? e.message : String(e));
      });
    return () => {
      alive = false;
      if (unsub) unsub();
    };
  }, [onSubscribe]);

  useEffect(() => {
    if (!hidden && stickToBottomRef.current && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [blocks, hidden]);

  const onScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
  };

  const execute = async (raw: string) => {
    const trimmed = raw.trim();
    const targetWs = workspace;
    if (!trimmed || !targetWs || activeRunId || !subReady) return;
    const runId = makeRunId();
    wsRunMapRef.current.set(runId, targetWs);
    setTermErr("");
    setHistIdx(-1);
    stickToBottomRef.current = true;
    updateWs(targetWs, (cur) => ({
      ...cur,
      cmd: "",
      activeRunId: runId,
      history: [trimmed, ...cur.history.filter((x) => x !== trimmed)].slice(0, 40),
      blocks: [
        ...cur.blocks.slice(-29),
        { id: runId, command: trimmed, stdout: "", stderr: "", order: [], bytes: 0, running: true },
      ],
    }));
    try {
      const res = await onRunCommand(targetWs, trimmed, runId);
      updateWs(targetWs, (cur) => ({
        ...cur,
        blocks: cur.blocks.map((b) => (b.id === runId ? { ...b, running: false, result: res } : b)),
      }));
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      updateWs(targetWs, (cur) => ({
        ...cur,
        blocks: cur.blocks.map((b) =>
          b.id === runId
            ? {
                ...b,
                running: false,
                order: [...b.order, { stream: "stderr", data: msg }],
                bytes: b.bytes + msg.length,
              }
            : b
        ),
      }));
    } finally {
      wsRunMapRef.current.delete(runId);
      updateWs(targetWs, (cur) =>
        cur.activeRunId === runId ? { ...cur, activeRunId: null } : cur
      );
    }
  };

  const handleClear = () => {
    if (!workspace) return;
    updateWs(workspace, (cur) => ({
      ...cur,
      blocks: cur.blocks.filter((b) => b.running).map((b) => ({ ...b, order: [], stdout: "", stderr: "", bytes: 0 })),
    }));
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      void execute(cmd);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (history.length === 0) return;
      const next = Math.min(history.length - 1, histIdx + 1);
      setHistIdx(next);
      updateWs(workspace, (cur) => ({ ...cur, cmd: history[next] }));
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      if (histIdx <= 0) {
        setHistIdx(-1);
        updateWs(workspace, (cur) => ({ ...cur, cmd: "" }));
      } else {
        const next = histIdx - 1;
        setHistIdx(next);
        updateWs(workspace, (cur) => ({ ...cur, cmd: history[next] }));
      }
    }
  };

  return (
    <div className="term-wrap" style={hidden ? { display: "none" } : undefined}>
      <div className="viewer-header">
        <div className="viewer-path">
          <TerminalSquare size={14} />
          <strong>{t(lang, "terminal")}</strong>
          {canPty && (
            <div className="seg-tabs" style={{ marginLeft: 8 }}>
              <button
                type="button"
                className={`seg-tab ${termMode === "pty" ? "active" : ""}`}
                onClick={() => setTermMode("pty")}
              >
                {t(lang, "term_mode_pty")}
              </button>
              <button
                type="button"
                className={`seg-tab ${termMode === "cmd" ? "active" : ""}`}
                onClick={() => setTermMode("cmd")}
              >
                {t(lang, "term_mode_cmd")}
              </button>
            </div>
          )}
          {termMode === "cmd" && (
            <div className="term-presets">
              {["git status", "git log -5 --oneline", "ls -la"].map((p) => (
                <button
                  key={p}
                  type="button"
                  className="slash-chip"
                  disabled={!workspace || Boolean(activeRunId) || !subReady}
                  onClick={() => void execute(p)}
                >
                  {p}
                </button>
              ))}
            </div>
          )}
        </div>
        {termMode === "cmd" && (
          <button type="button" className="btn-ghost" onClick={handleClear}>
            <Trash2 size={13} />
            {t(lang, "term_clear")}
          </button>
        )}
      </div>

      {canPty && (
        workspace ? (
          ptyMounted ? (
            <PtyTerminal
              lang={lang}
              workspace={workspace}
              theme={theme}
              hidden={hidden || termMode !== "pty"}
              onSpawn={onSpawnPty!}
              onWrite={onWritePty!}
              onResize={onResizePty!}
              onKill={onKillPty!}
              onSubscribe={onSubscribePty!}
            />
          ) : null
        ) : termMode === "pty" ? (
          <div className="empty-center">
            <TerminalSquare size={26} />
            <p>{t(lang, "workspace_missing")}</p>
          </div>
        ) : null
      )}

      {termMode === "cmd" && (
        <>
          {termErr && <div className="banner-err" style={{ margin: "8px 12px 0" }}>{termErr}</div>}

      <div className="term-scroll" ref={scrollRef} onScroll={onScroll}>
        {blocks.length === 0 ? (
          <div className="empty-center">
            <TerminalSquare size={26} />
            <p>{workspace ? t(lang, "term_empty") : t(lang, "workspace_missing")}</p>
          </div>
        ) : (
          blocks.map((b) => (
            <div key={b.id} className="term-block">
              <div className="term-cmd-head">
                <span className="mono term-prompt">$ {b.command}</span>
                {b.running ? (
                  <span className="pill">{t(lang, "running")}</span>
                ) : b.result ? (
                  <span
                    className={`pill ${
                      b.result.exit_code === 0 ? "pill-ok" : "pill-warn"
                    }`}
                  >
                    {b.result.canceled
                      ? "canceled"
                      : b.result.timed_out
                      ? "timeout"
                      : `exit ${b.result.exit_code ?? "?"}`}
                    {b.result.truncated ? " · truncated" : ""}
                  </span>
                ) : null}
              </div>
              {b.order.length > 0 && (
                <pre className="term-output">
                  {b.order.map((chunk, i) => (
                    <span
                      key={i}
                      className={chunk.stream === "stderr" ? "term-stderr" : undefined}
                    >
                      {chunk.data}
                    </span>
                  ))}
                </pre>
              )}
            </div>
          ))
        )}
      </div>

      <div className="term-input-row">
        <span className="mono term-prompt">$</span>
        <input
          className="term-input mono"
          value={cmd}
          onChange={(e) => updateWs(workspace, (cur) => ({ ...cur, cmd: e.target.value }))}
          onKeyDown={onKeyDown}
          disabled={!workspace || Boolean(activeRunId)}
          placeholder={workspace ? t(lang, "term_placeholder") : t(lang, "workspace_missing")}
        />
        {activeRunId ? (
          <button
            type="button"
            className="btn btn-danger"
            onClick={() =>
              void onCancelCommand(activeRunId).catch((e) =>
                setTermErr(e instanceof Error ? e.message : String(e))
              )
            }
          >
            <Square size={13} />
            {t(lang, "stop")}
          </button>
        ) : (
          <button
            type="button"
            className="btn"
            disabled={!workspace || !cmd.trim() || !subReady}
            onClick={() => void execute(cmd)}
          >
            <Play size={13} />
            {t(lang, "term_run")}
          </button>
        )}
      </div>
        </>
      )}
    </div>
  );
}
