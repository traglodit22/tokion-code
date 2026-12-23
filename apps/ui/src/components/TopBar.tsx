import { useMemo } from "react";
import {
  Download,
  FileCode2,
  GitBranch,
  GitCompare,
  Menu,
  MessageSquare,
  PanelRight,
  RefreshCw,
  TerminalSquare,
  Wallet,
  X,
} from "lucide-react";
import { t } from "../lib/i18n";
import type { AccountBalanceInfo, AgentMode, CenterView, ModelInfo, UiLanguage } from "../types";
import { Dropdown, type DropdownOption } from "./ui/Dropdown";

interface TopBarProps {
  lang: UiLanguage;
  mode: AgentMode;
  model: string;
  models: ModelInfo[];
  view: CenterView;
  openFileName: string | null;
  gitBranch: string | null;
  changedCount: number;
  agentsBadgeCount?: number;
  inputTokens: number;
  outputTokens: number;
  inspectorOpen: boolean;
  updateVersion: string | null;
  balance?: AccountBalanceInfo | null;
  onRefreshBalance?: () => void;
  onOpenTopUp?: (url: string) => void;
  onToggleSidebar: () => void;
  onToggleInspector: () => void;
  onChangeMode: (m: AgentMode) => void;
  onChangeModel: (m: string) => void;
  onChangeView: (v: CenterView) => void;
  onCloseFile: () => void;
  onOpenUpdates: () => void;
}

function fmtTok(n: number): string {
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

export function TopBar({
  lang,
  mode,
  model,
  models,
  view,
  openFileName,
  gitBranch,
  changedCount,
  agentsBadgeCount = 0,
  inputTokens,
  outputTokens,
  inspectorOpen,
  updateVersion,
  balance,
  onRefreshBalance,
  onOpenTopUp,
  onToggleSidebar,
  onToggleInspector,
  onChangeMode,
  onChangeModel,
  onChangeView,
  onCloseFile,
  onOpenUpdates,
}: TopBarProps) {
  const modelOptions: DropdownOption[] = useMemo(() => {
    const map = new Map<string, DropdownOption>();
    for (const m of models) {
      map.set(m.id, {
        value: m.id,
        label: m.id,
        badge: m.supports_thinking ? "think" : m.provider,
        description: m.context_window ? `${Math.round(m.context_window / 1000)}k ctx` : undefined,
      });
    }
    if (model && !map.has(model)) {
      map.set(model, { value: model, label: model, badge: "current" });
    }
    return Array.from(map.values());
  }, [models, model]);

  return (
    <header className="topbar">
      <div className="topbar-left">
        <button
          type="button"
          className="icon-btn sidebar-toggle"
          onClick={onToggleSidebar}
          aria-label="Toggle sidebar"
        >
          <Menu size={16} />
        </button>

        <div className="mode-group">
          {(["build", "plan", "review"] as AgentMode[]).map((m) => (
            <button
              key={m}
              type="button"
              className={`mode-btn ${m} ${mode === m ? "active" : ""}`}
              onClick={() => onChangeMode(m)}
            >
              {t(lang, m)}
            </button>
          ))}
        </div>

        <div className="topbar-model-wrap">
          <Dropdown
            value={model}
            options={modelOptions}
            onChange={onChangeModel}
            searchable
            allowCustom
            compact
            searchPlaceholder={t(lang, "search_models")}
            customLabel={t(lang, "custom_model")}
            ariaLabel={t(lang, "select_model")}
          />
        </div>

        {gitBranch && (
          <span className="pill pill-branch" title={gitBranch}>
            <GitBranch size={11} />
            {gitBranch}
          </span>
        )}
      </div>

      <div className="topbar-right">
        <div className="view-tabs">
          <button
            type="button"
            className={`view-tab ${view === "chat" ? "active" : ""}`}
            onClick={() => onChangeView("chat")}
          >
            <MessageSquare size={13} />
            <span>{t(lang, "chat")}</span>
          </button>

          {openFileName && (
            <div className={`view-tab file-tab ${view === "file" ? "active" : ""}`}>
              <button
                type="button"
                className="file-tab-main"
                onClick={() => onChangeView("file")}
                title={openFileName}
              >
                <FileCode2 size={13} />
                <span>{openFileName.split("/").pop()}</span>
              </button>
              <button
                type="button"
                className="file-tab-close"
                aria-label={t(lang, "close")}
                onClick={onCloseFile}
              >
                <X size={11} />
              </button>
            </div>
          )}

          <button
            type="button"
            className={`view-tab ${view === "diff" ? "active" : ""}`}
            onClick={() => onChangeView("diff")}
          >
            <GitCompare size={13} />
            <span>{t(lang, "diff")}</span>
            {changedCount > 0 && <span className="count-badge">{changedCount}</span>}
          </button>

          <button
            type="button"
            className={`view-tab ${view === "terminal" ? "active" : ""}`}
            onClick={() => onChangeView("terminal")}
          >
            <TerminalSquare size={13} />
            <span>{t(lang, "terminal")}</span>
          </button>

          <button
            type="button"
            className={`view-tab ${view === "agents" ? "active" : ""}`}
            onClick={() => onChangeView("agents")}
          >
            <GitBranch size={13} />
            <span>{t(lang, "agents")}</span>
            {agentsBadgeCount > 0 && <span className="count-badge">{agentsBadgeCount}</span>}
          </button>
        </div>

        {updateVersion && (
          <button
            type="button"
            className="pill pill-update"
            onClick={onOpenUpdates}
            title={`${t(lang, "update_available")}: v${updateVersion}`}
          >
            <Download size={11} />
            v{updateVersion}
          </button>
        )}

        {balance && (
          <div className="pill pill-balance" title={t(lang, "refresh_balance")}>
            <Wallet size={11} />
            <span>
              {balance.provider === "apirf" && balance.balance_rub !== null
                ? `${balance.balance_rub.toFixed(2)} ₽`
                : balance.balance_usd !== null
                ? `$${balance.balance_usd.toFixed(2)}`
                : "—"}
            </span>
            {onRefreshBalance && (
              <button
                type="button"
                className="balance-mini-btn"
                aria-label={t(lang, "refresh_balance")}
                onClick={onRefreshBalance}
              >
                <RefreshCw size={10} />
              </button>
            )}
            {onOpenTopUp && (
              <button
                type="button"
                className="balance-topup-btn"
                onClick={() => onOpenTopUp(balance.topup_url)}
              >
                {t(lang, "top_up")}
              </button>
            )}
          </div>
        )}

        <span className="pill pill-tok">
          {fmtTok(inputTokens)} / {fmtTok(outputTokens)}
        </span>

        <button
          type="button"
          className={`icon-btn ${inspectorOpen ? "active" : ""}`}
          title={`${t(lang, "inspector")} (Ctrl/Cmd+I)`}
          onClick={onToggleInspector}
        >
          <PanelRight size={16} />
        </button>
      </div>
    </header>
  );
}
