//! 自定义邮箱清单 Provider（mail_list + email_pool）单元测试。

use sentinel_rs::flow::{mail_list, store::Store};

fn entry(email_addr: &str, code_url: &str) -> mail_list::MailListEntry {
    mail_list::MailListEntry {
        email: email_addr.into(),
        code_url: code_url.into(),
    }
}

fn temp_db_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sentinel-mail-list-tests-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parse_list_accepts_comments_and_skips_blank_lines() {
    let raw = "# 注释\n\na@x.com----https://m.test/c?k=1\n  b@x.com----https://m.test/c?k=2  \n";
    let entries = mail_list::parse_list(raw, false).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].email, "a@x.com");
    assert_eq!(entries[0].code_url, "https://m.test/c?k=1");
    assert_eq!(entries[1].email, "b@x.com");
    assert_eq!(entries[1].code_url, "https://m.test/c?k=2");
}

#[test]
fn parse_list_rejects_bad_lines() {
    // 缺 ----
    assert!(mail_list::parse_list("a@x.com-https://m.test", false).is_err());
    // 邮箱无 @
    assert!(mail_list::parse_list("ax.com----https://m.test", false).is_err());
    // 仍拒绝非 HTTP/HTTPS 协议。
    for url in ["ftp://m.test/c", "file:///tmp/code", "data:text/plain,123456", "m.test/c"] {
        let raw = format!("a@x.com----{url}");
        assert!(mail_list::parse_list(&raw, false).is_err());
        assert!(mail_list::parse_list(&raw, true).is_err());
    }
    // 空 / 只有注释
    assert!(mail_list::parse_list("# 只有注释\n\n", false).is_err());
    // 重复邮箱（两行取码 URL 不同 → 拒绝，避免歧义）
    assert!(
        mail_list::parse_list("a@x.com----https://m.test/1\na@x.com----https://m.test/2", false)
            .is_err()
    );
}

#[test]
fn parse_list_accepts_http_and_https_without_opt_in() {
    for url in [
        "https://mail.example.invalid/code?id=a%40example.invalid",
        "http://mail.example.invalid/code?id=a%40example.invalid",
        "http://192.0.2.10:28017/api/plus/v4/getcode?id=a@example.invalid",
        "http://127.0.0.1:8080/c",
        "http://[::1]:8080/c",
    ] {
        for allow_insecure in [false, true] {
            let raw = format!("a@example.invalid----{url}");
            let entries = mail_list::parse_list(&raw, allow_insecure).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].code_url, url);
        }
    }
}

#[test]
fn upsert_is_idempotent_and_claim_rotates_exactly_once() {
    let dir = temp_db_dir("upsert");
    let store = Store::open(dir.join("test.db")).unwrap();
    store.init().unwrap();
    let entries = vec![
        entry("a@x.com", "https://m.test/1"),
        entry("b@x.com", "https://m.test/2"),
    ];
    assert_eq!(
        store.upsert_mail_pool(&entries, mail_list::POOL_SOURCE).unwrap(),
        (2, 2)
    );
    // 幂等：已存在的行不碰（保进度/状态）。
    assert_eq!(
        store.upsert_mail_pool(&entries, mail_list::POOL_SOURCE).unwrap(),
        (0, 2)
    );

    let first = store.claim_mail_pool(mail_list::POOL_SOURCE).unwrap();
    let second = store.claim_mail_pool(mail_list::POOL_SOURCE).unwrap();
    assert_ne!(first.0, second.0);
    let err = store.claim_mail_pool(mail_list::POOL_SOURCE).unwrap_err();
    assert!(err.to_string().contains("已耗尽"));
}

#[test]
fn mark_result_only_reaches_used_or_failed_and_stops_reclaim() {
    let dir = temp_db_dir("mark");
    let store = Store::open(dir.join("test.db")).unwrap();
    store.init().unwrap();
    store
        .upsert_mail_pool(&[entry("a@x.com", "https://m.test/1")], mail_list::POOL_SOURCE)
        .unwrap();
    let (email_addr, _) = store.claim_mail_pool(mail_list::POOL_SOURCE).unwrap();
    store.mark_mail_pool(&email_addr, "failed").unwrap();
    // failed 不回收：不可再领取。
    assert!(store.claim_mail_pool(mail_list::POOL_SOURCE).is_err());
    assert_eq!(store.mail_pool_count(mail_list::POOL_SOURCE, "failed").unwrap(), 1);
    // 非法状态被拒。
    assert!(store.mark_mail_pool(&email_addr, "available").is_err());
}

#[test]
fn concurrent_claims_never_return_the_same_email() {
    let dir = temp_db_dir("concurrent");
    let db = dir.join("test.db");
    {
        let store = Store::open(&db).unwrap();
        store.init().unwrap();
        let entries: Vec<_> = (0..8)
            .map(|i| entry(&format!("u{i}@x.com"), &format!("https://m.test/{i}")))
            .collect();
        store.upsert_mail_pool(&entries, mail_list::POOL_SOURCE).unwrap();
    }
    // 模拟并发注册：每个连接独立领取，结果不得重复。
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let db = db.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let store = Store::open(&db).unwrap();
                store.init().unwrap();
                if let Ok((email_addr, _)) = store.claim_mail_pool(mail_list::POOL_SOURCE) {
                    tx.send(email_addr).unwrap();
                }
            })
        })
        .collect();
    drop(tx);
    for handle in handles {
        handle.join().unwrap();
    }
    let claimed: Vec<String> = rx.iter().collect();
    assert_eq!(claimed.len(), 4);
    let mut sorted = claimed.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 4, "并发领取不得重复: {claimed:?}");
}

#[test]
fn claim_entry_imports_list_and_remaining_tracks_available() {
    let dir = temp_db_dir("claim-entry");
    let list = dir.join("mail-list.txt");
    std::fs::write(
        &list,
        "# 注释\na@x.com----http://m.test/1\nb@x.com----https://m.test/2\n",
    )
    .unwrap();
    let db = dir.join("test.db");
    let first = mail_list::claim_entry(&db, &list, false).unwrap();
    assert_eq!(first.email, "a@x.com");
    assert_eq!(first.code_url, "http://m.test/1");
    assert_eq!(mail_list::remaining(&db).unwrap(), 1);
    let second = mail_list::claim_entry(&db, &list, false).unwrap();
    assert_eq!(second.email, "b@x.com");
    assert_eq!(mail_list::remaining(&db).unwrap(), 0);
    // 耗尽即停（不回退 mail_api）。
    assert!(mail_list::claim_entry(&db, &list, false).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- JSON 取码接口适配（veilimage 等返回 JSON 而非 HTML） ----

#[test]
fn json_otp_success_returns_code() {
    use sentinel_rs::flow::email::extract_otp;
    let body = r#"{"code":"123456","email":"a@x.com","subject":"","time":"","success":true}"#;
    assert_eq!(
        extract_otp(body, Some(0), &Default::default()).as_deref(),
        Some("123456")
    );
}

#[test]
fn json_otp_empty_or_failed_returns_none() {
    use sentinel_rs::flow::email::extract_otp;
    let empty = r#"{"code":"","email":"a@x.com","subject":"","time":"","success":false}"#;
    assert_eq!(extract_otp(empty, Some(0), &Default::default()), None);
    let bad_code =
        r#"{"code":"12ab56","email":"a@x.com","subject":"x","time":"","success":true}"#;
    assert_eq!(extract_otp(bad_code, Some(0), &Default::default()), None);
    let no_success = r#"{"code":"123456"}"#;
    assert_eq!(extract_otp(no_success, Some(0), &Default::default()), None);
}

#[test]
fn html_otp_still_works_after_json_support() {
    use sentinel_rs::flow::email::extract_otp;
    let html = r#"<article><div class="meta">时间：2026-11-28 23:20:00</div><div class="code">654321</div></article>"#;
    // after_ts=0 → 时间戳远晚于 after，视为新码
    assert_eq!(
        extract_otp(html, Some(0), &Default::default()).as_deref(),
        Some("654321")
    );
}
