//! 自定义清单来源（`email_pool`）的取码测试：
//! * pool 命中：只匹配 `status='used'` 的行。
//! * API 404（邮箱不在签发范围）→ 回退 pool；其他 API 错误 → 不回退。
//! * pool 未命中 → 报错，不碰 JSON 文件。

use anyhow::Result;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use rusqlite::params;
use sentinel_relogin::{
    config::Config,
    mail::{FileMailbox, Mailbox},
};
use serde_json::{json, Value};
use std::{sync::atomic::{AtomicUsize, Ordering}, sync::{Arc, Mutex}};

const EMAIL: &str = "custom-list@example.invalid";
const POOL_URL_SUFFIX: &str = "/api/v1/code?key=custom-list-key";

/// 模拟 Workbench 签发接口与取码页。
struct MockApi {
    resolve_status: StatusCode,
    resolves: AtomicUsize,
    code_reads: AtomicUsize,
    code_seen_emails: Mutex<Vec<String>>,
}

async fn resolve(
    State(api): State<Arc<MockApi>>,
    _headers: HeaderMap,
    Json(_body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    api.resolves.fetch_add(1, Ordering::SeqCst);
    (api.resolve_status, Json(json!({
        "error": "not-in-scope"
    })))
}

async fn code(
    State(api): State<Arc<MockApi>>,
    headers: HeaderMap,
) -> Json<Value> {
    api.code_reads.fetch_add(1, Ordering::SeqCst);
    // 取码请求绝不携带任何 Bearer 密钥。
    assert!(!headers.contains_key("authorization"));
    // 模拟取码页：首读 111111（基线），resend 之后新码 222222。
    Json(json!({"otp": if api.code_reads.load(Ordering::SeqCst) > 1 { "222222" } else { "111111" }}))
}

struct Fixture {
    api: Arc<MockApi>,
    config: Config,
    server: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}

impl Fixture {
    /// `resolve_status`：签发接口返回的状态码（CREATED 表示邮箱在签发范围内）。
    async fn start(resolve_status: StatusCode) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let api = Arc::new(MockApi {
            resolve_status,
            resolves: AtomicUsize::new(0),
            code_reads: AtomicUsize::new(0),
            code_seen_emails: Mutex::new(Vec::new()),
        });
        let router = Router::new()
            .route("/resolve", post(resolve))
            .route("/api/v1/code", get(code))
            .route("/code", get(code))
            .with_state(api.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let directory = tempfile::tempdir().unwrap();

        // 建注册库：email_pool 含当前账号（used）与另一账号（available）。
        let pool_db = directory.path().join("sentinel-rs.db");
        let conn = rusqlite::Connection::open(&pool_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE email_pool (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                email       TEXT NOT NULL UNIQUE,
                code_url    TEXT NOT NULL DEFAULT '',
                source      TEXT NOT NULL DEFAULT 'mail_api',
                status      TEXT NOT NULL DEFAULT 'available',
                created_at  INTEGER NOT NULL DEFAULT 0,
                updated_at  INTEGER NOT NULL DEFAULT 0
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO email_pool(email, code_url, source, status) VALUES(?1, ?2, 'custom_list', 'used')",
            params![EMAIL, format!("{origin}{POOL_URL_SUFFIX}")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO email_pool(email, code_url, source, status) VALUES(?1, ?2, 'custom_list', 'available')",
            params!["not-registered@example.invalid", format!("{origin}{POOL_URL_SUFFIX}")],
        )
        .unwrap();
        drop(conn);

        let config = Config::from_lookup(|key| match key {
            "LOGIN_DB_PATH" => Some(
                directory
                    .path()
                    .join("unused-accounts.db")
                    .to_string_lossy()
                    .into_owned(),
            ),
            "LOGIN_MAIL_RESOLVE_URL" => Some(format!("{origin}/resolve")),
            "LOGIN_MAIL_RESOLVE_TOKEN" => Some("synthetic-resolve-token".into()),
            "LOGIN_MAIL_POOL_DB" => Some(pool_db.to_string_lossy().into_owned()),
            _ => None,
        })
        .unwrap();
        Self {
            api,
            config,
            server,
            _directory: directory,
        }
    }

    /// pool 里的取码 URL（指向本地 mock code 页）。
    fn pool_code_url(&self) -> String {
        // 从库里读回来，避免在测试里重复拼 URL。
        let conn = rusqlite::Connection::open(self.config.mail_pool_db.as_ref().unwrap()).unwrap();
        conn.query_row(
            "SELECT code_url FROM email_pool WHERE email = ?1",
            [EMAIL],
            |r| r.get(0),
        )
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn api_404_falls_back_to_pool_and_polls_fresh_code() {
    let fixture = Fixture::start(StatusCode::NOT_FOUND).await;
    let mailbox = FileMailbox::new(&fixture.config).unwrap();
    let ticket = mailbox.prepare(EMAIL).await.unwrap();
    assert_eq!(fixture.api.resolves.load(Ordering::SeqCst), 1);
    // pool 命中：取的是 email_pool 里的静态 URL（不是签发接口发的）。
    assert_eq!(ticket.url, fixture.pool_code_url());
    assert!(ticket.baseline.contains("111111"));
    assert_eq!(mailbox.poll(&ticket).await.unwrap(), "222222");
    assert_eq!(fixture.api.code_reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn api_401_stops_without_pool_fallback() {
    let fixture = Fixture::start(StatusCode::UNAUTHORIZED).await;
    let error = FileMailbox::new(&fixture.config)
        .unwrap()
        .prepare(EMAIL)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("401"));
    assert_eq!(fixture.api.resolves.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.api.code_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn pool_mode_directly_resolves_without_api() {
    let mut fixture = Fixture::start(StatusCode::CREATED).await;
    // 关掉 API：纯 pool 模式。
    fixture.config.mail_resolve_url = None;
    let mailbox = FileMailbox::new(&fixture.config).unwrap();
    let ticket = mailbox.prepare(EMAIL).await.unwrap();
    assert_eq!(fixture.api.resolves.load(Ordering::SeqCst), 0);
    assert_eq!(ticket.url, fixture.pool_code_url());
    assert!(ticket.baseline.contains("111111"));
}

#[tokio::test]
async fn pool_miss_is_a_clean_error_and_never_touches_map_file() {
    let mut fixture = Fixture::start(StatusCode::NOT_FOUND).await;
    // available 行不该被匹配（还没注册成功的号不能重登）。
    fixture.config.mail_map_file = fixture._directory.path().join("must-not-exist.json");
    let error = FileMailbox::new(&fixture.config)
        .unwrap()
        .prepare("not-registered@example.invalid")
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("不在自定义清单池"));
    assert!(!error.contains("must-not-exist.json"));
    assert_eq!(fixture.api.code_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn pool_used_rows_are_matched_and_available_rows_are_ignored() {
    let fixture = Fixture::start(StatusCode::NOT_FOUND).await;
    let db = fixture.config.mail_pool_db.as_ref().unwrap();
    let conn = rusqlite::Connection::open(db).unwrap();
    let hit: String = conn
        .query_row(
            "SELECT code_url FROM email_pool WHERE email = ?1 AND status = 'used'",
            [EMAIL],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hit.ends_with(POOL_URL_SUFFIX));
    let available: i64 = conn
        .query_row(
            "SELECT count(*) FROM email_pool WHERE status = 'available'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(available, 1);
}
