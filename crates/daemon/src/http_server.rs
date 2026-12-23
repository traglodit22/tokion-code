//! Local Axum HTTP + WebSocket server serving the embedded Web/PWA UI.
//!
//! Security:
//! - Constant-time Bearer token check on all `/api/*` and `/ws` routes (except `/api/health`).
//! - Strict `Origin` validation on WebSocket upgrades to block Cross-Site WebSocket Hijacking (CSWSH).

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::Deserialize;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use tokion_code_protocol::{AgentKind, AgentMode, ApprovalDecision, ClientCommand, CronJobSummary};

use crate::session::AppContext;

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_CSS: &str = include_str!("../web/app.css");
const APP_JS: &str = include_str!("../web/app.js");
const MANIFEST_JSON: &str = include_str!("../web/manifest.json");

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.as_bytes().ct_eq(b.as_bytes()).unwrap_u8() == 1
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
}

fn is_allowed_ws_origin(origin: &str) -> bool {
    if origin.is_empty() {
        return true; // Non-browser native clients.
    }
    let Ok(uri) = origin.parse::<axum::http::Uri>() else {
        return false;
    };
    let Some(scheme) = uri.scheme_str() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    let host_lc = host.to_ascii_lowercase();
    match (scheme.to_ascii_lowercase().as_str(), host_lc.as_str()) {
        ("http" | "https", "127.0.0.1" | "localhost" | "[::1]") => true,
        ("https", "apirf.ru" | "tokion.io") => {
            uri.port_u16().is_none() || uri.port_u16() == Some(443)
        }
        _ => false,
    }
}

async fn require_auth(ctx: &AppContext, headers: &HeaderMap) -> Result<(), Response> {
    let expected = ctx.config.read().await.local_auth_token.clone();
    let got = extract_bearer(headers).unwrap_or("");
    if !expected.is_empty() && ct_eq(got, &expected) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response())
    }
}

pub fn build_router(ctx: AppContext) -> Router {
    Router::new()
        .route("/", get(index_html))
        .route("/app.css", get(app_css))
        .route("/app.js", get(app_js))
        .route("/manifest.json", get(manifest_json))
        .route("/api/health", get(health))
        .route("/api/status", get(status))
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route("/api/sessions/{id}/events", get(session_events))
        .route("/api/sessions/{id}/messages", get(session_messages))
        .route("/api/sessions/{id}/checkpoints", get(session_checkpoints))
        .route("/api/sessions/{id}/undo", post(session_undo))
        .route("/api/sessions/{id}/mode", post(session_mode))
        .route("/api/sessions/{id}/compact", post(session_compact))
        .route("/api/sessions/{id}/prompt", post(send_prompt))
        .route("/api/sessions/{id}/cancel", post(cancel_session))
        .route("/api/sessions/{id}/diff", get(session_diff))
        .route("/api/models", get(list_models))
        .route("/api/mcp/servers", get(list_mcp_servers))
        .route("/api/approvals", get(list_approvals))
        .route("/api/approvals/{id}", post(resolve_approval))
        .route("/api/worktrees", get(list_worktrees).post(create_worktree))
        .route("/api/worktrees/{slug}", delete(remove_worktree))
        .route("/api/cron", get(list_cron).post(upsert_cron))
        .route("/api/cron/{id}", delete(delete_cron))
        .route("/api/devices", get(list_devices))
        .route("/api/devices/{id}", delete(revoke_device))
        .route("/api/pair", post(create_pairing))
        .route("/api/usage", get(usage))
        .route("/ws", get(ws_upgrade))
        .with_state(ctx)
}

async fn index_html() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        INDEX_HTML,
    )
        .into_response()
}

async fn app_css() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        APP_CSS,
    )
        .into_response()
}

async fn app_js() -> Response {
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        APP_JS,
    )
        .into_response()
}

async fn manifest_json() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/manifest+json")],
        MANIFEST_JSON,
    )
        .into_response()
}

async fn health() -> impl IntoResponse {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

async fn status(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    let cfg = ctx.config.read().await;
    Json(json!({
        "daemon_id": cfg.daemon_id,
        "daemon_name": cfg.daemon_name,
        "provider": cfg.provider,
        "default_model": cfg.default_model,
        "approval_policy": cfg.approval_policy,
        "allowed_roots": cfg.allowed_roots,
        "paired_devices": cfg.paired_devices.len(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

async fn list_sessions(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    Json(json!({ "sessions": ctx.list_sessions().await })).into_response()
}

#[derive(Deserialize)]
struct CreateSessionBody {
    title: Option<String>,
    #[serde(default)]
    agent: AgentKind,
    #[serde(default)]
    mode: AgentMode,
    model: Option<String>,
    workspace: String,
    worktree_slug: Option<String>,
    initial_prompt: Option<String>,
    command: Option<Vec<String>>,
}

async fn create_session(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Json(body): Json<CreateSessionBody>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx
        .create_session_with_mode(
            body.title,
            body.agent,
            body.mode,
            body.model,
            body.workspace,
            body.worktree_slug,
            body.initial_prompt,
            body.command,
        )
        .await
    {
        Ok(s) => (StatusCode::CREATED, Json(json!({ "session": s }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

async fn session_messages(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.session_messages(&id).await {
        Ok(messages) => Json(json!({ "messages": messages })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn session_checkpoints(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.list_checkpoints(&id).await {
        Ok(checkpoints) => Json(json!({ "checkpoints": checkpoints })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct UndoBody {
    checkpoint_id: String,
}

async fn session_undo(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UndoBody>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.undo_checkpoint(&id, body.checkpoint_id).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ModeBody {
    mode: AgentMode,
}

async fn session_mode(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ModeBody>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.set_mode(&id, body.mode).await {
        Ok(()) => Json(json!({ "ok": true, "mode": body.mode })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

async fn session_compact(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.compact_session(&id).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

async fn list_models(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    Json(json!({ "models": ctx.list_models().await })).into_response()
}

async fn list_mcp_servers(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    let servers: Vec<Value> = ctx
        .config
        .read()
        .await
        .mcp_servers
        .iter()
        .map(|s| {
            let url_host = s
                .url
                .as_deref()
                .and_then(|u| reqwest::Url::parse(u).ok())
                .and_then(|p| p.host_str().map(String::from));
            json!({
                "name": s.name,
                "transport": s.transport,
                "enabled": s.enabled,
                "url_host": url_host,
                "has_env": !s.env.is_empty(),
                "has_headers": !s.headers.is_empty(),
                "args_count": s.args.len(),
            })
        })
        .collect();
    Json(json!({ "servers": servers })).into_response()
}

async fn session_events(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    Json(json!({ "events": ctx.session_events(&id).await })).into_response()
}

#[derive(Deserialize)]
struct PromptBody {
    text: String,
}

async fn send_prompt(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PromptBody>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.send_prompt(&id, body.text).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))).into_response(),
    }
}

async fn cancel_session(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.cancel_session(&id).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))).into_response(),
    }
}

async fn session_diff(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.session_diff(&id).await {
        Ok((status, diff)) => Json(json!({ "status": status, "diff": diff })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

async fn list_approvals(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    Json(json!({ "approvals": ctx.approvals.list_pending().await })).into_response()
}

#[derive(Deserialize)]
struct ApprovalBody {
    approved: bool,
    #[serde(default)]
    remember_for_session: bool,
}

async fn resolve_approval(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ApprovalBody>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    let ok = ctx
        .resolve_approval(ApprovalDecision {
            request_id: id,
            approved: body.approved,
            remember_for_session: body.remember_for_session,
            decided_by: "local-web".into(),
        })
        .await;
    if ok {
        Json(json!({ "ok": true })).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "approval not found" })),
        )
            .into_response()
    }
}

#[derive(Deserialize)]
struct RepoQuery {
    repo_root: String,
}

async fn list_worktrees(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Query(q): Query<RepoQuery>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.list_worktrees(&q.repo_root).await {
        Ok(list) => Json(json!({ "worktrees": list })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
struct CreateWorktreeBody {
    repo_root: String,
    slug: String,
    base_ref: Option<String>,
}

async fn create_worktree(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Json(body): Json<CreateWorktreeBody>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx
        .create_worktree(&body.repo_root, &body.slug, body.base_ref.as_deref())
        .await
    {
        Ok(wt) => (StatusCode::CREATED, Json(json!({ "worktree": wt }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
struct RemoveWorktreeQuery {
    repo_root: String,
    #[serde(default)]
    force: bool,
}

async fn remove_worktree(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<RemoveWorktreeQuery>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.remove_worktree(&q.repo_root, &slug, q.force).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

async fn list_cron(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    Json(json!({ "jobs": ctx.list_cron_jobs().await })).into_response()
}

async fn upsert_cron(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Json(job): Json<CronJobSummary>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.upsert_cron_job(job).await {
        Ok(j) => Json(json!({ "job": j })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}

async fn delete_cron(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.delete_cron_job(&id).await {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn list_devices(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    Json(json!({ "devices": ctx.list_devices().await })).into_response()
}

async fn revoke_device(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.revoke_device(&id).await {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn create_pairing(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.create_pairing_code(300).await {
        Ok((uri, uri_str)) => {
            let qr_svg = QrCode::new(uri_str.as_bytes()).ok().map(|code| {
                code.render::<svg::Color<'_>>()
                    .min_dimensions(200, 200)
                    .build()
            });
            Json(json!({
                "uri": uri_str,
                "relay": uri.relay,
                "daemon_id": uri.daemon_id,
                "expires_in_sec": 300,
                "qr_svg": qr_svg,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn usage(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&ctx, &headers).await {
        return r;
    }
    match ctx.fetch_usage().await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
struct WsQuery {
    token: Option<String>,
}

async fn ws_upgrade(
    State(ctx): State<AppContext>,
    Query(q): Query<WsQuery>,
    req: axum::extract::Request,
) -> Response {
    use axum::extract::FromRequestParts;
    let (mut parts, _body) = req.into_parts();
    let origin = parts
        .headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_allowed_ws_origin(origin) {
        return (StatusCode::FORBIDDEN, "origin forbidden").into_response();
    }
    let expected = ctx.config.read().await.local_auth_token.clone();
    let got = extract_bearer(&parts.headers)
        .or(q.token.as_deref())
        .unwrap_or("");
    if expected.is_empty() || !ct_eq(got, &expected) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &ctx).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    ws.on_upgrade(move |socket| handle_ws(ctx, socket))
}

async fn handle_ws(ctx: AppContext, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let mut rx = ctx.events_tx.subscribe();
    let snapshot = json!({
        "kind": "sessions_snapshot",
        "sessions": ctx.list_sessions().await,
        "pending_approvals": ctx.approvals.list_pending().await,
    });
    let _ = sink.send(Message::Text(snapshot.to_string().into())).await;

    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::channel::<Value>(64);
    loop {
        tokio::select! {
            ev = rx.recv() => {
                if let Ok(event) = ev {
                    let payload = json!({ "kind": "event", "event": event });
                    if sink.send(Message::Text(payload.to_string().into())).await.is_err() {
                        break;
                    }
                }
            }
            Some(reply) = reply_rx.recv() => {
                if sink.send(Message::Text(reply.to_string().into())).await.is_err() {
                    break;
                }
            }
            msg = stream.next() => {
                match msg {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(cmd) = serde_json::from_str::<ClientCommand>(&txt) {
                            let ctx_c = ctx.clone();
                            let rtx = reply_tx.clone();
                            tokio::spawn(async move {
                                let reply: Value = match ctx_c.execute_command(cmd).await {
                                    Ok(Some(frame)) => serde_json::to_value(frame).unwrap_or(json!({})),
                                    Ok(None) => json!({ "kind": "ok" }),
                                    Err(e) => json!({ "kind": "error", "message": e }),
                                };
                                let _ = rtx.send(reply).await;
                            });
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn enforces_bearer_auth_cswsh_origin_and_serves_pwa() {
        let tmp = std::env::temp_dir().join(format!(
            "tokion_http_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg_path = tmp.join("config.toml");
        let cfg = DaemonConfig::generate_default();
        let token = cfg.local_auth_token.clone();
        cfg.save(&cfg_path).unwrap();
        let ctx = AppContext::new(cfg, cfg_path);
        let app = build_router(ctx);

        // /api/health is public.
        let r = app
            .clone()
            .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);

        // /api/sessions requires bearer token.
        let unauth = app
            .clone()
            .oneshot(Request::get("/api/sessions").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let auth = app
            .clone()
            .oneshot(
                Request::get("/api/sessions")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(auth.status(), StatusCode::OK);

        // Evil Origin and prefix-spoofed Origin on /ws are rejected (CSWSH guard).
        for evil in ["https://evil.example", "http://localhost.evil.example"] {
            let cswsh = app
                .clone()
                .oneshot(
                    Request::get(format!("/ws?token={token}"))
                        .header(header::ORIGIN, evil)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(cswsh.status(), StatusCode::FORBIDDEN, "must reject {evil}");
        }

        // Custom BYOK provider must never send API key to tokion.io /api/usage.
        {
            let custom_tmp = std::env::temp_dir().join(format!(
                "tokion_byok_test_{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&custom_tmp).unwrap();
            let cpath = custom_tmp.join("config.toml");
            let mut ccfg = DaemonConfig::generate_default();
            ccfg.provider = crate::config::ProviderPreset::Custom;
            ccfg.api_key = "sk-byok-secret".into();
            let ctok = ccfg.local_auth_token.clone();
            ccfg.save(&cpath).unwrap();
            let cctx = AppContext::new(ccfg, cpath);
            let capp = build_router(cctx);
            let ur = capp
                .oneshot(
                    Request::get("/api/usage")
                        .header(header::AUTHORIZATION, format!("Bearer {ctok}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ur.status(), StatusCode::BAD_GATEWAY);
            let _ = std::fs::remove_dir_all(&custom_tmp);
        }

        // Embedded PWA serves HTML.
        let pwa = app
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(pwa.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
