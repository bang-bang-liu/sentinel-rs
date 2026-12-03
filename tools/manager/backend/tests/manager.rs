use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use rusqlite::{params, Connection};
use sentinel_manager::{router, AppState};
use sentinel_offers::{
    application::{config::Config, service::Service},
    domain::campaign::Outcome,
    infrastructure::{results::Results, source::Source},
};
use sentinel_relogin::{
    accounts::{Account, Accounts},
    login::{LoginOutput, Runner},
    tasks::{Progress, Stage, Tasks},
    BoxFuture,
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tower::ServiceExt;

struct MockRunner;
impl Runner for MockRunner {
    fn run<'a>(
        &'a self,
        account: &'a Account,
        progress: Progress,
    ) -> BoxFuture<'a, anyhow::Result<LoginOutput>> {
        Box::pin(async move {
            assert_eq!(account.email, "user1@example.invalid");
            assert_eq!(account.password, "fixture-password-1");
            progress(Stage::Password);
            Ok(LoginOutput {
                access_token: "fixture-refreshed-token".into(),
                cookies: "fixture-cookie".into(),
                new_totp_secret: Some("FIXTURE-NEW-SECRET".into()),
            })
        })
    }
}
fn setup() -> (tempfile::TempDir, AppState, sentinel_offers::infrastructure::results::WriterLock) {
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("source");
    let state_dir = dir.path().join("state");
    std::fs::create_dir(&source_dir).unwrap();
    std::fs::create_dir(&state_dir).unwrap();
    let db = source_dir.join("accounts.db");
    let c = Connection::open(&db).unwrap();
    c.execute_batch("CREATE TABLE accounts(id INTEGER PRIMARY KEY,email TEXT,password TEXT,access_token TEXT,totp_secret TEXT,cookies TEXT,status TEXT,created_at INTEGER,updated_at INTEGER);").unwrap();
    for id in 1..=50 {
        c.execute(
            "INSERT INTO accounts VALUES(?1,?2,?3,'',?4,'','registered',1,1)",
            params![
                id,
                format!("user{id}@example.invalid"),
                format!("fixture-password-{id}"),
                format!("fixture-secret-{id}")
            ],
        )
        .unwrap();
    }
    let cfg = Config::parse(vec![
        "serve".into(),
        "--source-db".into(),
        db.to_string_lossy().into(),
        "--results-db".into(),
        state_dir.join("offers.db").to_string_lossy().into(),
        "--direct".into(),
    ])
    .unwrap();
    let source = Source::open(&db).unwrap();
    let (results, lock) = Results::writer(&cfg.results_db, &source.key()).unwrap();
    let history = state_dir.join("manager.db");
    let tasks = Tasks::open(&history).unwrap();
    let login_config = sentinel_relogin::config::Config::from_lookup(|k| {
        (k == "LOGIN_DB_PATH").then(|| db.to_string_lossy().into_owned())
    })
    .unwrap();
    (
        dir,
        AppState {
            offers: Service::new(cfg, source, results),
            accounts: Accounts::new(db),
            tasks,
            login_config,
            history_db: history,
            token: Arc::new("a".repeat(64)),
            runner: Some(Arc::new(MockRunner)),
        },
        lock,
    )
}
async fn call(
    state: &AppState,
    method: &str,
    path: &str,
    body: Value,
    auth: bool,
    origin: Option<&str>,
) -> (StatusCode, Value, String) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:8787")
        .header("content-type", "application/json");
    if auth {
        req = req.header("authorization", format!("Bearer {}", state.token));
    }
    if let Some(o) = origin {
        req = req.header("origin", o);
    }
    let response = router(state.clone())
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let cache = response
        .headers()
        .get("cache-control")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        cache,
    )
}
async fn finish(tasks: &Tasks) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if tasks.latest().is_some_and(|t| t.status != "running") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn reveal_requires_auth_origin_and_exact_account_without_list_leakage() {
    let (_dir, s, _lock) = setup();
    let path = "/api/accounts/2/credentials/reveal";
    assert_eq!(
        call(&s, "POST", path, json!({}), false, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &s,
            "POST",
            path,
            json!({}),
            true,
            Some("https://example.invalid")
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, v, cache) = call(&s, "POST", path, json!({}), true, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache, "no-store");
    assert_eq!(v["email"], "user2@example.invalid");
    assert_eq!(v["password"], "fixture-password-2");
    assert_eq!(v["totp_secret"], "fixture-secret-2");
    assert!(v.get("access_token").is_none());
    assert!(v.get("cookies").is_none());
    let (_, list, _) = call(&s, "GET", "/api/accounts", json!({}), true, None).await;
    assert!(!list.to_string().contains("fixture-password"));
    assert!(!list.to_string().contains("fixture-secret"));
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/accounts/999/credentials/reveal",
            json!({}),
            true,
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/accounts/0/credentials/reveal",
            json!({}),
            true,
            None
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}
#[tokio::test]
async fn team_selection_counts_fifty_and_keeps_prior_plus_result() {
    let (_dir, s, _lock) = setup();
    let accounts = s.offers.source.accounts().unwrap();
    let old = s
        .offers
        .results
        .create_task(&s.offers.source.key(), &accounts, &["plus-1-month-free"])
        .unwrap();
    s.offers.results.start_task(&old).unwrap();
    let outcome = Outcome::unknown("fixture_unknown", Some(200));
    for a in &accounts {
        s.offers
            .results
            .record(&old, a.id, "plus-1-month-free", &outcome)
            .unwrap();
    }
    s.offers
        .results
        .finish(&old, "completed", None, None)
        .unwrap();
    let (status, v, _) = call(
        &s,
        "POST",
        "/api/tasks",
        json!({"scope":"all","coupons":["team-1-month-free"]}),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let id = v["task_id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if s.offers.task(id).await.unwrap().unwrap().status == "completed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let task = s.offers.task(id).await.unwrap().unwrap();
    assert_eq!(task.total_checks, 50);
    assert_eq!(task.total_accounts, 50);
    let rows = s.offers.results.checks(id).unwrap();
    assert_eq!(rows.len(), 50);
    assert!(rows
        .iter()
        .all(|r| r.coupon == "team-1-month-free" && r.attempts == 0));
    let views = s.offers.results.views(&accounts).unwrap();
    assert!(views.iter().all(|v| v.checks.len() == 2));
}
#[tokio::test]
async fn relogin_updates_correct_row_and_history_survives_restart() {
    let (_dir, s, _lock) = setup();
    let (status, v, _) = call(
        &s,
        "POST",
        "/api/relogin",
        json!({"account_id":1}),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    finish(&s.tasks).await;
    let id = v["task_id"].as_str().unwrap();
    assert_eq!(s.tasks.get(id).unwrap().status, "succeeded");
    let c = Connection::open(&s.login_config.db_path).unwrap();
    let updated: (String, String, String) = c
        .query_row(
            "SELECT access_token,cookies,totp_secret FROM accounts WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        updated,
        (
            "fixture-refreshed-token".into(),
            "fixture-cookie".into(),
            "FIXTURE-NEW-SECRET".into()
        )
    );
    assert_eq!(
        c.query_row("SELECT access_token FROM accounts WHERE id=2", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        ""
    );
    let reopened = Tasks::open(&s.history_db).unwrap();
    assert_eq!(reopened.get(id).unwrap().status, "succeeded");
    let payload = serde_json::to_string(&reopened.list()).unwrap();
    for secret in [
        "fixture-password",
        "FIXTURE-NEW-SECRET",
        "fixture-refreshed-token",
        "fixture-cookie",
    ] {
        assert!(!payload.contains(secret));
    }
    let mut pending = reopened.get(id).unwrap();
    pending.task_id = "interrupted-fixture".into();
    pending.status = "running".into();
    Connection::open(&s.history_db)
        .unwrap()
        .execute(
            "INSERT INTO relogin_tasks VALUES(?1,?2,?3)",
            params![
                pending.task_id,
                pending.started_at,
                serde_json::to_string(&pending).unwrap()
            ],
        )
        .unwrap();
    assert_eq!(
        Tasks::open(&s.history_db)
            .unwrap()
            .get("interrupted-fixture")
            .unwrap()
            .status,
        "interrupted"
    );
}
#[tokio::test]
async fn shared_lock_waits_and_identity_change_cannot_overwrite_credentials() {
    let (_dir, s, _lock) = setup();
    let store = sentinel_accounts::Store::new(&s.login_config.db_path);
    let guard = store.lock(1).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(30), s.offers.source.lock(1))
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(30), s.accounts.lock(1))
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(30), s.accounts.lock(2))
            .await
            .is_ok()
    );
    let account = s.accounts.get(1).unwrap().unwrap();
    let id = s
        .tasks
        .start(account, s.accounts.clone(), Arc::new(MockRunner))
        .unwrap_or_else(|_| panic!("task not started"));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(s.tasks.get(&id).unwrap().status, "running");
    drop(guard);
    finish(&s.tasks).await;
    assert_eq!(s.tasks.get(&id).unwrap().status, "succeeded");
    Connection::open(&s.login_config.db_path)
        .unwrap()
        .execute(
            "UPDATE accounts SET email='replacement@example.invalid' WHERE id=1",
            [],
        )
        .unwrap();
    assert!(store
        .save_login(
            1,
            "user1@example.invalid",
            "bad-token",
            "bad-cookie",
            None,
            2
        )
        .is_err());
}
#[tokio::test]
async fn proxy_settings_are_independent_and_redacted() {
    let (_dir, s, _lock) = setup();
    assert_eq!(
        call(
            &s,
            "PUT",
            "/api/settings/proxy",
            json!({"mode":"proxy","proxy":"http://127.0.0.1:9991"}),
            true,
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    let fixture_proxy = format!("http://{}:{}@127.0.0.1:9992", "fixture-user", "fixture-proxy-password");
    let (status, v, _) = call(
        &s,
        "PUT",
        "/api/settings/relogin-proxy",
        json!({"mode":"proxy","proxy":fixture_proxy}),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["display"], "http://***@127.0.0.1:9992");
    assert!(!v.to_string().contains("fixture-proxy-password"));
    assert_eq!(
        s.offers.results.query_proxy().unwrap().unwrap(),
        "http://127.0.0.1:9991"
    );
    assert_eq!(
        call(
            &s,
            "PUT",
            "/api/settings/relogin-proxy",
            json!({"mode":"proxy","proxy":"ftp://example.invalid:21"}),
            true,
            None
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}
