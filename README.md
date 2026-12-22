# Tokion Code

Open-source Rust meta-harness for AI coding agents (**Claude Code**, **Codex CLI**, **OpenCode**, and any CLI via PTY such as **Aider** or **DeepSeek Harness**). Run agents 24/7 on your PC or VPS and control them securely from your browser or phone over zero-knowledge E2E encryption.

[Русская версия ниже](#русская-версия)

---

## Features

- **Single static Rust binary** (~10–15 MB, no Electron, no Node.js runtime required for the daemon).
- **Official machine protocols — no fragile ANSI scraping:**
  - **Claude Code:** `claude -p --output-format stream-json --input-format stream-json --verbose`
  - **Codex CLI:** `codex app-server` (JSON-RPC 2.0 over stdio)
  - **OpenCode:** `opencode acp` (Agent Client Protocol JSON-RPC over stdio)
  - **Universal PTY:** `portable-pty` fallback for Aider, shell, or any other CLI agent
- **Parallel isolated sessions** using real `git worktree` checkouts (`.tokion-worktrees/<slug>`), bounded live diff viewer, zero shell interpolation.
- **One-tap safety approval gates:** deterministic risk classification (`Low`, `Medium`, `High`) for dangerous commands (`rm -rf`, `sudo`, `git push --force`, `curl | bash`, `.env`/`.ssh` reads, etc.) with timeout auto-deny.
- **Zero-knowledge E2E relay:** outbound WebSocket with X25519 ECDH + per-epoch HKDF-SHA256 + ChaCha20-Poly1305 AEAD, fresh random 16-byte epoch per connection (RFC 8439 nonce uniqueness), direction-separated nonces, encrypted pairing (`RelayFrame::PairRequest`), strict monotonic sequence numbers, retired-epoch replay protection, and AAD binding. The relay never sees source code, prompts, commands, or pairing codes.
- **One-tap safety approval gates:** deterministic risk classification (`Low`, `Medium`, `High`) with unknown side-effecting tool calls defaulting to `Medium` (requiring approval in `Safe`/`AlwaysAsk` modes), pre-spawn PTY command approval, and `--permission-mode plan` for headless Claude Code when `--policy always_ask` is active.
- **Built-in 5-field cron scheduler** for overnight refactors and automated audits.
- **Embedded mobile-first Web/PWA UI** compiled straight into the binary (`include_str!`), protected by constant-time Bearer token auth and strict WebSocket `Origin` checks.
- **APIrf / Tokion presets + full BYOK:** connect in 1 step to `apirf.ru` (RUB, no VPN), `tokion.io` (USD), or any custom OpenAI/Anthropic-compatible provider.

## Quickstart

```bash
# 1. Build from source (or download from GitHub Releases)
cargo build --release --workspace
sudo cp target/release/tokion-code /usr/local/bin/

# 2. Check installed agents & git
tokion-code doctor

# 3. Configure API provider (apirf | tokion | custom BYOK)
tokion-code login --provider apirf

# 4. Run daemon (local PWA + optional E2E relay)
tokion-code serve --workspace ~/projects/my-app

# 5. Pair a phone / remote browser (prints 5-min one-time QR code)
tokion-code pair

# 6. Optional: install 24/7 user service (systemd on Linux, launchd on macOS)
tokion-code install-service
```

## Security Architecture

```text
[Phone / Remote Web UI]
        │  X25519 + HKDF-SHA256 + ChaCha20-Poly1305 AEAD
        │  (direction-separated nonces, strict monotonic seq, AAD)
        ▼
[Zero-Knowledge Relay (wss://apirf.ru/relay/ws or self-hosted)]
        │  Forwards opaque ciphertext envelopes only
        ▼
[tokion-code daemon (PC / VPS)]
        ├── ApprovalBroker (blocks High/Medium commands until approved)
        ├── GitWorktreeManager (canonicalized paths under .tokion-worktrees/)
        ├── CronScheduler (5-field UTC cron)
        └── Adapters: Claude Code · Codex CLI · OpenCode · PTY
```

---

## Русская версия

**Tokion Code** — лёгкий open-source мета-харнесс на Rust для управления ИИ-агентами (**Claude Code**, **Codex CLI**, **OpenCode**, **Aider/PTY**) в одном окне 24/7 на ПК или VPS с E2E-шифрованным управлением с телефона.

- **Без Electron и Node.js:** один статический бинарник со встроенным мобильным Web/PWA интерфейсом.
- **Нативные протоколы агентов:** `stream-json` (Claude Code), `app-server` (Codex CLI), `acp` (OpenCode), `portable-pty` (Aider и любой другой CLI).
- **Zero-knowledge E2E-шифрование:** X25519 + HKDF-SHA256 + ChaCha20-Poly1305 с защитой от повторов (`seq`) и подмены (`AAD`). Релей не видит код, промпты и команды.
- **Контроль безопасности:** перехват опасных команд (`rm -rf`, `sudo`, `git push --force`, `curl | bash`, доступ к `.env`/`.ssh`) с одобрением в 1 тап и авто-отказом по таймауту.
- **Поддержка APIrf (`apirf.ru`), Tokion (`tokion.io`) и BYOK:** можно использовать любые свои ключи.

## License

MIT © 2026 Tokion
