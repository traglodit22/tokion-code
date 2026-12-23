import { ShieldAlert } from "lucide-react";
import { t } from "../lib/i18n";
import type { ApprovalRequest, UiLanguage } from "../types";

interface ApprovalModalProps {
  lang: UiLanguage;
  request: ApprovalRequest;
  sessionLabel?: string;
  onDecide: (approved: boolean, remember: boolean) => void;
}

export function ApprovalModal({ lang, request, sessionLabel, onDecide }: ApprovalModalProps) {
  const riskCls =
    request.risk === "high" ? "risk-high" : request.risk === "medium" ? "risk-med" : "risk-low";

  return (
    <div className="modal-backdrop">
      <div className="modal-card" role="dialog" aria-modal="true" aria-label={t(lang, "approval_required")}>
        <div className="approval-head">
          <ShieldAlert size={18} className={riskCls} />
          <h2>{t(lang, "approval_required")}</h2>
          <span className={`dd-badge ${riskCls}`}>{request.risk}</span>
        </div>

        {sessionLabel && (
          <div className="approval-session-ctx mono">{sessionLabel}</div>
        )}

        <div className="approval-meta">
          <span className="tool-name">{request.tool_name}</span>
          <span className="txt-muted">{request.summary}</span>
        </div>

        <pre className="tool-out">{request.command_preview}</pre>

        <div className="modal-actions">
          <button type="button" className="btn btn-danger" onClick={() => onDecide(false, false)}>
            {t(lang, "deny")}
          </button>
          <button type="button" className="btn-ghost" onClick={() => onDecide(true, false)}>
            {t(lang, "allow_once")}
          </button>
          <button type="button" className="btn" onClick={() => onDecide(true, true)}>
            {t(lang, "allow_session")}
          </button>
        </div>
      </div>
    </div>
  );
}
