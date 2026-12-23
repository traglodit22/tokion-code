import { describe, expect, it } from "vitest";
import { extractMentionQuery, parseFileLineRef } from "../components/ChatPane";
import { parseDiffHunks, parseStatusLines } from "../components/DiffPane";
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

  it("parses multi-hunk git diffs into valid standalone patches and pins npx MCP versions", () => {
    const sample = [
      "diff --git a/src/foo.rs b/src/foo.rs",
      "index 1111111..2222222 100644",
      "--- a/src/foo.rs",
      "+++ b/src/foo.rs",
      "@@ -1 +1 @@",
      "-old1",
      "+new1",
      "@@ -10 +10 @@",
      "-old2",
      "+new2",
    ].join("\n");
    const files = parseDiffHunks(sample);
    expect(files).toHaveLength(1);
    expect(files[0].path).toBe("src/foo.rs");
    expect(files[0].hunks).toHaveLength(2);
    expect(files[0].hunks[0].patch).toContain("diff --git a/src/foo.rs b/src/foo.rs\n");
    expect(files[0].hunks[0].patch).toContain("@@ -1 +1 @@\n-old1\n+new1\n");
    expect(files[0].hunks[0].patch).not.toContain("+new2");
    expect(files[0].hunks[1].patch.endsWith("\n")).toBe(true);

    // Preserves CRLF line endings inside patch, flags truncation & /dev/null unsupported patches.
    const crlfDiff = "diff --git a/w.txt b/w.txt\n--- a/w.txt\n+++ b/w.txt\n@@ -1 +1 @@\n-a\r\n+b\r\n";
    const crlfFiles = parseDiffHunks(crlfDiff);
    expect(crlfFiles[0].hunks[0].patch).toContain("-a\r\n+b\r\n");

    const truncDiff = "diff --git a/t.txt b/t.txt\n--- a/t.txt\n+++ b/t.txt\n@@ -1 +1 @@\n-a\n+b\n…[diff truncated]\n";
    expect(parseDiffHunks(truncDiff)[0].hunks[0].truncated).toBe(true);

    const newFileDiff = "diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+hi\n";
    expect(parseDiffHunks(newFileDiff)[0].hunks[0].unsupported).toBe(true);

    expect(parseStatusLines(' M "dir/my file.txt"\n')).toEqual([
      { status: "M", path: "dir/my file.txt" },
    ]);

    for (const preset of MCP_CATALOG) {
      if (preset.command === "npx") {
        const pkgArg = preset.args[1] ?? "";
        expect(pkgArg).toMatch(/@\d+\.\d+\.\d+$/);
        expect(pkgArg).not.toContain("@latest");
      } else if (preset.command === "uvx") {
        const pkgArg = preset.args[0] ?? "";
        expect(pkgArg).toMatch(/==\d+\.\d+\.\d+$/);
      }
    }
  });
});
