//! 自定义邮箱清单 Provider（`account----url` 静态清单 → `email_pool` 表）。
//!
//! ### 清单格式
//! 每行一条：`email----code_url`；`#` 开头为注释，空行跳过。例：
//! ```text
//! # 注释行
//! hassock-38.helots@icloud.com----https://mail.example.com/api/v1/code?key=...
//! ```
//!
//! ### 运行方式
//! * 启动校验（`require_live_prerequisites`）即解析全清单，坏行 fail-fast。
//! * 领取时把清单 **upsert** 进 `email_pool`（`source='custom_list'`）：
//!   已存在的行不碰（幂等、保进度），新行 `status='available'`。
//! * 领取 = 乐观锁原子流转 `available → in_use`（并发注册不会重复分同一邮箱）。
//! * 注册成功 → `used`；失败 → `failed`（均不回收，需人工处理）。
//! * 清单耗尽 → 报错停止，**不**回退 mail_api（两个来源互斥：设了
//!   `REG_MAIL_LIST_FILE` 就不用 `REG_MAIL_API_BASE_URL`）。

use super::{email, store::Store};
use anyhow::{bail, Context, Result};
use std::path::Path;

/// email_pool 里自定义清单来源的固定标记。
pub const POOL_SOURCE: &str = "custom_list";

/// 清单里的一条邮箱。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailListEntry {
    pub email: String,
    pub code_url: String,
}

/// 解析清单文本（每行 `email----code_url`；`#` 注释、空行跳过；email 去重）。
pub fn parse_list(raw: &str, allow_insecure: bool) -> Result<Vec<MailListEntry>> {
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = |msg: String| anyhow::anyhow!("清单第 {} 行: {msg}", idx + 1);
        let (raw_email, raw_url) = line
            .split_once("----")
            .ok_or_else(|| bad(format!("格式无效（期望 `email----code_url`）: {line:?}")))?;
        let entry = MailListEntry {
            email: raw_email.trim().to_string(),
            code_url: raw_url.trim().to_string(),
        };
        if !entry.email.contains('@') || entry.email.chars().any(char::is_whitespace) {
            return Err(bad(format!("邮箱非法: {:?}", entry.email)));
        }
        // 与 mail_api 返回的 code_url 同一校验标准：https（或放行后的回环 http）。
        email::check_fetchable_url("code_url", &entry.code_url, allow_insecure)
            .map_err(|e| bad(format!("{e:#}")))?;
        out.push(entry);
    }
    if out.is_empty() {
        bail!("清单为空（没有有效行）");
    }
    let mut seen = std::collections::HashSet::new();
    for entry in &out {
        if !seen.insert(entry.email.as_str()) {
            bail!("清单里邮箱重复: {}", entry.email);
        }
    }
    Ok(out)
}

/// 读清单文件并解析。
pub fn load_file(path: impl AsRef<Path>, allow_insecure: bool) -> Result<Vec<MailListEntry>> {
    let path = path.as_ref();
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("读取邮箱清单失败: {}", path.display()))?;
    parse_list(&raw, allow_insecure)
        .with_context(|| format!("解析邮箱清单失败: {}", path.display()))
}

/// 领取一个邮箱：导入清单（幂等）→ 原子流转 `available → in_use`。
///
/// 每次注册现开一个短连接领取（SQLite WAL 多连接安全），领取后连接即弃，
/// 不影响注册链路稍后自己的落库连接。
pub fn claim_entry(
    db_path: impl AsRef<Path>,
    list_path: impl AsRef<Path>,
    allow_insecure: bool,
) -> Result<MailListEntry> {
    let entries = load_file(list_path, allow_insecure)?;
    let store = Store::open(db_path)?;
    store.init()?;
    store.upsert_mail_pool(&entries, POOL_SOURCE)?;
    let (mail_entry_email, code_url) = store.claim_mail_pool(POOL_SOURCE)?;
    Ok(MailListEntry {
        email: mail_entry_email,
        code_url,
    })
}

/// 回写领取结果（成功 `"used"` / 失败 `"failed"`）。
pub fn mark_result(db_path: impl AsRef<Path>, email_addr: &str, status: &str) -> Result<()> {
    let store = Store::open(db_path)?;
    store.mark_mail_pool(email_addr, status)
}

/// 当前剩余可领取数量（清单模式 banner 显示用；库不存在时调用方自行跳过）。
pub fn remaining(db_path: impl AsRef<Path>) -> Result<i64> {
    let store = Store::open(db_path)?;
    store.mail_pool_count(POOL_SOURCE, "available")
}
