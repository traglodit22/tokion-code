import { describe, expect, it } from "vitest";
import { extractMentionQuery, parseFileLineRef } from "../components/ChatPane";
import { parseStatusLines } from "../components/DiffPane";
import { filterDropdownOptions } from "../components/ui/Dropdown";
import { normalizeLang, t } from "../lib/i18n";
import { parseMarkdown } from "../lib/markdown";
import { buildPresetMcpInput, maskSecretArgs, MCP_CATALOG } from "../lib/mcpCatalog";
import { applyDaemonEventToChat, hydrateMessagesToChat } from "../lib/reducer";
import type { ChatEntry, SessionMessage } from "../types";

describe("markdown parser", () => {
  it("parses headings, code fences, diffs, lists, and keeps HTML literal", () => {
    const md = [
      "# Title",
      "Some `code` and **bold** and <script>alert(1)</script>",
      "- item 1",
      "- item 2",
      "```rust",
      "fn main() {}",
      "```",
      "```diff",
      "+added",
      "-removed",
      "```",
    ].join("\n");
    const blocks = parseMarkdown(md);
    expect(blocks[0].type).toBe("heading");
    expect(blocks[1].type).toBe("paragraph");
    expect(blocks[2].type).toBe("list");
    expect(blocks[3].type).toBe("code");
    expect(blocks[4].type).toBe("diff");
  });
});

describe("chat reducer", () => {
  it("merges text/thinking deltas and pairs tool calls with results", () => {
    let entries: ChatEntry[] = [];
    entries = applyDaemonEventToChat(
      entries,
      { type: "thinking_delta", session_id: "s1", text: "Plan " },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      { type: "text_delta", session_id: "s1", text: "Hello " },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      { type: "text_delta", session_id: "s1", text: "world" },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      {
        type: "tool_call",
        session_id: "s1",
        call_id: "c1",
        name: "read",
        input_preview: '{"path":"a.rs"}',
      },
      "s1"
    );
    entries = applyDaemonEventToChat(
      entries,
      {
        type: "tool_result",
        session_id: "s1",
        call_id: "c1",
        is_error: false,
        output_preview: "fn a() {}",
      },
      "s1"
    );
    expect(entries).toHaveLength(2);
    expect(entries[0]).toMatchObject({ kind: "assistant", thinking: "Plan ", text: "Hello world" });
    expect(entries[1]).toMatchObject({ kind: "tool", finished: true, is_error: false });
  });

  it("hydrates persisted SQLite messages cleanly", () => {
    const msgs: SessionMessage[] = [
      {
        id: "m1",
        session_id: "s1",
        role: "user",
        content_json: JSON.stringify([{ type: "text", text: "Check git" }]),
        input_tokens: 0,
        output_tokens: 0,
        cost_micros: 0,
        created_at: "",
      },
      {
        id: "m2",
        session_id: "s1",
        role: "assistant",
        content_json: JSON.stringify([
          { type: "thinking", thinking: "Running git" },
          { type: "tool_use", id: "t1", name: "bash", input: { command: "git status" } },
        ]),
        input_tokens: 10,
        output_tokens: 20,
        cost_micros: 0,
        created_at: "",
      },
      {
        id: "m3",
        session_id: "s1",
        role: "tool",
        content_json: JSON.stringify([
          { type: "tool_result", tool_use_id: "t1", content: "clean", is_error: false },
        ]),
        input_tokens: 0,
        output_tokens: 0,
        cost_micros: 0,
        created_at: "",
      },
    ];
    const entries = hydrateMessagesToChat(msgs);
    expect(entries).toHaveLength(3);
    expect(entries[2]).toMatchObject({ kind: "tool", output_preview: "clean" });
  });
});

describe("i18n and UI helpers", () => {
  it("defaults to English and switches cleanly to Russian", () => {
    expect(normalizeLang(undefined)).toBe("en");
    expect(normalizeLang("ru")).toBe("ru");
    expect(t("en", "settings_title")).toBe("Settings");
    expect(t("ru", "settings_title")).toBe("Настройки");
  });

  it("filters custom dropdown options by label, value, and badge", () => {
    const opts = [
      { value: "claude-sonnet-5.5", label: "Claude Sonnet", badge: "think" },
      { value: "gpt-6.2-astra", label: "GPT Astra", badge: "openai" },
    ];
    expect(filterDropdownOptions(opts, "think")).toHaveLength(1);
    expect(filterDropdownOptions(opts, "astra")[0].value).toBe("gpt-6.2-astra");
    expect(filterDropdownOptions(opts, "")).toHaveLength(2);
  });

  it("parses git status --short output accurately", () => {
    const parsed = parseStatusLines(" M src/App.tsx\n?? README.md\n");
    expect(parsed).toEqual([
      { status: "M", path: "src/App.tsx" },
      { status: "??", path: "README.md" },
    ]);
  });

  it("hydrates image blocks and parses @mention + file:line tokens", () => {
    const msgs: SessionMessage[] = [
      {
        id: "m-img",
        session_id: "s1",
        role: "user",
        content_json: JSON.stringify([
          { type: "image", media_type: "image/png", data_base64: "iVBORw0KGgo=" },
          { type: "text", text: "Fix this layout" },
        ]),
        input_tokens: 0,
        output_tokens: 0,
        cost_micros: 0,
        created_at: "",
      },
    ];
    const entries = hydrateMessagesToChat(msgs);
    expect(entries).toHaveLength(1);
    expect(entries[0]).toMatchObject({
      kind: "user",
      text: "Fix this layout",
      images: [{ media_type: "image/png", data_base64: "iVBORw0KGgo=" }],
    });

    expect(extractMentionQuery("check @src/app", 14)).toEqual({ start: 6, query: "src/app" });
    expect(extractMentionQuery("plain text", 10)).toBeNull();
    expect(parseFileLineRef("crates/core/src/engine.rs:42")).toEqual({
      path: "crates/core/src/engine.rs",
      line: 42,
    });
    expect(parseFileLineRef("not-a-file-ref")).toBeNull();
    expect(t("en", "tab_memory")).toBe("Memory");
    expect(t("ru", "tab_memory")).toBe("Память");
  });

  it("masks secret URLs in MCP args and requires secrets for protected presets", () => {
    expect(maskSecretArgs(["-y", "pkg", "postgresql://user:supersecret@db:5432/app"])).toBe(
      "-y pkg postgresql://user:••••@db:5432/app"
    );
    const gh = MCP_CATALOG.find((p) => p.id === "github")!;
    const pg = MCP_CATALOG.find((p) => p.id === "postgres")!;
    expect(() => buildPresetMcpInput(gh, "/repo", "")).toThrow(/secret/i);
    expect(() => buildPresetMcpInput(pg, "/repo", "   ")).toThrow(/secret/i);
    const ok = buildPresetMcpInput(gh, "/repo", "ghp_test123");
    expect(ok.env).toEqual({ GITHUB_PERSONAL_ACCESS_TOKEN: "ghp_test123" });
  });
});
