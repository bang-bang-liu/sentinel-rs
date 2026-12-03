use anyhow::Result;
pub use sentinel_accounts::{Account, AccountPage, AccountQuery, AccountView};

#[derive(Clone)]
pub struct Accounts(sentinel_accounts::Store);
impl Accounts {
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self(sentinel_accounts::Store::new(path))
    }
    pub fn check(&self) -> Result<()> {
        self.0.check()
    }
    pub fn get(&self, id: i64) -> Result<Option<Account>> {
        self.0.get(id)
    }
    pub fn list(&self, query: &AccountQuery) -> Result<AccountPage> {
        self.0.list(query)
    }
    pub async fn lock(&self, id: i64) -> tokio::sync::OwnedMutexGuard<()> {
        self.0.lock(id).await
    }
    pub fn save_login(&self, id: i64, login: &crate::login::LoginOutput) -> Result<()> {
        let account = self
            .get(id)?
            .ok_or_else(|| anyhow::anyhow!("account_not_found"))?;
        self.save_login_for(id, &account.email, login)
    }
    pub fn save_login_for(
        &self,
        id: i64,
        email: &str,
        login: &crate::login::LoginOutput,
    ) -> Result<()> {
        self.0.save_login(
            id,
            email,
            &login.access_token,
            &login.cookies,
            login.new_totp_secret.as_deref(),
            crate::now(),
        )
    }
}
