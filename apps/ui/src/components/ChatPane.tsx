import { useEffect, useMemo, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  FileCode2,
  FolderOpen,
  ImagePlus,
  KeyRound,
  Mic,
  MicOff,
  Send,
  Sparkles,
  Square,
  Wrench,
  X,
} from "lucide-react";
import { t } from "../lib/i18n";
import { parseMarkdown, type InlineSpan } from "../lib/markdown";
import type {
  ChatEntry,
  ImageAttachment,
  SessionStatus,
  SlashCommandInfo,
  UiLanguage,
} from "../types";

const MAX_IMAGES = 4;
const MAX_RAW_IMAGE_BYTES = 4 * 1024 * 1024;
const ALLOWED_MIME = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);
const FILE_LINE_RE =
  /^((?:[A-Za-z0-9_.\-/]+)\.(?:rs|ts|tsx|js|jsx|mjs|cjs|py|go|json|toml|yaml|yml|md|html|css|scss|sh|sql|txt)):(\d+)$/;

export function extractMentionQuery(text: string, cursor: number): { start: number; query: string } | null {
  const before = text.slice(0, cursor);
  const match = before.match(/(?:^|\s)@([^\s@]*)$/);
  if (!match) return null;
  const query = match[1] ?? "";
  return { start: cursor - query.length - 1, query };
}

export function parseFileLineRef(raw: string): { path: string; line: number } | null {
  const m = raw.trim().match(FILE_LINE_RE);
  if (!m) return null;
  const line = Number(m[2]);
  if (!Number.isFinite(line) || line <= 0) return null;
  return { path: m[1], line };
}

interface ChatPaneProps {
  lang: UiLanguage;
  draftKey: string;
  entries: ChatEntry[];
  status: SessionStatus;
  hasApiKey: boolean;
  workspace: string;
  thinkingBudget: number | null;
  inputTokens: number;
  contextWindow: number;
  supportsVision: boolean;
  slashCommands: SlashCommandInfo[];
  pendingMention: string | null;
  draft: string;
  images: ImageAttachment[];
  onChangeDraft: (text: string) => void;
  onChangeImages: (next: ImageAttachment[]) => void;
  onConsumeMention: () => void;
  onSearchFiles: (query: string) => Promise<string[]>;
  onOpenFileAtLine: (relPath: string, line: number) => void;
  onCycleThinkingEffort: () => void;
  onSend: (text: string, images: ImageAttachment[]) => void;
  onCancel: () => void;
  onOpenSettings: () => void;
  onPickWorkspace: () => void;
}

function renderSpans(
  spans: InlineSpan[],
  onOpenFileAtLine: (relPath: string, line: number) => void
) {
  return spans.map((sp, i) => {
    if (sp.type === "code") {
      const ref = parseFileLineRef(sp.text);
      if (ref) {
        return (
          <button
            key={i}
            type="button"
            className="file-line-link"
            onClick={() => onOpenFileAtLine(ref.path, ref.line)}
          >
            <FileCode2 size={11} />
            <span>{sp.text}</span>
          </button>
        );
      }
      return (
        <code key={i} className="md-inline-code">
          {sp.text}
        </code>
      );
    }
    if (sp.type === "bold") {
      return <strong key={i}>{sp.text}</strong>;
    }
    return <span key={i}>{sp.text}</span>;
  });
}

function CopyButton({ text, lang, label }: { text: string; lang: UiLanguage; label?: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="code-copy-btn"
      onClick={() => {
        void navigator.clipboard.writeText(text).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 1400);
        });
      }}
    >
      {copied ? <Check size={11} /> : <Copy size={11} />}
      <span>{copied ? t(lang, "copied") : label ?? t(lang, "copy")}</span>
    </button>
  );
}

function MarkdownView({
  text,
  lang,
  onOpenFileAtLine,
}: {
  text: string;
  lang: UiLanguage;
  onOpenFileAtLine: (relPath: string, line: number) => void;
}) {
  const blocks = parseMarkdown(text);
  return (
    <div>
      {blocks.map((b, i) => {
        if (b.type === "heading") {
          if (b.level === 1) return <h1 key={i} className="md-h1">{renderSpans(b.spans, onOpenFileAtLine)}</h1>;
          if (b.level === 2) return <h2 key={i} className="md-h2">{renderSpans(b.spans, onOpenFileAtLine)}</h2>;
          return <h3 key={i} className="md-h3">{renderSpans(b.spans, onOpenFileAtLine)}</h3>;
        }
        if (b.type === "code") {
          return (
            <div key={i} className="md-code-wrap">
              <div className="md-code-head">
                <span>{b.lang || "code"}</span>
                <CopyButton text={b.content} lang={lang} />
              </div>
              <pre className="md-code-pre">{b.content}</pre>
            </div>
          );
        }
        if (b.type === "diff") {
          return (
            <div key={i} className="md-code-wrap">
              <div className="md-code-head">
                <span>diff</span>
                <CopyButton text={b.lines.join("\n")} lang={lang} />
              </div>
              <pre className="md-code-pre">
                {b.lines.map((ln, li) => {
                  const cls =
                    ln.startsWith("+") && !ln.startsWith("+++")
                      ? "diff-add"
                      : ln.startsWith("-") && !ln.startsWith("---")
                      ? "diff-del"
                      : ln.startsWith("@@")
                      ? "diff-hunk"
                      : "";
                  return (
                    <div key={li} className={cls}>
                      {ln}
                    </div>
                  );
                })}
              </pre>
            </div>
          );
        }
        if (b.type === "list") {
          return (
            <ul key={i} className="md-list">
              {b.items.map((it, li) => (
                <li key={li}>{renderSpans(it, onOpenFileAtLine)}</li>
              ))}
            </ul>
          );
        }
        return (
          <p key={i} className="md-p">
            {renderSpans(b.spans, onOpenFileAtLine)}
          </p>
        );
      })}
    </div>
  );
}

function ToolCard({
  entry,
  lang,
}: {
  entry: Extract<ChatEntry, { kind: "tool" }>;
  lang: UiLanguage;
}) {
  const isDiffTool =
    (entry.name === "edit" || entry.name === "write") &&
    Boolean(entry.output_preview?.includes("@@") || entry.output_preview?.includes("\n+"));
  const defaultOpen =
    entry.is_error ||
    (entry.name === "edit" && (entry.output_preview?.split("\n").length ?? 0) <= 45);
  const [expanded, setExpanded] = useState(defaultOpen);
  const badgeCls = !entry.finished ? "warn" : entry.is_error ? "err" : "ok";
  const badgeLabel = !entry.finished ? t(lang, "running") : entry.is_error ? t(lang, "error") : t(lang, "ok");

  return (
    <div className="tool-card">
      <button type="button" className="tool-head" onClick={() => setExpanded((x) => !x)}>
        {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        <Wrench size={12} className={`ico-${badgeCls}`} />
        <span className="tool-name">{entry.name}</span>
        <span className="tool-arg">{entry.input_preview}</span>
        <span className={`tool-badge ${badgeCls}`}>{badgeLabel}</span>
      </button>
      {expanded && entry.output_preview && (
        isDiffTool ? (
          <pre className="tool-out tool-diff-out">
            {entry.output_preview.split(/\r?\n/).map((ln, i) => {
              const cls =
                ln.startsWith("+") && !ln.startsWith("+++")
                  ? "diff-add"
                  : ln.startsWith("-") && !ln.startsWith("---")
                  ? "diff-del"
                  : ln.startsWith("@@") || ln.startsWith("---") || ln.startsWith("+++")
                  ? "diff-hunk"
                  : "";
              return (
                <div key={i} className={cls}>
                  {ln}
                </div>
              );
            })}
          </pre>
        ) : (
          <pre className="tool-out">{entry.output_preview}</pre>
        )
      )}
    </div>
  );
}

function AssistantCard({
  entry,
  lang,
  onOpenFileAtLine,
}: {
  entry: Extract<ChatEntry, { kind: "assistant" }>;
  lang: UiLanguage;
  onOpenFileAtLine: (relPath: string, line: number) => void;
}) {
  const [showThink, setShowThink] = useState(false);
  return (
    <div className="msg-assistant">
      {entry.thinking && (
        <div className="thinking-box">
          <button
            type="button"
            className="thinking-toggle"
            onClick={() => setShowThink((x) => !x)}
          >
            {showThink ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            <Sparkles size={12} />
            <span>
              {t(lang, "thinking")} ({entry.thinking.length} {t(lang, "chars")})
            </span>
          </button>
          {showThink && <pre className="tool-out">{entry.thinking}</pre>}
        </div>
      )}
      {entry.text && (
        <>
          <MarkdownView text={entry.text} lang={lang} onOpenFileAtLine={onOpenFileAtLine} />
          <div className="assistant-foot">
            <CopyButton text={entry.text} lang={lang} label={t(lang, "copy_message")} />
          </div>
        </>
      )}
    </div>
  );
}

function fileToAttachment(file: File): Promise<ImageAttachment | null> {
  return new Promise((resolve) => {
    const mime = file.type.toLowerCase();
    if (!ALLOWED_MIME.has(mime) || file.size > MAX_RAW_IMAGE_BYTES) {
      resolve(null);
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result || "");
      const idx = result.indexOf(",");
      if (idx === -1) {
        resolve(null);
        return;
      }
      resolve({
        media_type: mime,
        data_base64: result.slice(idx + 1),
        name: file.name || "image",
      });
    };
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(file);
  });
}

export function ChatPane({
  lang,
  draftKey,
  entries,
  status,
  hasApiKey,
  workspace,
  thinkingBudget,
  inputTokens,
  contextWindow,
  supportsVision,
  slashCommands,
  pendingMention,
  draft,
  images,
  onChangeDraft,
  onChangeImages,
  onConsumeMention,
  onSearchFiles,
  onOpenFileAtLine,
  onCycleThinkingEffort,
  onSend,
  onCancel,
  onOpenSettings,
  onPickWorkspace,
}: ChatPaneProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const [imgErr, setImgErr] = useState("");
  const [dragOver, setDragOver] = useState(false);

  const [cursor, setCursor] = useState(0);
  const [mentionMatches, setMentionMatches] = useState<string[]>([]);
  const [popoverIdx, setPopoverIdx] = useState(0);
  const [popoverDismissed, setPopoverDismissed] = useState(false);

  const [elapsedSec, setElapsedSec] = useState(0);
  const [listening, setListening] = useState(false);
  const [voiceErr, setVoiceErr] = useState("");
  const runStartRef = useRef<number | null>(null);
  const recRef = useRef<{
    stop: () => void;
    abort?: () => void;
    onresult: unknown;
    onerror: unknown;
    onend: unknown;
  } | null>(null);
  const voiceGenRef = useRef(0);
  const draftRef = useRef(draft);
  const draftKeyRef = useRef(draftKey);
  draftRef.current = draft;
  draftKeyRef.current = draftKey;

  const speechCtor =
    typeof window !== "undefined"
      ? ((window as unknown as { SpeechRecognition?: unknown; webkitSpeechRecognition?: unknown })
          .SpeechRecognition ||
          (window as unknown as { webkitSpeechRecognition?: unknown }).webkitSpeechRecognition)
      : undefined;

  const stopVoice = (abortMode = false) => {
    voiceGenRef.current += 1;
    const cur = recRef.current;
    recRef.current = null;
    if (cur) {
      cur.onresult = null;
      cur.onerror = null;
      cur.onend = null;
      try {
        if (abortMode && typeof cur.abort === "function") cur.abort();
        else cur.stop();
      } catch {
        // Ignore already-stopped recognition instance.
      }
    }
    setListening(false);
  };

  useEffect(() => {
    stopVoice(true);
    setVoiceErr("");
  }, [draftKey]);

  useEffect(() => () => stopVoice(true), []);

  const toggleVoice = () => {
    if (listening || recRef.current) {
      stopVoice(false);
      return;
    }
    if (!speechCtor) return;
    setVoiceErr("");
    const Ctor = speechCtor as new () => {
      lang: string;
      interimResults: boolean;
      continuous: boolean;
      onresult: ((e: { results: ArrayLike<{ 0: { transcript: string } }> }) => void) | null;
      onerror: ((e: { error?: string }) => void) | null;
      onend: (() => void) | null;
      start: () => void;
      stop: () => void;
      abort?: () => void;
    };
    const rec = new Ctor();
    const myGen = (voiceGenRef.current += 1);
    const boundKey = draftKeyRef.current;
    rec.lang = lang === "ru" ? "ru-RU" : "en-US";
    rec.interimResults = false;
    rec.continuous = false;
    rec.onresult = (e) => {
      if (voiceGenRef.current !== myGen || draftKeyRef.current !== boundKey) return;
      const idx = e.results.length - 1;
      const chunk = e.results[idx]?.[0]?.transcript?.trim();
      if (chunk) {
        const cur = draftRef.current;
        onChangeDraft(`${cur}${cur && !cur.endsWith(" ") ? " " : ""}${chunk}`);
      }
    };
    rec.onerror = (e) => {
      if (voiceGenRef.current !== myGen) return;
      if (e?.error === "not-allowed" || e?.error === "service-not-allowed") {
        setVoiceErr(lang === "ru" ? "Нет доступа к микрофону" : "Microphone permission denied");
      } else if (e?.error && e.error !== "aborted" && e.error !== "no-speech") {
        setVoiceErr(e.error);
      }
      recRef.current = null;
      setListening(false);
    };
    rec.onend = () => {
      if (voiceGenRef.current !== myGen) return;
      rec.onresult = null;
      rec.onerror = null;
      rec.onend = null;
      recRef.current = null;
      setListening(false);
    };
    recRef.current = rec;
    try {
      rec.start();
      setListening(true);
    } catch (e) {
      recRef.current = null;
      setListening(false);
      setVoiceErr(e instanceof Error ? e.message : String(e));
    }
  };

  const running = status === "running" || status === "waiting_approval";
  const pct = Math.min(100, Math.round((inputTokens / Math.max(1000, contextWindow)) * 100));
  const ctxCls = pct >= 88 ? "err" : pct >= 70 ? "warn" : "";

  const effortLabel = thinkingBudget ? `${Math.round(thinkingBudget / 1000)}k` : "Off";

  useEffect(() => {
    if (running) {
      if (!runStartRef.current) runStartRef.current = Date.now();
      const timer = setInterval(() => {
        if (runStartRef.current) {
          setElapsedSec((Date.now() - runStartRef.current) / 1000);
        }
      }, 200);
      return () => clearInterval(timer);
    }
    runStartRef.current = null;
    setElapsedSec(0);
  }, [running]);

  useEffect(() => {
    if (pendingMention) {
      onChangeDraft(`${draft}${draft && !draft.endsWith(" ") ? " " : ""}@${pendingMention} `);
      onConsumeMention();
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [pendingMention, onConsumeMention, draft, onChangeDraft]);

  useEffect(() => {
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [entries.length, status]);

  const slashQuery = useMemo(() => {
    if (!draft.startsWith("/") || /\s/.test(draft)) return null;
    return draft.slice(1).toLowerCase();
  }, [draft]);

  const filteredSlash = useMemo(() => {
    if (slashQuery === null) return [];
    const ranked: { score: number; cmd: SlashCommandInfo }[] = [];
    for (const c of slashCommands) {
      const name = c.name.toLowerCase();
      const desc = c.description.toLowerCase();
      if (name === slashQuery) ranked.push({ score: 0, cmd: c });
      else if (name.startsWith(slashQuery)) ranked.push({ score: 1, cmd: c });
      else if (name.includes(slashQuery)) ranked.push({ score: 2, cmd: c });
      else if (desc.includes(slashQuery)) ranked.push({ score: 3, cmd: c });
    }
    ranked.sort((a, b) => a.score - b.score || a.cmd.name.localeCompare(b.cmd.name));
    return ranked.map((r) => r.cmd);
  }, [slashCommands, slashQuery]);

  const mention = useMemo(() => {
    if (slashQuery !== null || !workspace) return null;
    return extractMentionQuery(draft, cursor);
  }, [draft, cursor, slashQuery, workspace]);

  useEffect(() => {
    // Clear stale matches immediately so Enter never inserts a result for the previous query.
    setMentionMatches([]);
    if (!mention) return;
    let alive = true;
    const handle = setTimeout(() => {
      void onSearchFiles(mention.query)
        .then((res) => {
          if (alive) {
            setMentionMatches(res);
            setPopoverIdx(0);
          }
        })
        .catch(() => {
          if (alive) setMentionMatches([]);
        });
    }, 110);
    return () => {
      alive = false;
      clearTimeout(handle);
    };
  }, [mention?.query, onSearchFiles]);

  const showSlash = !popoverDismissed && slashQuery !== null && filteredSlash.length > 0;
  const showMention = !popoverDismissed && mention !== null && mentionMatches.length > 0;

  const addImageFiles = async (fileList: FileList | File[]) => {
    if (!supportsVision) return;
    setImgErr("");
    const arr = Array.from(fileList);
    if (images.length + arr.length > MAX_IMAGES) {
      setImgErr(t(lang, "image_limit_err"));
      return;
    }
    const parsed = await Promise.all(arr.map(fileToAttachment));
    const valid = parsed.filter((x): x is ImageAttachment => x !== null);
    if (valid.length !== arr.length) {
      setImgErr(t(lang, "image_limit_err"));
    }
    if (valid.length > 0) {
      onChangeImages([...images, ...valid].slice(0, MAX_IMAGES));
    }
  };

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const items = Array.from(e.clipboardData.items);
    const imgFiles: File[] = [];
    for (const item of items) {
      if (item.type.startsWith("image/")) {
        const f = item.getAsFile();
        if (f) imgFiles.push(f);
      }
    }
    if (imgFiles.length > 0) {
      e.preventDefault();
      void addImageFiles(imgFiles);
    }
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragOver(false);
    if (e.dataTransfer.files.length > 0) {
      void addImageFiles(e.dataTransfer.files);
    }
  };

  const applySlash = (cmd: SlashCommandInfo) => {
    const needsArg = cmd.name === "model" || cmd.name === "remember";
    onChangeDraft(`/${cmd.name}${needsArg ? " " : ""}`);
    setPopoverDismissed(true);
    requestAnimationFrame(() => inputRef.current?.focus());
  };

  const applyMention = (relPath: string) => {
    if (!mention) return;
    const before = draft.slice(0, mention.start);
    const after = draft.slice(cursor);
    const next = `${before}@${relPath} ${after}`;
    onChangeDraft(next);
    setCursor(before.length + relPath.length + 2);
    setPopoverDismissed(true);
    requestAnimationFrame(() => inputRef.current?.focus());
  };

  const submit = () => {
    const trimmed = draft.trim();
    if (!trimmed && images.length === 0) return;
    if (images.length > 0 && trimmed.startsWith("/")) {
      setImgErr("Slash commands cannot be combined with image attachments.");
      return;
    }
    onSend(trimmed, images);
    setImgErr("");
    setPopoverDismissed(false);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (showSlash) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setPopoverIdx((i) => Math.min(filteredSlash.length - 1, i + 1));
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setPopoverIdx((i) => Math.max(0, i - 1));
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        const picked = filteredSlash[popoverIdx];
        if (picked) {
          e.preventDefault();
          applySlash(picked);
          return;
        }
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setPopoverDismissed(true);
        return;
      }
    }
    if (showMention) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setPopoverIdx((i) => Math.min(mentionMatches.length - 1, i + 1));
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setPopoverIdx((i) => Math.max(0, i - 1));
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        const picked = mentionMatches[popoverIdx];
        if (picked) {
          e.preventDefault();
          applyMention(picked);
          return;
        }
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setPopoverDismissed(true);
        return;
      }
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      submit();
    }
  };

  return (
    <div
      className={`chat-pane ${dragOver ? "drag-over" : ""}`}
      onDragOver={(e) => {
        e.preventDefault();
        if (workspace) setDragOver(true);
      }}
      onDragLeave={() => setDragOver(false)}
      onDrop={handleDrop}
    >
      {dragOver && (
        <div className="drop-overlay">
          <ImagePlus size={28} />
          <span>{t(lang, "drop_images_hint")}</span>
        </div>
      )}

      <div className="chat-scroll" ref={scrollRef}>
        <div className="chat-inner">
          {entries.length === 0 && (
            <div className="welcome-card">
              <div className="welcome-logo">
                <span className="brand-dot" />
                <span>Tokion Code</span>
              </div>
              <h1>{t(lang, "welcome_title")}</h1>
              <p>{t(lang, "welcome_sub")}</p>

              <div className="readiness-row">
                <div className={`ready-pill ${workspace ? "ok" : ""}`}>
                  {workspace ? <CheckCircle2 size={13} /> : <FolderOpen size={13} />}
                  <span>{workspace ? t(lang, "workspace_ready") : t(lang, "workspace_missing")}</span>
                </div>
                <div className={`ready-pill ${hasApiKey ? "ok" : "warn"}`}>
                  {hasApiKey ? <CheckCircle2 size={13} /> : <KeyRound size={13} />}
                  <span>{hasApiKey ? t(lang, "provider_ready") : t(lang, "api_key_missing")}</span>
                </div>
              </div>

              <div className="welcome-actions">
                {!workspace && (
                  <button type="button" className="btn" onClick={onPickWorkspace}>
                    <FolderOpen size={14} />
                    {t(lang, "choose_workspace")}
                  </button>
                )}
                {!hasApiKey && (
                  <button type="button" className="btn btn-secondary" onClick={onOpenSettings}>
                    <KeyRound size={14} />
                    {t(lang, "configure_provider")}
                  </button>
                )}
              </div>

              {workspace && hasApiKey && (
                <div className="starter-grid">
                  {(["prompt_arch", "prompt_audit", "prompt_tests"] as const).map((key) => {
                    const label = t(lang, key);
                    return (
                      <button
                        key={key}
                        type="button"
                        className="starter-card"
                        onClick={() => onSend(label, [])}
                      >
                        <Sparkles size={14} className="ico-accent" />
                        <span>{label}</span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {entries.map((entry) => {
            if (entry.kind === "user") {
              return (
                <div key={entry.id} className="msg-user">
                  {entry.images && entry.images.length > 0 && (
                    <div className="msg-img-row">
                      {entry.images.map((img, i) => (
                        <img
                          key={i}
                          src={`data:${img.media_type};base64,${img.data_base64}`}
                          alt={img.name || "attachment"}
                          className="msg-img-thumb"
                        />
                      ))}
                    </div>
                  )}
                  {entry.text && <div>{entry.text}</div>}
                </div>
              );
            }
            if (entry.kind === "assistant") {
              return (
                <AssistantCard
                  key={entry.id}
                  entry={entry}
                  lang={lang}
                  onOpenFileAtLine={onOpenFileAtLine}
                />
              );
            }
            if (entry.kind === "tool") {
              return <ToolCard key={entry.id} entry={entry} lang={lang} />;
            }
            return (
              <div key={entry.id} className="msg-system">
                {entry.text}
              </div>
            );
          })}

          {running && (
            <div className="running-bar">
              <span className="status-dot running" />
              <span>{elapsedSec.toFixed(1)}s</span>
            </div>
          )}
        </div>
      </div>

      <div className="composer-wrap">
        <div className="composer-box">
          {showSlash && (
            <div className="composer-popover">
              {filteredSlash.map((cmd, idx) => (
                <button
                  key={`${cmd.scope}-${cmd.name}`}
                  type="button"
                  className={`popover-item ${idx === popoverIdx ? "active" : ""}`}
                  onMouseEnter={() => setPopoverIdx(idx)}
                  onClick={() => applySlash(cmd)}
                >
                  <span className="mono tool-name">/{cmd.name}</span>
                  <span className="popover-desc">{cmd.description}</span>
                  <span className="dd-badge">{cmd.scope}</span>
                </button>
              ))}
            </div>
          )}

          {showMention && (
            <div className="composer-popover">
              {mentionMatches.map((relPath, idx) => (
                <button
                  key={relPath}
                  type="button"
                  className={`popover-item ${idx === popoverIdx ? "active" : ""}`}
                  onMouseEnter={() => setPopoverIdx(idx)}
                  onClick={() => applyMention(relPath)}
                >
                  <FileCode2 size={12} className="ico-muted" />
                  <span className="mono popover-desc">{relPath}</span>
                </button>
              ))}
            </div>
          )}

          {imgErr && <div className="banner-err">{imgErr}</div>}

          <div className="composer-card">
            {images.length > 0 && (
              <div className="attach-strip">
                {images.map((img, i) => (
                  <div key={i} className="attach-chip">
                    <img
                      src={`data:${img.media_type};base64,${img.data_base64}`}
                      alt={img.name || "attachment"}
                    />
                    <button
                      type="button"
                      className="attach-rm"
                      onClick={() => onChangeImages(images.filter((_, idx) => idx !== i))}
                      aria-label={t(lang, "delete")}
                    >
                      <X size={10} />
                    </button>
                  </div>
                ))}
              </div>
            )}

            <textarea
              ref={inputRef}
              className="composer-input"
              placeholder={workspace ? t(lang, "composer_placeholder") : t(lang, "composer_no_ws")}
              value={draft}
              onChange={(e) => {
                onChangeDraft(e.target.value);
                setCursor(e.target.selectionStart ?? e.target.value.length);
                setPopoverDismissed(false);
                setPopoverIdx(0);
              }}
              onClick={(e) => setCursor(e.currentTarget.selectionStart ?? 0)}
              onKeyUp={(e) => setCursor(e.currentTarget.selectionStart ?? 0)}
              onPaste={handlePaste}
              onKeyDown={onKeyDown}
              disabled={!workspace}
              rows={2}
            />

            <div className="composer-foot">
              <div className="composer-meta">
                <input
                  ref={fileInputRef}
                  type="file"
                  accept="image/png,image/jpeg,image/webp,image/gif"
                  multiple
                  hidden
                  onChange={(e) => {
                    if (e.target.files) void addImageFiles(e.target.files);
                    e.target.value = "";
                  }}
                />
                <button
                  type="button"
                  className="tiny-icon-btn"
                  title={t(lang, "attach_image")}
                  disabled={!workspace || !supportsVision || images.length >= MAX_IMAGES}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <ImagePlus size={15} />
                </button>

                {Boolean(speechCtor) && (
                  <button
                    type="button"
                    className={`tiny-icon-btn ${listening ? "voice-active" : ""}`}
                    title={voiceErr || (listening ? t(lang, "voice_stop") : t(lang, "voice_start"))}
                    disabled={!workspace}
                    onClick={toggleVoice}
                  >
                    {listening ? <MicOff size={15} /> : <Mic size={15} />}
                  </button>
                )}
                {voiceErr && <span className="txt-err" style={{ fontSize: 11 }}>{voiceErr}</span>}

                <button
                  type="button"
                  className="pill pill-btn"
                  title={t(lang, "thinking_effort")}
                  disabled={running}
                  onClick={onCycleThinkingEffort}
                >
                  <Sparkles size={11} />
                  {t(lang, "effort_label")}: {effortLabel}
                </button>

                <span className={`ctx-gauge ${ctxCls}`} title={`${t(lang, "context_usage")}: ${pct}%`}>
                  <span className="ctx-track">
                    <span className="ctx-fill" style={{ width: `${pct}%` }} />
                  </span>
                  <span>{pct}%</span>
                </span>

                <button
                  type="button"
                  className="link-btn"
                  onClick={() => workspace && onSend("/compact", [])}
                  disabled={!workspace || running}
                >
                  {t(lang, "compact")}
                </button>
              </div>

              {running ? (
                <button type="button" className="btn btn-danger" onClick={onCancel}>
                  <Square size={13} />
                  {t(lang, "stop")}
                </button>
              ) : (
                <button
                  type="button"
                  className="btn"
                  onClick={submit}
                  disabled={!workspace || (!draft.trim() && images.length === 0)}
                >
                  <Send size={13} />
                  {t(lang, "send")}
                </button>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
