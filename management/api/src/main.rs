#![deny(clippy::unwrap_used, clippy::expect_used)]

use std::env;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, bail};
use proteodesk_management::vault::{self, KEY_FILE, Keyring};
use proteodesk_management::{
    accept_devices, accept_service, accounts, ask_helper, behind_proxy, directory, keep_releases, keep_secrets, limit_books, releases, retention, router,
    trust_mail_server, trust_providers,
};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const DEFAULT_LISTEN: &str = "127.0.0.1:21114";
const USAGE: &str = "usage: proteodesk-management serve | setup-code | recover-admin USER-NAME | secrets-key | reseal-secrets";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();

    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    if !matches!(
        arguments[..],
        ["serve" | "setup-code" | "secrets-key" | "reseal-secrets"] | ["recover-admin", _]
    ) {
        bail!(USAGE);
    }
    if arguments == ["secrets-key"] {
        println!("{}", vault::new_key()?);
        return Ok(());
    }
    let keyring = match env::var_os(KEY_FILE) {
        Some(path) => Some(Arc::new(Keyring::read(Path::new(&path)).context(KEY_FILE)?)),
        None => None,
    };
    let url = env::var("DATABASE_URL").context("DATABASE_URL is not set")?;
    let pool = PgPool::connect(&url).await.context("cannot connect to PostgreSQL")?;
    sqlx::migrate!().run(&pool).await.context("database migration failed")?;
    match arguments[..] {
        ["setup-code"] => {
            println!("{}", accounts::issue_setup_code(&pool).await?);
            return Ok(());
        }
        ["recover-admin", username] => {
            println!("{}", accounts::issue_recovery_code(&pool, username).await?);
            return Ok(());
        }
        ["reseal-secrets"] => {
            let keyring = keyring.with_context(|| format!("{KEY_FILE} is not set"))?;
            println!("{} secrets sealed with the new key", keyring.reseal(&pool).await?);
            return Ok(());
        }
        _ => {}
    }
    if let Some(keyring) = &keyring {
        keyring.check(&pool).await.context(KEY_FILE)?;
    }

    let listen = env::var("PROTEODESK_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.to_owned());
    let provider_authority = match env::var_os("PROTEODESK_PROVIDER_CA_FILE") {
        Some(path) => Some(std::fs::read_to_string(&path).context("cannot read PROTEODESK_PROVIDER_CA_FILE")?),
        None => None,
    };
    let access = directory::Access::new(keyring.clone(), provider_authority.as_deref()).context("PROTEODESK_PROVIDER_CA_FILE is not usable")?;
    tokio::spawn(retention::keep_clean(pool.clone()));
    tokio::spawn(directory::keep_checked(pool.clone(), access));
    let mut app = router(pool);
    if let Some(keyring) = keyring {
        app = keep_secrets(app, keyring);
    }
    if let Some(path) = env::var_os("PROTEODESK_MAIL_CA_FILE") {
        let pem = std::fs::read_to_string(&path).context("cannot read PROTEODESK_MAIL_CA_FILE")?;
        app = trust_mail_server(app, &pem).context("PROTEODESK_MAIL_CA_FILE is not usable")?;
    }
    if let Some(pem) = provider_authority {
        app = trust_providers(app, &pem).context("PROTEODESK_PROVIDER_CA_FILE is not usable")?;
    }
    if let Ok(entries) = env::var("PROTEODESK_MAX_BOOK_ENTRIES") {
        let entries: NonZeroU32 = entries.parse().context("PROTEODESK_MAX_BOOK_ENTRIES is not a number above 0")?;
        app = limit_books(app, entries.get());
    }
    if let Ok(secret) = env::var("PROTEODESK_SERVICE_SECRET") {
        app = accept_service(app, &secret).context("PROTEODESK_SERVICE_SECRET is not usable")?;
    }
    if let Ok(address) = env::var("PROTEODESK_PUBLIC_ADDRESS") {
        app = accept_devices(app, &address).context("PROTEODESK_PUBLIC_ADDRESS is not usable")?;
    }
    if let Some(folder) = env::var_os("PROTEODESK_UPDATE_FOLDER") {
        let root = env::var_os("PROTEODESK_UPDATE_ROOT_FILE").context("PROTEODESK_UPDATE_ROOT_FILE is not set")?;
        let root = std::fs::read(&root).context("cannot read PROTEODESK_UPDATE_ROOT_FILE")?;
        let source = releases::Source::new(root, folder.into()).context("PROTEODESK_UPDATE_FOLDER is not usable")?;
        app = keep_releases(app, source);
    }
    if let Some(socket) = env::var_os("PROTEODESK_HELPER_SOCKET") {
        app = ask_helper(app, socket.into());
    }
    if let Ok(proxy) = env::var("PROTEODESK_TRUSTED_PROXY") {
        app = behind_proxy(app, proxy.parse().context("PROTEODESK_TRUSTED_PROXY is not an IP address")?);
    }
    let listener = TcpListener::bind(&listen).await.with_context(|| format!("cannot listen on {listen}"))?;
    tracing::info!("listening on {}", listener.local_addr()?);
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown())
        .await
        .context("server failed")
}

async fn shutdown() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!("cannot listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate => {}
    }
}
