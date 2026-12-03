use anyhow::{bail, Context, Result};
use fs2::FileExt;
use sentinel_manager::AppState;
use sentinel_offers::{
    application::{
        checker,
        config::{database_files, same_file, Config},
        network,
        service::Service,
    },
    infrastructure::{
        results::{private_file, Results},
        source::Source,
    },
};
use sentinel_relogin::{accounts::Accounts, tasks::Tasks};
use std::{path::PathBuf, sync::Arc};

fn main() -> Result<()> {
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "serve" => (),
            "--env-file" => {
                dotenvy::from_path(args.next().context("missing_env_file")?)
                    .context("invalid_env_file")?;
            }
            "--version" => {
                println!("sentinel-manager {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" => {
                println!("sentinel-manager serve --env-file PATH\nConfiguration: MANAGER_ACCOUNT_DB, MANAGER_RESULTS_DB, MANAGER_STATE_DB, MANAGER_ADMIN_TOKEN_FILE, MANAGER_LISTEN, OFFERS_*, LOGIN_*");
                return Ok(());
            }
            _ => bail!("invalid_argument"),
        }
    }
    let get = |key: &str| std::env::var(key).with_context(|| format!("missing_{key}"));
    let source = get("MANAGER_ACCOUNT_DB")?;
    let results = get("MANAGER_RESULTS_DB")?;
    let history = PathBuf::from(get("MANAGER_STATE_DB")?);
    let token_path = get("MANAGER_ADMIN_TOKEN_FILE")?;
    let listen = std::env::var("MANAGER_LISTEN").unwrap_or_else(|_| "127.0.0.1:8787".into());
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "SENTINEL_LOG",
    ] {
        std::env::remove_var(name);
    }
    std::env::set_var("LOGIN_DB_PATH", &source);
    std::env::set_var("LOGIN_LISTEN", &listen);
    let login_config = sentinel_relogin::config::Config::from_env()?;
    let config = Config::parse(vec![
        "serve".into(),
        "--source-db".into(),
        source,
        "--results-db".into(),
        results,
        "--listen".into(),
        listen,
        "--admin-token-file".into(),
        token_path,
    ])?;
    let history = sentinel_offers::application::config::normalized(&history)?;
    let mut protected = database_files(config.source_db.as_ref().unwrap());
    protected.extend(database_files(&config.results_db));
    protected.push(config.admin_token_file.clone());
    if database_files(&history)
        .iter()
        .any(|p| protected.iter().any(|q| same_file(p, q)))
        || history.parent() == config.source_db.as_ref().unwrap().parent()
    {
        bail!("manager_paths_overlap")
    }
    if let Some(parent) = history.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(history.with_extension("lock"))?;
    lock.try_lock_exclusive()
        .context("manager_already_running")?;
    tracing_subscriber::fmt()
        .with_env_filter("off,sentinel_manager=info,sentinel_offers=info,sentinel_relogin=info")
        .with_target(false)
        .init();
    let accounts = Accounts::new(config.source_db.clone().unwrap());
    accounts.check()?;
    let source = Source::open(config.source_db.as_ref().unwrap())?;
    let (results, _offers_lock) = Results::writer(&config.results_db, &source.key())?;
    checker::client(&network::snapshot(&config, &results)?.0)?;
    let offers = Service::new(config.clone(), source, results);
    let token = sentinel_offers::api::admin_token(&config.admin_token_file)?;
    if !history.exists() {
        drop(private_file(&history, false)?);
    }
    let tasks = Tasks::open(&history)?;
    let state = AppState {
        offers: offers.clone(),
        accounts,
        tasks: tasks.clone(),
        login_config,
        history_db: history,
        token: Arc::new(token),
        runner: None,
    };
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async move {
            let listener = tokio::net::TcpListener::bind(config.listen).await?;
            tracing::info!(listen=%config.listen,"sentinel-manager ready");
            axum::serve(listener, sentinel_manager::router(state))
                .with_graceful_shutdown(async move {
                    signal().await;
                    offers.shutdown();
                    tasks.shutdown();
                    tokio::join!(offers.wait_idle(), tasks.wait_idle());
                })
                .await?;
            Ok(())
        })
}
async fn signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal");
        tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
