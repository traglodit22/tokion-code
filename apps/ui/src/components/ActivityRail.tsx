import { Command, FolderTree, GitCompare, MessageSquare, Settings, TerminalSquare } from "lucide-react";
import { t } from "../lib/i18n";
import type { CenterView, SidebarTab, UiLanguage } from "../types";

interface ActivityRailProps {
  lang: UiLanguage;
  sidebarOpen: boolean;
  sidebarTab: SidebarTab;
  view: CenterView;
  hasUpdate: boolean;
  onSelectSidebarTab: (tab: SidebarTab) => void;
  onOpenDiff: () => void;
  onOpenTerminal: () => void;
  onOpenPalette: () => void;
  onOpenSettings: () => void;
}

export function ActivityRail({
  lang,
  sidebarOpen,
  sidebarTab,
  view,
  hasUpdate,
  onSelectSidebarTab,
  onOpenDiff,
  onOpenTerminal,
  onOpenPalette,
  onOpenSettings,
}: ActivityRailProps) {
  return (
    <nav className="activity-rail" aria-label="Workspace navigation">
      <div className="rail-group">
        <div className="rail-logo" title={t(lang, "app_name")}>
          <span className="brand-dot" />
        </div>
        <button
          type="button"
          className={`rail-btn ${sidebarOpen && sidebarTab === "sessions" && view !== "diff" ? "active" : ""}`}
          title={t(lang, "conversations")}
          onClick={() => onSelectSidebarTab("sessions")}
        >
          <MessageSquare size={18} />
        </button>
        <button
          type="button"
          className={`rail-btn ${sidebarOpen && sidebarTab === "explorer" && view !== "diff" ? "active" : ""}`}
          title={t(lang, "explorer")}
          onClick={() => onSelectSidebarTab("explorer")}
        >
          <FolderTree size={18} />
        </button>
        <button
          type="button"
          className={`rail-btn ${view === "diff" ? "active" : ""}`}
          title={t(lang, "diff")}
          onClick={onOpenDiff}
        >
          <GitCompare size={18} />
        </button>
        <button
          type="button"
          className={`rail-btn ${view === "terminal" ? "active" : ""}`}
          title={t(lang, "terminal")}
          onClick={onOpenTerminal}
        >
          <TerminalSquare size={17} />
        </button>
      </div>

      <div className="rail-group">
        <button
          type="button"
          className="rail-btn"
          title={`${t(lang, "command_palette")} (Ctrl/Cmd+K)`}
          onClick={onOpenPalette}
        >
          <Command size={17} />
        </button>
        <button
          type="button"
          className="rail-btn"
          title={t(lang, "settings")}
          onClick={onOpenSettings}
        >
          <Settings size={18} />
          {hasUpdate && <span className="rail-badge-dot" aria-label={t(lang, "update_available")} />}
        </button>
      </div>
    </nav>
  );
}
