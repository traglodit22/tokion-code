import { ShieldAlert } from "lucide-react";
import type { ApprovalRequest } from "../types";

interface ApprovalModalProps {
  request: ApprovalRequest;
  onDecide: (approved: boolean, remember: boolean) => void;
}

export function ApprovalModal({ request, onDecide }: ApprovalModalProps) {
  const isHigh = request.risk === "high";
  const badgeColor = isHigh ? "#ef4444" : request.risk === "medium" ? "#eab308" : "#22c55e";

  return (
    <div className="modal-backdrop">
      <div className="modal-card" style={{ borderColor: badgeColor }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <ShieldAlert size={18} color={badgeColor} />
          <h2 style={{ margin: 0 }}>Approval Required</h2>
          <span
            className="pill"
            style={{ color: badgeColor, borderColor: badgeColor, marginLeft: "auto" }}
          >
            {request.risk.toUpperCase()} RISK
          </span>
        </div>

        <div style={{ fontSize: 12, color: "#8b95ab" }}>
          Tool: <strong style={{ color: "#eef1f7" }}>{request.tool_name}</strong> · Session{" "}
          <code>{request.session_id.slice(0, 8)}</code>
        </div>
        <div style={{ fontSize: 13 }}>{request.summary}</div>

        <pre className="tool-out" style={{ color: "#d9a05f", maxHeight: 220 }}>
          {request.command_preview}
        </pre>

        <div className="modal-actions">
          <button type="button" className="btn-ghost" onClick={() => onDecide(false, false)}>
            Deny
          </button>
          {!isHigh && (
            <button type="button" className="btn-ghost" onClick={() => onDecide(true, true)}>
              Allow tool for session
            </button>
          )}
          <button type="button" className="btn" onClick={() => onDecide(true, false)}>
            Allow once
          </button>
        </div>
      </div>
    </div>
  );
}
