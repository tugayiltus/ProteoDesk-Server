//! The console of a service that has a key for secrets.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::connect_info::MockConnectInfo;
use proteodesk_management::vault::{Keyring, new_key};
use proteodesk_management::{keep_secrets, router};
use sqlx::PgPool;

use crate::common::{Console, PASSWORD, admin};

/// A browser of a service that has a key for secrets.
pub fn console(pool: &PgPool) -> Console {
    let app = keep_secrets(router(pool.clone()), Arc::new(Keyring::parse(&new_key().unwrap()).unwrap()));
    let app = app.layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
    Console { app, cookie: None, csrf: None }
}

pub async fn root(pool: &PgPool) -> Console {
    admin(pool).await;
    console(pool).signed_in("root", PASSWORD).await
}
