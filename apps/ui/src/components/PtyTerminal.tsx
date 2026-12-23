import { useEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { t } from "../lib/i18n";
import type { PtyOutputEvent, UiLanguage, UiTheme } from "../types";

interface PtyTerminalProps {
  lang: UiLanguage;
  workspace: string;
  theme: UiTheme;
  hidden: boolean;
  onSpawn: (workspace: string, cols: number, rows: number) => Promise<string>;
  onWrite: (ptyId: string, dataB64: string) => Promise<void>;
  onResize: (ptyId: string, cols: number, rows: number) => Promise<void>;
  onKill: (ptyId: string) => Promise<void>;
  onSubscribe: (cb: (ev: PtyOutputEvent) => void) => Promise<() => void>;
}

function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 1) {
    bin += String.fromCharCode(bytes[i]);
  }
  return btoa(bin);
}

function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

function xtermThemeFor(uiTheme: UiTheme) {
  if (uiTheme === "light") {
    return {
      background: "#f8fafc",
      foreground: "#111827",
      cursor: "#2563eb",
      selectionBackground: "rgba(37, 99, 235, 0.2)",
    };
  }
  if (uiTheme === "midnight") {
    return {
      background: "#0d1526",
      foreground: "#e2e8f0",
      cursor: "#60a5fa",
      selectionBackground: "rgba(96, 165, 250, 0.28)",
    };
  }
  return {
    background: "#0f0f12",
    foreground: "#ececef",
    cursor: "#f59e0b",
    selectionBackground: "rgba(245, 158, 11, 0.26)",
  };
}

export function PtyTerminal({
  lang,
  workspace,
  theme,
  hidden,
  onSpawn,
  onWrite,
  onResize,
  onKill,
  onSubscribe,
}: PtyTerminalProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const ptyIdRef = useRef<string | null>(null);
  const hiddenRef = useRef(hidden);
  const exitedTextRef = useRef(t(lang, "term_exited"));
  const encoderRef = useRef(new TextEncoder());
  const [restartSeq, setRestartSeq] = useState(0);
  const [err, setErr] = useState("");
  const [exited, setExited] = useState(false);

  hiddenRef.current = hidden;
  exitedTextRef.current = t(lang, "term_exited");

  // Update theme live without restarting the shell.
  useEffect(() => {
    if (termRef.current) {
      termRef.current.options.theme = xtermThemeFor(theme);
    }
  }, [theme]);

  // Refit whenever becoming visible again.
  useEffect(() => {
    if (hidden || !fitRef.current || !termRef.current || !hostRef.current) return;
    const raf = window.requestAnimationFrame(() => {
      const host = hostRef.current;
      if (!host || host.clientWidth === 0 || host.clientHeight === 0) return;
      try {
        fitRef.current?.fit();
        const id = ptyIdRef.current;
        if (id && termRef.current) {
          void onResize(id, termRef.current.cols, termRef.current.rows).catch(() => {});
        }
      } catch {
        // Ignore layout race.
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [hidden, onResize]);

  useEffect(() => {
    if (!workspace || !hostRef.current) return;
    let alive = true;
    let unsub: (() => void) | undefined;
    let localPtyId: string | null = null;
    const earlyEvents: PtyOutputEvent[] = [];
    setErr("");
    setExited(false);

    const term = new Terminal({
      cursorBlink: true,
      fontSize: 13,
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
      theme: xtermThemeFor(theme),
      scrollback: 3000,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(hostRef.current);
    termRef.current = term;
    fitRef.current = fit;

    const hostEl = hostRef.current;
    if (hostEl.clientWidth > 0 && hostEl.clientHeight > 0) {
      try {
        fit.fit();
      } catch {
        // Ignore zero-size initial mount.
      }
    }

    const applyPtyEvent = (ev: PtyOutputEvent) => {
      if (ev.data_b64) {
        try {
          term.write(base64ToBytes(ev.data_b64));
        } catch {
          // Ignore malformed chunk.
        }
      }
      if (ev.exited) {
        setExited(true);
        term.writeln(`\r\n\x1b[90m${exitedTextRef.current}\x1b[0m`);
      }
    };

    const dataDisp = term.onData((text) => {
      const id = ptyIdRef.current;
      if (!id) return;
      const bytes = encoderRef.current.encode(text);
      void onWrite(id, bytesToBase64(bytes)).catch(() => {});
    });

    const resizeObs = new ResizeObserver(() => {
      if (!alive || hiddenRef.current) return;
      if (hostEl.clientWidth === 0 || hostEl.clientHeight === 0) return;
      try {
        fit.fit();
        const id = ptyIdRef.current;
        if (id) void onResize(id, term.cols, term.rows).catch(() => {});
      } catch {
        // Ignore resize race.
      }
    });
    resizeObs.observe(hostEl);

    void onSubscribe((ev) => {
      if (!alive) return;
      const currentId = ptyIdRef.current;
      if (!currentId) {
        if (earlyEvents.length < 200) {
          earlyEvents.push(ev);
        }
        return;
      }
      if (ev.pty_id !== currentId) return;
      applyPtyEvent(ev);
    })
      .then((fn) => {
        if (!alive) {
          fn();
          return null;
        }
        unsub = fn;
        return onSpawn(workspace, term.cols || 80, term.rows || 24);
      })
      .then((id) => {
        if (!id) return;
        if (!alive) {
          void onKill(id).catch(() => {});
          return;
        }
        localPtyId = id;
        ptyIdRef.current = id;
        if (earlyEvents.length > 0) {
          const queued = earlyEvents.splice(0, earlyEvents.length);
          for (const ev of queued) {
            if (ev.pty_id === id) {
              applyPtyEvent(ev);
            }
          }
        }
      })
      .catch((e) => {
        if (alive) setErr(e instanceof Error ? e.message : String(e));
      });

    return () => {
      alive = false;
      resizeObs.disconnect();
      dataDisp.dispose();
      if (unsub) unsub();
      if (localPtyId) {
        void onKill(localPtyId).catch(() => {});
      }
      ptyIdRef.current = null;
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
    // Theme updates are applied via the separate effect above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workspace, restartSeq, onSpawn, onWrite, onResize, onKill, onSubscribe]);

  return (
    <div className="pty-container" style={hidden ? { display: "none" } : undefined}>
      {err && <div className="banner-err" style={{ margin: "8px 12px 0" }}>{err}</div>}
      {exited && (
        <div className="pty-restart-bar">
          <button type="button" className="btn" onClick={() => setRestartSeq((x) => x + 1)}>
            {t(lang, "term_restart")}
          </button>
        </div>
      )}
      <div className="pty-host" ref={hostRef} />
    </div>
  );
}
