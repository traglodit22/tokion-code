import { useState } from "react";
import type {
  AppConfigPublic,
  ApprovalPolicy,
  ProviderPreset,
  SaveConfigInput,
} from "../types";

interface SettingsModalProps {
  config: AppConfigPublic;
  onSave: (input: SaveConfigInput) => Promise<void>;
  onClose: () => void;
}

export function SettingsModal({ config, onSave, onClose }: SettingsModalProps) {
  const [provider, setProvider] = useState<ProviderPreset>(config.provider);
  const [apiKey, setApiKey] = useState("");
  const [openaiUrl, setOpenaiUrl] = useState(config.custom_openai_base_url);
  const [anthropicUrl, setAnthropicUrl] = useState(config.custom_anthropic_base_url);
  const [model, setModel] = useState(config.default_model);
  const [policy, setPolicy] = useState<ApprovalPolicy>(config.approval_policy);
  const [lspEnabled, setLspEnabled] = useState(config.lsp_enabled);
  const [saving, setSaving] = useState(false);
  const [err, setErr] = useState("");

  const handleSave = async () => {
    setSaving(true);
    setErr("");
    try {
      await onSave({
        provider,
        api_key: apiKey.trim() || undefined,
        custom_openai_base_url: openaiUrl.trim(),
        custom_anthropic_base_url: anthropicUrl.trim(),
        default_model: model.trim(),
        approval_policy: policy,
        lsp_enabled: lspEnabled,
      });
      onClose();
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="modal-backdrop">
      <div className="modal-card">
        <h2>Provider &amp; Settings</h2>
        {err && <div className="banner-err">{err}</div>}

        <div className="field">
          <label>Provider</label>
          <select
            value={provider}
            onChange={(e) => setProvider(e.target.value as ProviderPreset)}
          >
            <option value="apirf">APIrf (apirf.ru — RUB, no VPN)</option>
            <option value="tokion">Tokion (tokion.io — USD)</option>
            <option value="custom">Custom BYOK</option>
          </select>
        </div>

        <div className="field">
          <label>
            API Key{" "}
            <span style={{ color: config.has_api_key ? "#22c55e" : "#eab308" }}>
              ({config.has_api_key ? "configured — leave empty to keep" : "not set"})
            </span>
          </label>
          <input
            type="password"
            placeholder={config.has_api_key ? "••••••••••••••••" : "Enter API key"}
            value={apiKey}
            onChange={(e) => setApiKey(e.target.value)}
            autoComplete="off"
          />
        </div>

        {provider === "custom" && (
          <>
            <div className="field">
              <label>OpenAI-compatible Base URL</label>
              <input
                value={openaiUrl}
                onChange={(e) => setOpenaiUrl(e.target.value)}
                placeholder="https://api.example.com/v1"
              />
            </div>
            <div className="field">
              <label>Anthropic-compatible Base URL (optional)</label>
              <input
                value={anthropicUrl}
                onChange={(e) => setAnthropicUrl(e.target.value)}
                placeholder="https://api.example.com/api"
              />
            </div>
          </>
        )}

        <div className="field">
          <label>Default Model</label>
          <input value={model} onChange={(e) => setModel(e.target.value)} />
        </div>

        <div className="field">
          <label>Approval Policy</label>
          <select
            value={policy}
            onChange={(e) => setPolicy(e.target.value as ApprovalPolicy)}
          >
            <option value="safe">Safe (auto-allow read/edits, ask for bash/high risk)</option>
            <option value="always_ask">Always Ask (confirm every read/write/edit/bash)</option>
            <option value="auto_approve">Auto Approve (use only in trusted sandbox)</option>
          </select>
        </div>

        <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 13 }}>
          <input
            type="checkbox"
            checked={lspEnabled}
            onChange={(e) => setLspEnabled(e.target.checked)}
          />
          Enable optional LSP diagnostics after edits
        </label>

        {config.mcp_servers.length > 0 && (
          <div className="field">
            <label>Configured MCP Servers ({config.mcp_servers.length})</label>
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              {config.mcp_servers.map((s) => (
                <div key={s.name} className="cp-item">
                  <span>
                    {s.name} ({s.transport})
                  </span>
                  <span style={{ color: s.enabled ? "#22c55e" : "#8b95ab" }}>
                    {s.enabled ? "enabled" : "disabled"}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}

        <div className="modal-actions">
          <button type="button" className="btn-ghost" onClick={onClose}>
            Cancel
          </button>
          <button type="button" className="btn" onClick={handleSave} disabled={saving}>
            {saving ? "Saving…" : "Save"}
          </button>
        </div>
      </div>
    </div>
  );
}
