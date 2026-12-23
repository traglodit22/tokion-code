import { describe, expect, it } from "vitest";
import { parseMarkdown } from "../lib/markdown";
import { applyDaemonEventToChat, hydrateMessagesToChat } from "../lib/reducer";
import type { ChatEntry, SessionMessage } from "../types";

describe("markdown parser", () => {
  it("parses headings, code fences, diffs, lists, and keeps HTML literal", () => {
    const md = [
      "# Привет мир",
      "- Пункт с `кодом` и **жирным**",
      "<script>alert(1)</script>",
      "```diff",
      "@@ -1 +1 @@",
      "-old",
      "+new",
      "```",
    ].join("\n");
    const blocks = parseMarkdown(md);
    expect(blocks[0].type).toBe("heading");
    expect(blocks[1].type).toBe("list");
    expect(blocks[2].type).toBe("paragraph");
    if (blocks[2].type === "paragraph") {
      expect(blocks[2].spans[0]).toEqual({ type: "text", text: "<script>alert(1)</script>" });
    }
    expect(blocks[3].type).toBe("diff");
  });
});

describe("chat reducer", () => {
  it("merges text/thinking deltas and pairs tool calls with results", () => {
    let entries: ChatEntry[] = [];
    entries = applyDaemonEventToChat(
      entries,
      { type: "thinking_delta", session_id: "s1", text: "plan" },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      { type: "text_delta", session_id: "s1", text: "Hi " },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      { type: "text_delta", session_id: "s1", text: "world" },
      "s1"
    );
    expect(entries).toHaveLength(1);
    expect(entries[0]).toMatchObject({ kind: "assistant", text: "Hi world", thinking: "plan" });

    entries = applyDaemonEventToChat(
      entries,
      { type: "tool_call", session_id: "s1", call_id: "c1", name: "read", input_preview: "{}" },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      { type: "tool_result", session_id: "s1", call_id: "c1", is_error: false, output_preview: "ok" },
      "s1"
    );
    expect(entries[1]).toMatchObject({
      kind: "tool",
      call_id: "c1",
      finished: true,
      output_preview: "ok",
    });
  });

  it("hydrates persisted SQLite messages cleanly", () => {
    const msgs: SessionMessage[] = [
      {
        id: "m1",
        session_id: "s1",
        role: "user",
        content_json: JSON.stringify([{ type: "text", text: "check" }]),
        input_tokens: 5,
        output_tokens: 0,
        cost_micros: 0,
        created_at: "2026-12-23T00:00:00Z",
      },
      {
        id: "m2",
        session_id: "s1",
        role: "assistant",
        content_json: JSON.stringify([
          { type: "text", text: "reading" },
          { type: "tool_use", id: "t1", name: "read", input: { path: "a.rs" } },
        ]),
        input_tokens: 10,
        output_tokens: 4,
        cost_micros: 0,
        created_at: "2026-12-23T00:00:01Z",
      },
      {
        id: "m3",
        session_id: "s1",
        role: "tool",
        content_json: JSON.stringify([
          { type: "tool_result", tool_use_id: "t1", content: "fn main(){}", is_error: false },
        ]),
        input_tokens: 0,
        output_tokens: 0,
        cost_micros: 0,
        created_at: "2026-12-23T00:00:02Z",
      },
    ];
    const hydrated = hydrateMessagesToChat(msgs);
    expect(hydrated).toHaveLength(3);
    expect(hydrated[2]).toMatchObject({ kind: "tool", call_id: "t1", output_preview: "fn main(){}" });
  });
});
