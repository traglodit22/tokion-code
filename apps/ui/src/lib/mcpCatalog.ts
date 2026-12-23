import type { UpsertMcpServerInput } from "../types";

export interface McpCatalogPreset {
  id: string;
  title: string;
  descEn: string;
  descRu: string;
  transport: "stdio" | "http";
  command?: string;
  args: string[];
  url?: string;
  envKey?: string;
  envPlaceholder?: string;
  needsWorkspaceArg?: boolean;
}

export const MCP_CATALOG: McpCatalogPreset[] = [
  {
    id: "filesystem",
    title: "Filesystem",
    descEn: "Read/write files inside the active project folder",
    descRu: "Чтение и запись файлов внутри открытого проекта",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-filesystem@2.5.0"],
    needsWorkspaceArg: true,
  },
  {
    id: "github",
    title: "GitHub",
    descEn: "Issues, PRs, code search, and repo actions",
    descRu: "Issues, PR, поиск по коду и работа с репозиториями",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-github@2025.4.8"],
    envKey: "GITHUB_PERSONAL_ACCESS_TOKEN",
    envPlaceholder: "ghp_...",
  },
  {
    id: "postgres",
    title: "PostgreSQL",
    descEn: "Read-only schema inspection & SQL queries",
    descRu: "Просмотр схем и SQL-запросы к PostgreSQL",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-postgres@0.6.2"],
    envKey: "POSTGRES_URL",
    envPlaceholder: "postgresql://user:pass@localhost:5432/db",
  },
  {
    id: "playwright",
    title: "Playwright",
    descEn: "Headless browser automation & UI testing",
    descRu: "Автоматизация браузера и проверка UI",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@playwright/mcp@0.0.88"],
  },
  {
    id: "context7",
    title: "Context7 Docs",
    descEn: "Up-to-date framework & library documentation",
    descRu: "Актуальная документация библиотек и фреймворков",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@upstash/context7-mcp@4.9.19"],
  },
  {
    id: "tokion-tools",
    title: "Tokion Tools",
    descEn: "Live balance, website security audits & marketplace API via tokion-code",
    descRu: "Живой баланс, аудит безопасности сайтов и заявки маркетплейса",
    transport: "stdio",
    command: "tokion-code",
    args: ["mcp-serve"],
  },
  {
    id: "fetch",
    title: "Web Fetch",
    descEn: "Fetch & convert web pages to clean Markdown",
    descRu: "Загрузка веб-страниц и конвертация в Markdown",
    transport: "stdio",
    command: "uvx",
    args: ["mcp-server-fetch==2026.12.18"],
  },
  {
    id: "sequential-thinking",
    title: "Sequential Thinking",
    descEn: "Structured step-by-step reasoning scratchpad",
    descRu: "Структурированное пошаговое рассуждение",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-sequential-thinking@2.2.2"],
  },
  {
    id: "memory-graph",
    title: "Knowledge Graph",
    descEn: "Persistent entity/relation graph memory",
    descRu: "Долгая графовая память сущностей и связей",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-memory@2.2.4"],
  },
];

export function maskSecretArgs(args: string[] | undefined): string {
  if (!args || args.length === 0) return "";
  return args
    .map((a) => a.replace(/(:\/\/[^:\s/@]+:)[^@\s/]+(@)/g, "$1••••$2"))
    .join(" ");
}

export function buildPresetMcpInput(
  preset: McpCatalogPreset,
  workspace: string,
  secretValue?: string
): UpsertMcpServerInput {
  const args = [...preset.args];
  if (preset.needsWorkspaceArg && workspace) {
    args.push(workspace);
  }
  const env: Record<string, string> = {};
  const trimmed = secretValue?.trim() ?? "";
  if (preset.envKey) {
    if (!trimmed) {
      throw new Error(`Missing required secret for ${preset.title}`);
    }
    if (preset.id === "postgres") {
      args.push(trimmed);
    } else {
      env[preset.envKey] = trimmed;
    }
  }
  return {
    name: preset.id,
    transport: preset.transport,
    command: preset.command,
    args,
    env,
    url: preset.url,
    headers: {},
    enabled: true,
  };
}
