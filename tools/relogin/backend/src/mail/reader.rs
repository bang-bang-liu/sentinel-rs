use super::{mapping, pool, resolver, Mailbox};
use crate::{config::Config, BoxFuture};
use anyhow::{bail, Result};
use sentinel_rs::flow::otp;
use std::{collections::HashSet, path::PathBuf, time::Duration};

pub struct MailTicket {
    pub url: String,
    pub baseline: HashSet<String>,
    pub issued_after: i64,
}

pub struct FileMailbox {
    map_file: PathBuf,
    token: Option<String>,
    resolve_url: Option<String>,
    resolve_token: Option<String>,
    /// 注册库路径（`LOGIN_MAIL_POOL_DB`）：API 404（邮箱不在签发范围）时
    /// 按邮箱查 `email_pool`（自定义清单来源）；未配置 API 时直接作为首选。
    pool_db: Option<PathBuf>,
    client: wreq::Client,
    max_wait: Duration,
    interval: Duration,
}

impl FileMailbox {
    pub fn new(config: &Config) -> Result<Self> {
        Ok(Self {
            map_file: config.mail_map_file.clone(),
            token: config.mail_api_token.clone(),
            resolve_url: config.mail_resolve_url.clone(),
            resolve_token: config.mail_resolve_token.clone(),
            pool_db: config.mail_pool_db.clone(),
            client: wreq::Client::builder()
                .user_agent(concat!("sentinel-relogin/", env!("CARGO_PKG_VERSION")))
                .no_proxy()
                .redirect(wreq::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(|_| anyhow::anyhow!("无法创建独立邮箱读取器"))?,
            max_wait: config.otp_max_wait,
            interval: config.otp_poll_interval,
        })
    }

    async fn fetch(&self, url: &str) -> Result<String> {
        let mut request = self.client.get(url);
        if let Some(token) = self.token.as_ref().filter(|_| self.resolve_url.is_none()) {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("重登邮箱取码请求失败"))?;
        if !response.status().is_success() {
            if response.status().as_u16() == 410 {
                bail!("重登邮箱取码链接已过期，请重新发起重登");
            }
            bail!("重登邮箱取码返回 HTTP {}", response.status().as_u16());
        }
        response
            .text()
            .await
            .map_err(|_| anyhow::anyhow!("无法读取取码响应"))
    }
}

impl Mailbox for FileMailbox {
    fn prepare<'a>(&'a self, email: &'a str) -> BoxFuture<'a, Result<MailTicket>> {
        Box::pin(async move {
            // 取码地址解析（三选一，按配置自动落位）：
            // * API 模式（LOGIN_MAIL_RESOLVE_URL）：Workbench 签发，mail_api 来源的号。
            //   仅当 API 明确 404（邮箱不在签发范围）且配置了注册库时，回退 email_pool
            //   ——自定义清单来源的号 Workbench 覆盖不到，但同库 email_pool 里有。
            //   其余 API 错误（401/429/503/网络失败）照旧直接报错，不回退。
            // * pool 模式（LOGIN_MAIL_POOL_DB，无 API）：直接查 email_pool。
            // * JSON 文件模式（LOGIN_MAIL_MAP_FILE，两者皆无）：原静态映射行为不变。
            let url = match &self.resolve_url {
                Some(endpoint) => {
                    match resolver::resolve(
                        &self.client,
                        endpoint,
                        self.resolve_token.as_deref(),
                        email,
                    )
                    .await
                    {
                        Ok(url) => url,
                        Err(err) => {
                            if err.downcast_ref::<resolver::MailboxNotFound>().is_some() {
                                match &self.pool_db {
                                    Some(db) => pool::resolve(db, email)?,
                                    None => return Err(err),
                                }
                            } else {
                                return Err(err);
                            }
                        }
                    }
                }
                None => match &self.pool_db {
                    Some(db) => pool::resolve(db, email)?,
                    None => mapping::resolve(&self.map_file, email)?,
                },
            };
            let body = self.fetch(&url).await?;
            Ok(MailTicket {
                url,
                baseline: codes(&body),
                issued_after: crate::now(),
            })
        })
    }

    fn poll<'a>(&'a self, ticket: &'a MailTicket) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let deadline = tokio::time::Instant::now() + self.max_wait;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    bail!("等待重登邮箱验证码超时");
                }
                let body = tokio::time::timeout(remaining, self.fetch(&ticket.url))
                    .await
                    .map_err(|_| anyhow::anyhow!("等待重登邮箱验证码超时"))??;
                if let Some(code) = fresh_code(&body, ticket.issued_after, &ticket.baseline) {
                    return Ok(code);
                }
                tokio::time::sleep(
                    self.interval
                        .min(deadline.saturating_duration_since(tokio::time::Instant::now())),
                )
                .await;
            }
        })
    }
}

fn single_code(body: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        for node in [&value, &value["data"]] {
            for key in ["code", "otp"] {
                if let Some(raw) = node[key].as_str() {
                    if let Some(code) = otp::extract_otp(raw) {
                        return Some(code);
                    }
                }
            }
        }
    }
    let raw = body.trim();
    (raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_digit())).then(|| raw.to_owned())
}

pub fn codes(body: &str) -> HashSet<String> {
    let mut codes: HashSet<_> = otp::parse_cards(body)
        .iter()
        .filter_map(|c| c.otp())
        .collect();
    if let Some(code) = single_code(body) {
        codes.insert(code);
    }
    codes
}

pub fn fresh_code(body: &str, after: i64, baseline: &HashSet<String>) -> Option<String> {
    if !otp::parse_cards(body).is_empty() {
        return otp::select_fresh_otp(body, Some(after), baseline);
    }
    single_code(body).filter(|code| !baseline.contains(code))
}
