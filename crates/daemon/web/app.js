(function () {
  "use strict";

  const TOKEN_KEY = "tokion_code_token";
  let token = localStorage.getItem(TOKEN_KEY) || "";
  let ws = null;
  let activeSessionId = null;
  let activeAgent = null;
  const sessions = new Map();
  const approvals = new Map();
  const logs = new Map();

  const $ = (id) => document.getElementById(id);

  function askToken() {
    const val = window.prompt("Enter local_auth_token from config.toml:", token);
    if (val !== null) {
      token = val.trim();
      localStorage.setItem(TOKEN_KEY, token);
      connect();
    }
  }

  async function api(path, opts) {
    const headers = Object.assign({ "Content-Type": "application/json" }, (opts && opts.headers) || {});
    if (token) headers["Authorization"] = "Bearer " + token;
    const resp = await fetch(path, Object.assign({}, opts, { headers }));
    if (resp.status === 401) {
      askToken();
      throw new Error("unauthorized");
    }
    if (!resp.ok) {
      const txt = await resp.text();
      throw new Error(txt || ("HTTP " + resp.status));
    }
    return resp.json();
  }

  function appendLog(sid, text) {
    const cur = logs.get(sid) || "";
    const next = cur + text;
    logs.set(sid, next.length > 200000 ? next.slice(-200000) : next);
    if (sid === activeSessionId) {
      const el = $("stream-output");
      el.textContent = logs.get(sid);
      el.scrollTop = el.scrollHeight;
    }
  }

  function renderSessions() {
    const box = $("sessions-list");
    box.replaceChildren();
    const list = Array.from(sessions.values()).sort((a, b) => (b.updated_at || "").localeCompare(a.updated_at || ""));
    if (!list.length) {
      const empty = document.createElement("div");
      empty.className = "muted small";
      empty.textContent = "No sessions yet.";
      box.appendChild(empty);
      return;
    }
    for (const s of list) {
      const row = document.createElement("div");
      row.className = "item" + (s.id === activeSessionId ? " active" : "");
      const top = document.createElement("div");
      top.className = "item-row";
      const title = document.createElement("strong");
      title.textContent = s.title;
      const st = document.createElement("span");
      st.className = "muted small";
      st.textContent = s.status;
      top.append(title, st);
      const meta = document.createElement("div");
      meta.className = "muted small";
      meta.textContent = s.agent + (s.estimated_cost_usd ? " · $" + s.estimated_cost_usd.toFixed(4) : "");
      row.append(top, meta);
      row.addEventListener("click", () => selectSession(s.id));
      box.appendChild(row);
    }
  }

  function renderApprovals() {
    const box = $("approvals-list");
    box.replaceChildren();
    const list = Array.from(approvals.values());
    if (!list.length) {
      const empty = document.createElement("div");
      empty.className = "muted small";
      empty.textContent = "None pending.";
      box.appendChild(empty);
      return;
    }
    for (const a of list) {
      const card = document.createElement("div");
      card.className = "item";
      const head = document.createElement("div");
      head.className = "item-row";
      const t = document.createElement("strong");
      t.textContent = a.tool_name + " (" + a.risk + ")";
      head.appendChild(t);
      const cmd = document.createElement("div");
      cmd.className = "muted small";
      cmd.textContent = a.command_preview;
      const acts = document.createElement("div");
      acts.className = "approval-actions";
      const ok = document.createElement("button");
      ok.className = "btn";
      ok.textContent = "Allow";
      ok.addEventListener("click", () => decideApproval(a.id, true));
      const no = document.createElement("button");
      no.className = "btn-danger";
      no.textContent = "Deny";
      no.addEventListener("click", () => decideApproval(a.id, false));
      acts.append(ok, no);
      card.append(head, cmd, acts);
      box.appendChild(card);
    }
  }

  async function decideApproval(id, approved) {
    await api("/api/approvals/" + encodeURIComponent(id), {
      method: "POST",
      body: JSON.stringify({ approved }),
    });
    approvals.delete(id);
    renderApprovals();
  }

  function handleEvent(ev) {
    if (!ev || !ev.type) return;
    if (ev.type === "session_created") {
      sessions.set(ev.session.id, ev.session);
      renderSessions();
      if (!activeSessionId) selectSession(ev.session.id);
    } else if (ev.type === "session_status_changed") {
      const s = sessions.get(ev.session_id);
      if (s) {
        s.status = ev.status;
        renderSessions();
      }
      if (ev.reason) appendLog(ev.session_id, "\n[status: " + ev.status + " — " + ev.reason + "]\n");
    } else if (ev.type === "text_delta") {
      appendLog(ev.session_id, ev.text);
    } else if (ev.type === "thinking_delta") {
      appendLog(ev.session_id, "[thinking] " + ev.text + "\n");
    } else if (ev.type === "tool_call") {
      appendLog(ev.session_id, "\n[tool " + ev.name + "] " + ev.input_preview + "\n");
    } else if (ev.type === "tool_result") {
      appendLog(ev.session_id, "[result" + (ev.is_error ? " ERR" : "") + "] " + ev.output_preview + "\n");
    } else if (ev.type === "pty_output") {
      appendLog(ev.session_id, ev.data);
    } else if (ev.type === "usage_updated") {
      const s = sessions.get(ev.session_id);
      if (s) {
        s.estimated_cost_usd = ev.cost_usd;
        renderSessions();
      }
    } else if (ev.type === "approval_requested") {
      approvals.set(ev.request.id, ev.request);
      renderApprovals();
    } else if (ev.type === "approval_resolved") {
      approvals.delete(ev.decision.request_id);
      renderApprovals();
    } else if (ev.type === "error") {
      if (ev.session_id) appendLog(ev.session_id, "\n[error] " + ev.message + "\n");
    }
  }

  async function selectSession(sid) {
    activeSessionId = sid;
    const s = sessions.get(sid);
    activeAgent = s ? s.agent : null;
    $("btn-cancel").disabled = false;
    renderSessions();
    if (!logs.has(sid)) {
      logs.set(sid, "");
      try {
        const res = await api("/api/sessions/" + encodeURIComponent(sid) + "/events");
        for (const ev of res.events || []) handleEvent(ev);
      } catch (_) {}
    }
    $("stream-output").textContent = logs.get(sid) || "";
  }

  async function refreshStatus() {
    let provider = "apirf";
    try {
      const st = await api("/api/status");
      provider = st.provider || "apirf";
      $("daemon-label").textContent = st.daemon_name || "";
      if (st.allowed_roots && st.allowed_roots.length && !$("workspace-input").value) {
        $("workspace-input").value = st.allowed_roots[0];
      }
    } catch (_) {}
    if (provider !== "custom") {
      try {
        const u = await api("/api/usage");
        if (u && typeof u.spent_usd === "number") {
          $("usage-pill").textContent = "$" + u.spent_usd.toFixed(3);
        }
      } catch (_) {}
    } else {
      $("usage-pill").textContent = "BYOK";
    }
    try {
      const c = await api("/api/cron");
      const box = $("cron-list");
      box.replaceChildren();
      for (const j of c.jobs || []) {
        const d = document.createElement("div");
        d.className = "item";
        d.textContent = j.schedule + " — " + j.name + " (" + j.agent + ")";
        box.appendChild(d);
      }
    } catch (_) {}
  }

  function connect() {
    if (!token) {
      askToken();
      return;
    }
    if (ws) ws.close();
    const proto = location.protocol === "https:" ? "wss://" : "ws://";
    ws = new WebSocket(proto + location.host + "/ws?token=" + encodeURIComponent(token));
    ws.onopen = () => {
      $("conn-dot").classList.add("ok");
      refreshStatus();
    };
    ws.onclose = () => {
      $("conn-dot").classList.remove("ok");
    };
    ws.onmessage = (msg) => {
      try {
        const frame = JSON.parse(msg.data);
        if (frame.kind === "sessions_snapshot") {
          sessions.clear();
          for (const s of frame.sessions || []) sessions.set(s.id, s);
          approvals.clear();
          for (const a of frame.pending_approvals || []) approvals.set(a.id, a);
          renderSessions();
          renderApprovals();
        } else if (frame.kind === "event") {
          handleEvent(frame.event);
        }
      } catch (_) {}
    };
  }

  $("btn-auth").addEventListener("click", askToken);
  $("new-session-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const body = {
      agent: $("agent-select").value,
      workspace: $("workspace-input").value.trim(),
      worktree_slug: $("worktree-input").value.trim() || null,
      model: $("model-input").value.trim() || null,
      initial_prompt: $("prompt-input").value.trim() || null,
    };
    const res = await api("/api/sessions", { method: "POST", body: JSON.stringify(body) });
    $("prompt-input").value = "";
    if (res.session) {
      sessions.set(res.session.id, res.session);
      selectSession(res.session.id);
    }
  });

  $("chat-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    if (!activeSessionId) return;
    const text = $("chat-input").value;
    if (!text) return;
    $("chat-input").value = "";
    if (activeAgent === "pty" && ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "send_pty_input", session_id: activeSessionId, data: text + "\n" }));
    } else {
      appendLog(activeSessionId, "\n> " + text + "\n");
      await api("/api/sessions/" + encodeURIComponent(activeSessionId) + "/prompt", {
        method: "POST",
        body: JSON.stringify({ text }),
      });
    }
  });

  $("btn-cancel").addEventListener("click", async () => {
    if (!activeSessionId) return;
    await api("/api/sessions/" + encodeURIComponent(activeSessionId) + "/cancel", { method: "POST" });
  });

  $("btn-refresh-diff").addEventListener("click", async () => {
    if (!activeSessionId) return;
    const res = await api("/api/sessions/" + encodeURIComponent(activeSessionId) + "/diff");
    $("diff-status").textContent = res.status || "(clean)";
    $("diff-output").textContent = res.diff || "(no diff)";
  });

  $("btn-pair").addEventListener("click", async () => {
    const res = await api("/api/pair", { method: "POST" });
    $("pair-uri").textContent = res.uri || "";
    const qrBox = $("pair-qr");
    qrBox.replaceChildren();
    if (res.qr_svg) {
      const parser = new DOMParser();
      const doc = parser.parseFromString(res.qr_svg, "image/svg+xml");
      if (doc.documentElement && doc.documentElement.tagName.toLowerCase() === "svg") {
        qrBox.appendChild(document.importNode(doc.documentElement, true));
      }
    }
    $("pair-dialog").showModal();
  });
  $("pair-close").addEventListener("click", () => $("pair-dialog").close());

  document.querySelectorAll(".tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll(".tab").forEach((x) => x.classList.remove("active"));
      document.querySelectorAll(".pane").forEach((x) => x.classList.remove("active"));
      btn.classList.add("active");
      $("pane-" + btn.getAttribute("data-tab")).classList.add("active");
    });
  });

  if (token) connect();
})();
