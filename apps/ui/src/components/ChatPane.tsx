import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  FolderOpen,
  KeyRound,
  Send,
  Sparkles,
  Square,
  Wrench,
} from "lucide-react";
import { t } from "../lib/i18n";
import { parseMarkdown, type InlineSpan } from "../lib/markdown";
import type { ChatEntry, SessionStatus, UiLanguage } from "../types";

interface ChatPaneProps {
  lang: UiLanguage;
  entries: ChatEntry[];
  status: SessionStatus;
  hasApiKey: boolean;
  workspace: string;
  thinkingBudget: number | null;
  pendingMention: string | null;
  onConsumeMention: () => void;
  draft: string;
  onChangeDraft: (text: string) => void;
  onSend: (text: string) => void;
  onCancel: () => void;
  onOpenSettings: () => void;
  onPickWorkspace: () => void;
}

function renderSpans(spans: InlineSpan[]) {
  return spans.map((sp, i) => {
    if (sp.type === "code") {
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

function CopyButton({ text, lang }: { text: string; lang: UiLanguage }) {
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
      <span>{copied ? t(lang, "copied") : t(lang, "copy")}</span>
    </button>
  );
}

function MarkdownView({ text, lang }: { text: string; lang: UiLanguage }) {
  const blocks = parseMarkdown(text);
  return (
    <div>
      {blocks.map((b, i) => {
        if (b.type === "heading") {
          if (b.level === 1) return <h1 key={i} className="md-h1">{renderSpans(b.spans)}</h1>;
          if (b.level === 2) return <h2 key={i} className="md-h2">{renderSpans(b.spans)}</h2>;
          return <h3 key={i} className="md-h3">{renderSpans(b.spans)}</h3>;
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
                <li key={li}>{renderSpans(it)}</li>
              ))}
            </ul>
          );
        }
        return (
          <p key={i} className="md-p">
            {renderSpans(b.spans)}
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
  const [expanded, setExpanded] = useState(entry.is_error);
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
        <pre className="tool-out">{entry.output_preview}</pre>
      )}
    </div>
  );
}

function AssistantCard({
  entry,
  lang,
}: {
  entry: Extract<ChatEntry, { kind: "assistant" }>;
  lang: UiLanguage;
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
      {entry.text && <MarkdownView text={entry.text} lang={lang} />}
    </div>
  );
}

export function ChatPane({
  lang,
  entries,
  status,
  hasApiKey,
  workspace,
  thinkingBudget,
  pendingMention,
  onConsumeMention,
  draft,
  onChangeDraft,
  onSend,
  onCancel,
  onOpenSettings,
  onPickWorkspace,
}: ChatPaneProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const running = status === "running" || status === "waiting_approval";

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

  const submit = () => {
    const trimmed = draft.trim();
    if (!trimmed) return;
    onSend(trimmed);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      submit();
    }
  };

  return (
    <div className="chat-pane">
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
                        onClick={() => onSend(label)}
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
                  {entry.text}
                </div>
              );
            }
            if (entry.kind === "assistant") {
              return <AssistantCard key={entry.id} entry={entry} lang={lang} />;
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
        </div>
      </div>

      <div className="composer-wrap">
        <div className="composer-box">
          {draft.startsWith("/") && (
            <div className="slash-bar">
              {["/build", "/plan", "/review", "/compact", "/undo", "/clear"].map((cmd) => (
                <button
                  key={cmd}
                  type="button"
                  className="slash-chip"
                  onClick={() => onChangeDraft(`${cmd} `)}
                >
                  {cmd}
                </button>
              ))}
            </div>
          )}
          <div className="composer-card">
            <textarea
              ref={inputRef}
              className="composer-input"
              placeholder={
                workspace ? t(lang, "composer_placeholder") : t(lang, "composer_no_ws")
              }
              value={draft}
              onChange={(e) => onChangeDraft(e.target.value)}
              onKeyDown={onKeyDown}
              disabled={!workspace}
              rows={2}
            />
            <div className="composer-foot">
              <div className="composer-meta">
                {thinkingBudget && (
                  <span className="pill">
                    <Sparkles size={11} />
                    {Math.round(thinkingBudget / 1000)}k think
                  </span>
                )}
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => workspace && onSend("/compact")}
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
                  disabled={!workspace || !draft.trim()}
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
