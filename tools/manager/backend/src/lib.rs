use anyhow::Result;
use axum::{
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{Connection, OptionalExtension};
use sentinel_offers::{
    application::{
        network,
        service::{blocking, Service},
    },
    infrastructure::http::normalize_proxy_url,
};
use sentinel_relogin::{
    accounts::Accounts,
    config::Config,
    login::{LiveRunner, Runner},
    tasks::Tasks,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct AppState {
    pub offers: Arc<Service>,
    pub accounts: Accounts,
    pub tasks: Tasks,
    pub login_config: Config,
    pub history_db: PathBuf,
    pub token: Arc<String>,
    /// Only integration tests supply a mock runner.
    pub runner: Option<Arc<dyn Runner>>,
}
pub fn router(state: AppState) -> Router {
    let offers = sentinel_offers::api::api_router(state.offers.clone(), state.token.to_string());
    Router::new()
        .route("/",get(|| async { Html(include_str!("../../frontend/index.html")) }))
        .route("/app.js",get(|| async { ([("content-type","text/javascript; charset=utf-8")],include_str!("../../frontend/app.js")) }))
        .route("/styles.css",get(|| async { ([("content-type","text/css; charset=utf-8")],include_str!("../../frontend/styles.css")) }))
        .route("/health",get(|| async { Json(json!({"status":"ok","service":"sentinel-manager","version":env!("CARGO_PKG_VERSION")})) }))
        .route("/api/accounts/{id}/credentials/reveal",post(reveal))
        .route("/api/relogin",post(relogin).get(history))
        .route("/api/relogin/{id}",get(task))
        .route("/api/settings/relogin-proxy",get(login_proxy).put(save_login_proxy))
        .with_state(state.clone()).merge(offers)
        .layer(DefaultBodyLimit::max(65536))
        .layer(middleware::from_fn_with_state(state,guard))
}
fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error":code}))).into_response()
}
async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let port = state.offers.config.listen.port();
    let host = req
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let valid_host =
        [format!("127.0.0.1:{port}"), format!("localhost:{port}")].contains(&host.to_owned());
    let valid_origin = !req
        .headers()
        .get("origin")
        .is_some_and(|v| v.to_str().ok() != Some(format!("http://{host}").as_str()))
        && !req
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|v| v == "cross-site");
    let got = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .as_bytes();
    let expected = state.token.as_bytes();
    let diff = expected
        .iter()
        .enumerate()
        .fold(expected.len() ^ got.len(), |a, (i, b)| {
            a | usize::from(*b ^ got.get(i).copied().unwrap_or(0))
        });
    let mut response = if !valid_host {
        error(StatusCode::FORBIDDEN, "invalid_host")
    } else if !valid_origin {
        error(StatusCode::FORBIDDEN, "cross_origin_denied")
    } else if req.uri().path().starts_with("/api/") && diff != 0 {
        error(StatusCode::UNAUTHORIZED, "authentication_required")
    } else {
        next.run(req).await
    };
    for (key,value) in [("cache-control","no-store"),("x-content-type-options","nosniff"),("referrer-policy","no-referrer"),("content-security-policy","default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'")] {
        response.headers_mut().insert(key,HeaderValue::from_static(value));
    }
    response
}
#[derive(Serialize)]
struct Revealed {
    id: i64,
    email: String,
    password: String,
    totp_secret: String,
}
async fn reveal(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    if id <= 0 {
        return error(StatusCode::BAD_REQUEST, "invalid_account_id");
    }
    let accounts = state.accounts;
    match blocking(move || accounts.get(id)).await {
        Ok(Some(a)) => {
            tracing::info!(account_id = id, "credentials_revealed");
            Json(Revealed {
                id: a.id,
                email: a.email,
                password: a.password,
                totp_secret: a.totp_secret,
            })
            .into_response()
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "account_not_found"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "storage_unavailable"),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    account_id: i64,
}
async fn relogin(State(state): State<AppState>, Json(body): Json<Start>) -> Response {
    if body.account_id <= 0 {
        return error(StatusCode::BAD_REQUEST, "invalid_account_id");
    }
    let accounts = state.accounts.clone();
    let account = match blocking(move || accounts.get(body.account_id)).await {
        Ok(Some(a)) => a,
        Ok(None) => return error(StatusCode::NOT_FOUND, "account_not_found"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "storage_unavailable"),
    };
    if account.password.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "password_missing");
    }
    let runner = if let Some(r) = state.runner.clone() {
        r
    } else {
        let snapshot = state.clone();
        match blocking(move || effective_login_config(&snapshot)).await {
            Ok(config) => Arc::new(LiveRunner::new(config)) as Arc<dyn Runner>,
            Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "storage_unavailable"),
        }
    };
    match state.tasks.start(account, state.accounts, runner) {
        Ok(id) => (StatusCode::ACCEPTED, Json(json!({"task_id":id}))).into_response(),
        Err(task) if task.status == "running" => error(StatusCode::CONFLICT, "relogin_busy"),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "storage_unavailable"),
    }
}
async fn history(State(state): State<AppState>) -> Response {
    Json(state.tasks.list()).into_response()
}
async fn task(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.tasks.get(&id) {
        Some(t) => Json(t).into_response(),
        None => error(StatusCode::NOT_FOUND, "task_not_found"),
    }
}
fn history_connection(state: &AppState) -> Result<Connection> {
    let c = Connection::open_with_flags(
        &state.history_db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    c.busy_timeout(std::time::Duration::from_secs(15))?;
    Ok(c)
}
fn saved_proxy(state: &AppState) -> Result<Option<String>> {
    Ok(history_connection(state)?
        .query_row(
            "SELECT value FROM manager_settings WHERE key='relogin_proxy'",
            [],
            |r| r.get(0),
        )
        .optional()?)
}
fn effective_login_config(state: &AppState) -> Result<Config> {
    let mut config = state.login_config.clone();
    if let Some(proxy) = saved_proxy(state)? {
        config.proxy = if proxy.is_empty() { None } else { Some(proxy) };
    }
    Ok(config)
}
fn proxy_view(state: &AppState) -> Result<serde_json::Value> {
    let saved = saved_proxy(state)?;
    let effective = effective_login_config(state)?;
    Ok(
        json!({"mode":if effective.proxy.is_some(){"proxy"}else{"direct"},"display":effective.proxy.as_deref().map(network::redacted_proxy).transpose()?,"source":if saved.is_some(){"dashboard"}else{"startup"}}),
    )
}
async fn login_proxy(State(state): State<AppState>) -> Response {
    match blocking(move || proxy_view(&state)).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "storage_unavailable"),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProxyBody {
    mode: String,
    proxy: Option<String>,
}
async fn save_login_proxy(State(state): State<AppState>, Json(body): Json<ProxyBody>) -> Response {
    let proxy = match (body.mode.as_str(), body.proxy) {
        ("direct", None) => String::new(),
        ("proxy", Some(v)) => match normalize_proxy_url(&v) {
            Ok(v) => v,
            Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_proxy_url"),
        },
        _ => return error(StatusCode::BAD_REQUEST, "invalid_proxy_settings"),
    };
    match blocking(move || {history_connection(&state)?.execute("INSERT INTO manager_settings(key,value) VALUES('relogin_proxy',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[proxy])?;proxy_view(&state)}).await {
        Ok(v)=>Json(v).into_response(),Err(_)=>error(StatusCode::INTERNAL_SERVER_ERROR,"storage_unavailable")
    }
}
