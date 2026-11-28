//! 从注册库 `email_pool` 表解析账号的取码 URL（自定义清单来源）。
//!
//! 注册主程序用 `REG_MAIL_LIST_FILE`（`email----code_url` 清单）注册时，
//! 邮箱与其静态取码 URL 会落到注册库 `email_pool` 表（`source='custom_list'`，
//! 注册成功 `status='used'`）。重登遇邮箱挑战时按 email 精确匹配取回：
//!
//! * 只认 `status='used'`（注册成功）的行——available / in_use / failed 不参与。
//! * 每次挑战**只读连接**实时重读（与 JSON 文件映射"重新读取"语义一致），
//!   注册新成功一个号，无需任何手动同步即可重登。
//! * 取回的 URL 由现有读取器直连访问（`no_proxy`，SG 本机网络）。

use anyhow::{bail, Context, Result};
use rusqlite::{OpenFlags, OptionalExtension};
use std::path::Path;

/// 按邮箱精确匹配 `email_pool` 中已注册成功的自定义清单邮箱，返回其取码 URL。
pub fn resolve(db_path: &Path, email: &str) -> Result<String> {
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .with_context(|| format!("只读打开注册库失败: {}", db_path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(15))
        .context("设置注册库 busy_timeout 失败")?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT code_url FROM email_pool
             WHERE email = ?1 AND status = 'used' AND code_url != ''
             ORDER BY updated_at DESC LIMIT 1",
            [email],
            |row| row.get(0),
        )
        .optional()
        .context("查询 email_pool 失败")?;
    let raw = raw.ok_or_else(|| {
        anyhow::anyhow!("此账号的邮箱不在自定义清单池（email_pool）中")
    })?;
    let url = url::Url::parse(&raw).map_err(|_| anyhow::anyhow!("此账号的取码 URL 格式无效"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("取码 URL 必须使用 HTTP 或 HTTPS");
    }
    Ok(raw)
}
