import type { ChatEntry, DaemonEvent, ImageAttachment, SessionMessage } from "../types";

let seq = 1;
function nextId(prefix: string): string {
  seq += 1;
  return `${prefix}_${seq}`;
}

export function applyDaemonEventToChat(
  entries: ChatEntry[],
  ev: DaemonEvent,
  activeSessionId: string
): ChatEntry[] {
  if (ev.type === "text_delta" && ev.session_id === activeSessionId) {
    const last = entries[entries.length - 1];
    if (last && last.kind === "assistant") {
      return [...entries.slice(0, -1), { ...last, text: last.text + ev.text }];
    }
    return [...entries, { kind: "assistant", id: nextId("as"), text: ev.text, thinking: "" }];
  }

  if (ev.type === "thinking_delta" && ev.session_id === activeSessionId) {
    const last = entries[entries.length - 1];
    if (last && last.kind === "assistant") {
      return [...entries.slice(0, -1), { ...last, thinking: last.thinking + ev.text }];
    }
    return [...entries, { kind: "assistant", id: nextId("as"), text: "", thinking: ev.text }];
  }

  if (ev.type === "tool_call" && ev.session_id === activeSessionId) {
    return [
      ...entries,
      {
        kind: "tool",
        id: nextId("tl"),
        call_id: ev.call_id,
        name: ev.name,
        input_preview: ev.input_preview,
        output_preview: null,
        is_error: false,
        finished: false,
      },
    ];
  }

  if (ev.type === "tool_result" && ev.session_id === activeSessionId) {
    const idx = findLastToolIndex(entries, ev.call_id);
    if (idx === -1) return entries;
    const copy = entries.slice();
    const cur = copy[idx];
    if (cur.kind === "tool") {
      copy[idx] = {
        ...cur,
        output_preview: ev.output_preview,
        is_error: ev.is_error,
        finished: true,
      };
    }
    return copy;
  }

  if (ev.type === "session_compacted" && ev.session_id === activeSessionId) {
    return [
      ...entries,
      {
        kind: "system",
        id: nextId("sys"),
        text: `Compacted ${ev.removed_messages} messages: ${ev.summary_preview}`,
      },
    ];
  }

  if (
    ev.type === "session_status_changed" &&
    ev.session_id === activeSessionId &&
    ev.reason &&
    (ev.status === "failed" || ev.status === "canceled")
  ) {
    return [
      ...entries,
      {
        kind: "system",
        id: nextId("sys"),
        text: `[${ev.status}] ${ev.reason}`,
      },
    ];
  }

  if (
    ev.type === "error" &&
    (ev.session_id === null || ev.session_id === activeSessionId)
  ) {
    return [...entries, { kind: "system", id: nextId("err"), text: `[error] ${ev.message}` }];
  }

  return entries;
}

function findLastToolIndex(entries: ChatEntry[], callId: string): number {
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    const e = entries[i];
    if (e.kind === "tool" && e.call_id === callId) return i;
  }
  return -1;
}

interface RawBlock {
  type?: string;
  text?: string;
  thinking?: string;
  media_type?: string;
  data_base64?: string;
  id?: string;
  name?: string;
  input?: unknown;
  tool_use_id?: string;
  content?: string;
  is_error?: boolean;
}

export function hydrateMessagesToChat(messages: SessionMessage[]): ChatEntry[] {
  const entries: ChatEntry[] = [];
  for (const m of messages) {
    let blocks: RawBlock[] = [];
    try {
      const parsed: unknown = JSON.parse(m.content_json);
      if (Array.isArray(parsed)) blocks = parsed as RawBlock[];
      else blocks = [{ type: "text", text: m.content_json }];
    } catch {
      blocks = [{ type: "text", text: m.content_json }];
    }

    if (m.role === "user") {
      const text = blocks
        .filter((b) => b.type === "text" && typeof b.text === "string")
        .map((b) => b.text ?? "")
        .join("\n");
      const images: ImageAttachment[] = blocks
        .filter(
          (b): b is RawBlock & { media_type: string; data_base64: string } =>
            b.type === "image" &&
            typeof b.media_type === "string" &&
            typeof b.data_base64 === "string"
        )
        .map((b) => ({ media_type: b.media_type, data_base64: b.data_base64 }));
      if (text || images.length > 0) {
        entries.push({
          kind: "user",
          id: m.id,
          text,
          images: images.length > 0 ? images : undefined,
        });
      }
    } else if (m.role === "assistant") {
      const text = blocks
        .filter((b) => b.type === "text" && typeof b.text === "string")
        .map((b) => b.text ?? "")
        .join("");
      const thinking = blocks
        .filter((b) => b.type === "thinking" && typeof b.thinking === "string")
        .map((b) => b.thinking ?? "")
        .join("");
      if (text || thinking) {
        entries.push({ kind: "assistant", id: m.id, text, thinking });
      }
      for (const b of blocks) {
        if (b.type === "tool_use" && b.id && b.name) {
          const preview = JSON.stringify(b.input ?? {}).slice(0, 240);
          entries.push({
            kind: "tool",
            id: `${m.id}_${b.id}`,
            call_id: b.id,
            name: b.name,
            input_preview: preview,
            output_preview: null,
            is_error: false,
            finished: true,
          });
        }
      }
    } else if (m.role === "tool") {
      for (const b of blocks) {
        if (b.type === "tool_result" && b.tool_use_id) {
          const idx = findLastToolIndex(entries, b.tool_use_id);
          if (idx !== -1 && entries[idx].kind === "tool") {
            entries[idx] = {
              ...entries[idx],
              output_preview: (b.content ?? "").slice(0, 1200),
              is_error: Boolean(b.is_error),
              finished: true,
            };
          }
        }
      }
    }
  }
  return entries;
}
