# Tokion Code

Open-source Rust AI coding agent & meta-harness (OpenCode-grade native engine + rich `ratatui` TUI + optional external CLI adapters for **Claude Code**, **Codex CLI**, **OpenCode**, and **PTY**). Works out of the box with a single API key (`apirf.ru`, `tokion.io`, or any custom OpenAI/Anthropic-compatible BYOK provider), with persistent SQLite sessions, git checkpoints, MCP, LSP diagnostics, and zero-knowledge E2E remote control.

[Русская версия ниже](#русская-версия)

---

## Features (v0.2)

- **Native Rust agent engine (`crates/core`):** direct SSE streaming for **Anthropic Messages** (prompt caching + extended thinking + signatures) and **OpenAI Chat Completions** (multi-chunk `tool_calls` + `reasoning_content` + cached tokens).
- **Cross-platform Desktop App (`apps/desktop`, Tauri v2) + shared React/TS/Vite UI (`apps/ui`):** native `.dmg` (macOS arm64/x64), `.msi`/`.exe` (Windows x64), and `.AppImage`/`.deb` (Linux x64) talking directly to `tokion-code-core` (and works in browsers via `WebDaemonTransport`).
- **Rich terminal TUI (`crates/tui`, `ratatui`):** streaming markdown & diff rendering, `BUILD` / `PLAN` / `REVIEW` modes (`Tab`), model picker (`Ctrl+P`), persistent SQLite session switcher (`Ctrl+S`), live git diff (`Ctrl+D`), collapsible sidebar (`Ctrl+B`), approval modal (`Y`/`A`/`N`), and UTF-8/Cyrillic-safe composer.
- **Fast built-in tools:** `read`, `write`, `edit` (atomic + unified diff + permission preservation), `ls`, `glob`, `grep` (symlink-safe + skips sensitive files), `bash` (`env_clear()` allowlist + Unix process-group kill), SSRF-hardened `web_fetch`, `todo`, and read-only `subagent`.
- **SQLite persistence & non-destructive undo:** sessions, messages, checkpoints (temp `GIT_INDEX_FILE` — never touches your real `.git/index`), and compaction preserving `ToolUse`/`ToolResult` pairs.
- **MCP client & optional LSP diagnostics:** `stdio`/`http` MCP servers from user config (`DaemonConfig.mcp_servers`) + automatic best-effort diagnostics via `rust-analyzer`, `typescript-language-server`, `pyright-langserver`, or `gopls`.
- **Optional external adapters:** still supports **Claude Code** (`stream-json`), **Codex CLI** (`app-server`), **OpenCode** (`acp`), and **PTY**.
- **Zero-knowledge E2E relay + embedded Web/PWA + `@tokionaibot` bridge:** control agents 24/7 from your browser or phone.

## Install

```bash
# macOS (Apple Silicon & Intel) / Linux (x64 & arm64)
curl -fsSL https://raw.githubusercontent.com/traglodit22/tokion-code/main/scripts/install.sh | bash

# Windows (PowerShell)
irm https://raw.githubusercontent.com/traglodit22/tokion-code/main/scripts/install.ps1 | iex

# Or build from source
cargo build --release --workspace
```

## Quickstart

```bash
# 1. Check engine, SQLite, LSP servers & optional external CLIs
tokion-code doctor

# 2. Configure API provider (apirf | tokion | custom BYOK)
tokion-code login --provider apirf --api-key YOUR_KEY

# 3. Launch interactive TUI in current directory
tokion-code

# 4. Headless one-shot run
tokion-code run "Explain the architecture of this repo"

# 5. Run 24/7 daemon (local Web/PWA + optional E2E relay & Telegram bridge)
tokion-code serve --workspace ~/projects/my-app

# 6. Build or run Desktop App (Tauri v2 + React/TS/Vite)
pnpm --dir apps/ui install && pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev
```

---

## Русская версия

**Tokion Code** — open-source аналог OpenCode на Rust: нативный ИИ-агент для кода с терминальным TUI на `ratatui`, работающий из коробки с одним API-ключом (`apirf.ru` без VPN, `tokion.io` или любой BYOK). Дополнительно поддерживает внешние CLI (**Claude Code**, **Codex CLI**, **OpenCode**, **PTY**) и удалённое управление через zero-knowledge E2E релей.

- **Запуск без сторонних CLI:** `tokion-code login --provider apirf --api-key КЛЮЧ && tokion-code`
- **Режимы:** `BUILD`, `PLAN` (только чтение), `REVIEW` (аудит) — переключение по `Tab`
- **Инструменты:** `read`, `write`, `edit`, `ls`, `glob`, `grep`, `bash`, `web_fetch` (с защитой от SSRF), `todo`, `subagent`, MCP и опциональная диагностика LSP
- **История и откат:** сессии в SQLite, неразрушающие git-чекпоинты (`/undo`), авто-компактизация (`/compact`)
- **Кросс-платформенные релизы:** macOS (`arm64` / `x64`), Linux (`x64` / `arm64`), Windows (`x64`) с проверкой SHA-256

## License

MIT © 2026 Tokion
