import { useState, type KeyboardEvent } from "react";
import { ChevronDown, ChevronRight, Send, Square, Wrench } from "lucide-react";
import { parseMarkdown, type InlineSpan } from "../lib/markdown";
import type { ChatEntry, SessionStatus } from "../types";

interface ChatPaneProps {
  entries: ChatEntry[];
  status: SessionStatus;
  hasApiKey: boolean;
  workspace: string;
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

function MarkdownView({ text }: { text: string }) {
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
              <div className="md-code-head">{b.lang || "code"}</div>
              <pre className="md-code-pre">{b.content}</pre>
            </div>
          );
        }
        if (b.type === "diff") {
          return (
            <div key={i} className="md-code-wrap">
              <div className="md-code-head">diff</div>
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

function ToolCard({ entry }: { entry: Extract<ChatEntry, { kind: "tool" }> }) {
  const [expanded, setExpanded] = useState(entry.is_error);
  const badgeColor = !entry.finished ? "#eab308" : entry.is_error ? "#ef4444" : "#22c55e";
  const badgeLabel = !entry.finished ? "running" : entry.is_error ? "error" : "ok";

  return (
    <div className="tool-card">
      <button type="button" className="tool-head" onClick={() => setExpanded((x) => !x)}>
        {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        <Wrench size={12} color={badgeColor} />
        <span className="tool-name">{entry.name}</span>
        <span className="tool-arg">{entry.input_preview}</span>
        <span style={{ color: badgeColor, fontWeight: 600 }}>{badgeLabel}</span>
      </button>
      {expanded && entry.output_preview && (
        <pre className="tool-out">{entry.output_preview}</pre>
      )}
    </div>
  );
}

function AssistantCard({ entry }: { entry: Extract<ChatEntry, { kind: "assistant" }> }) {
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
            <span>Thinking ({entry.thinking.length} chars)</span>
          </button>
          {showThink && <pre className="tool-out">{entry.thinking}</pre>}
        </div>
      )}
      {entry.text && <MarkdownView text={entry.text} />}
    </div>
  );
}

export function ChatPane({
  entries,
  status,
  hasApiKey,
  workspace,
  onSend,
  onCancel,
  onOpenSettings,
  onPickWorkspace,
}: ChatPaneProps) {
  const [draft, setDraft] = useState("");
  const running = status === "running" || status === "waiting_approval";

  const submit = () => {
    const trimmed = draft.trim();
    if (!trimmed) return;
    onSend(trimmed);
    setDraft("");
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      submit();
    }
  };

  return (
    <>
      <div className="chat-scroll">
        <div className="chat-inner">
          {entries.length === 0 && (
            <div className="welcome-card">
              <h1>Tokion Code Desktop</h1>
              <p>
                Native Rust coding engine with streaming edits, git checkpoints, MCP tools, and
                LSP diagnostics — powered by APIrf, Tokion, or your own BYOK key.
              </p>
              {!workspace && (
                <div>
                  <button type="button" className="btn" onClick={onPickWorkspace}>
                    Choose workspace folder
                  </button>
                </div>
              )}
              {!hasApiKey && (
                <div className="banner-err" style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <span>API key not configured yet.</span>
                  <button type="button" className="btn-ghost" onClick={onOpenSettings}>
                    Configure Provider
                  </button>
                </div>
              )}
              {workspace && hasApiKey && (
                <div className="chip-row">
                  {[
                    "Explain the architecture of this repository",
                    "Find potential bugs or security issues",
                    "Run tests and summarize failures",
                  ].map((prompt) => (
                    <button
                      key={prompt}
                      type="button"
                      className="btn-ghost"
                      onClick={() => onSend(prompt)}
                    >
                      {prompt}
                    </button>
                  ))}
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
              return <AssistantCard key={entry.id} entry={entry} />;
            }
            if (entry.kind === "tool") {
              return <ToolCard key={entry.id} entry={entry} />;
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
              <span>/build</span>
              <span>/plan</span>
              <span>/review</span>
              <span>/compact</span>
              <span>/undo</span>
              <span>/clear</span>
              <span>/model &lt;id&gt;</span>
            </div>
          )}
          <div className="composer-row">
            <textarea
              className="composer-input"
              placeholder={
                workspace
                  ? "Ask Tokion Code to inspect, edit, or run tests… (Enter to send, Shift+Enter newline)"
                  : "Select a workspace folder first…"
              }
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={onKeyDown}
              disabled={!workspace}
              rows={2}
            />
            {running ? (
              <button type="button" className="btn btn-danger" onClick={onCancel}>
                <Square size={14} />
                Stop
              </button>
            ) : (
              <button
                type="button"
                className="btn"
                onClick={submit}
                disabled={!workspace || !draft.trim()}
              >
                <Send size={14} />
                Send
              </button>
            )}
          </div>
        </div>
      </div>
    </>
  );
}
