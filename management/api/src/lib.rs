#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod accounts;
mod address_books;
mod admission;
mod api_tokens;
mod audit;
mod client;
mod connections;
mod control_roles;
mod device_ids;
mod device_proof;
mod devices;
pub mod directory;
mod disconnects;
mod enrollment;
mod events;
mod groups;
mod http;
pub mod import;
mod logs;
mod mail;
pub mod maintenance;
mod notes;
mod offers;
mod openid;
mod providers;
pub mod releases;
pub mod retention;
mod saved_passwords;
mod second_factor;
mod secrets;
pub mod server_update;
mod server_updates;
mod sessions;
mod shared_books;
mod strategies;
pub mod totp;
mod updates;
pub mod vault;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{from_fn, map_request, map_response};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use sqlx::PgPool;

use http::ApiError;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MIN_SECRET_BYTES: usize = 32;

/// The console API and the API of the stock client. The caller must provide the peer address through `ConnectInfo`.
pub fn router(pool: PgPool) -> Router {
    let admin = Router::new()
        .route("/health", get(health))
        .route("/setup", get(accounts::setup_status).post(accounts::set_up))
        .route("/invites/accept", post(accounts::accept_invite))
        .route("/invites/look", post(accounts::look_at_invite))
        .route("/providers", get(providers::list).post(providers::create))
        .route("/providers/{id}", put(providers::update).delete(providers::remove))
        .route("/directory", get(directory::show).put(directory::save).delete(directory::remove))
        .route("/invites/directory", post(directory::accept_invite))
        .route("/oidc", get(openid::names))
        .route("/oidc/start", post(openid::start))
        .route("/oidc/callback", get(openid::come_back))
        .route("/oidc/pending", get(openid::pending).delete(openid::cancel))
        .route("/oidc/confirm", post(openid::confirm))
        .route("/session", get(sessions::current).post(sessions::sign_in).delete(sessions::sign_out))
        .route("/session/code", post(sessions::finish_sign_in))
        .route("/me", get(second_factor::show))
        .route("/me/second-factor", post(second_factor::start).delete(second_factor::remove))
        .route("/me/second-factor/confirm", post(second_factor::confirm))
        .route("/me/email", post(second_factor::ask_email).delete(second_factor::remove_email))
        .route("/me/email/confirm", post(second_factor::confirm_email))
        .route("/mail", get(mail::show).put(mail::save))
        .route("/mail/test", post(mail::test))
        .route("/me/recovery-codes", post(second_factor::replace_recovery_codes))
        .route("/me/sessions", get(second_factor::own_sessions))
        .route("/me/sessions/{id}", delete(second_factor::end_own_session))
        .route("/sign-in-settings", get(second_factor::settings).put(second_factor::set_settings))
        .route("/users", get(accounts::list).post(accounts::create))
        .route("/users/{id}", patch(accounts::update))
        .route("/users/{id}/invite", post(accounts::invite_again))
        .route("/users/{id}/provider", post(accounts::invite_to_provider))
        .route("/users/{id}/sessions", delete(accounts::end_sessions))
        .route("/users/{id}/second-factor", delete(second_factor::reset))
        .route("/user-groups", get(groups::user_groups).post(groups::create_user_group))
        .route("/user-groups/{id}", patch(groups::update_user_group).delete(groups::delete_user_group))
        .route("/user-groups/{id}/members", get(groups::members))
        .route("/user-groups/{id}/members/{user}", put(groups::add_member).delete(groups::remove_member))
        .route("/user-groups/{id}/rights", get(groups::rights))
        .route("/user-groups/{id}/rights/{user}", put(groups::set_rights))
        .route("/device-groups", get(groups::device_groups).post(groups::create_device_group))
        .route("/device-groups/{id}", patch(groups::rename_device_group).delete(groups::delete_device_group))
        .route("/device-groups/{id}/user-groups/{group}", put(groups::grant).delete(groups::withdraw))
        .route("/device-groups/{id}/user-groups/{group}/control-role", put(groups::set_control_role))
        .route("/control-roles", get(control_roles::list).post(control_roles::create))
        .route("/control-roles/{id}", patch(control_roles::update).delete(control_roles::remove))
        .route("/strategies", get(strategies::list).post(strategies::create))
        .route("/strategies/options", get(strategies::options))
        .route("/strategies/{id}", put(strategies::update).delete(strategies::remove))
        .route("/strategies/{id}/revisions", get(strategies::revisions))
        .route("/strategies/{id}/rollback", post(strategies::roll_back))
        .route("/users/{id}/strategy", get(strategies::of_user).put(strategies::assign_to_user))
        .route(
            "/device-groups/{id}/strategy",
            get(strategies::of_device_group).put(strategies::assign_to_device_group),
        )
        .route("/devices/{id}/ids", get(device_ids::list).post(device_ids::request))
        .route("/devices/{id}/ids/{rustdesk_id}", delete(device_ids::free))
        .route("/devices/{id}/strategy", get(strategies::of_device).put(strategies::assign_to_device))
        .route("/update-policy", get(updates::global).put(updates::set_global))
        .route("/device-groups/{id}/update-policy", get(updates::of_group).put(updates::set_for_group))
        .route("/devices/{id}/update-policy", get(updates::of_device).put(updates::set_for_device))
        .route("/updates/expected", get(updates::expected).put(updates::expect))
        .route("/updates/releases", get(releases::list).post(releases::import))
        .route("/updates/releases/{version}", patch(offers::change))
        .route("/updates/metadata", post(releases::refresh))
        .route("/updates/results", get(offers::results))
        .route("/updates/server", get(server_updates::status).post(server_updates::start))
        .route("/updates/server/check", post(server_updates::check))
        .route("/updates/server/history", get(server_updates::history))
        .route("/updates/server/recover", post(server_updates::recover))
        .route("/updates/server/window", get(maintenance::window).put(maintenance::set_window))
        .route("/devices/{id}/update", post(offers::start))
        .route("/updates/devices", get(updates::installed))
        .route("/updates/versions", get(updates::versions))
        .route("/updates/history", get(events::list::<updates::VersionRow>))
        .route("/updates/history.csv", get(events::file::<updates::VersionRow>))
        .route("/devices", get(devices::list))
        .route("/devices/{id}", patch(devices::update))
        .route("/address-books", get(shared_books::list).post(shared_books::create))
        .route("/address-books/{id}", patch(shared_books::update).delete(shared_books::remove))
        .route("/address-books/{id}/passwords", get(saved_passwords::list))
        .route(
            "/address-books/{id}/password",
            put(saved_passwords::set_for_book).delete(saved_passwords::remove_for_book),
        )
        .route("/saved-passwords", get(saved_passwords::settings).put(saved_passwords::set_settings))
        .route("/address-books/{id}/shares", get(shared_books::shares).put(shared_books::share))
        .route(
            "/address-books/{id}/shares/{share}",
            patch(shared_books::change_share).delete(shared_books::unshare),
        )
        .route("/tokens", get(api_tokens::list).post(api_tokens::create))
        .route("/tokens/{id}", delete(api_tokens::revoke))
        .route("/audit", get(audit::list))
        .route("/audit.csv", get(audit::file))
        .route("/connections", get(events::list::<connections::Row>))
        .route("/connections.csv", get(events::file::<connections::Row>))
        .route("/connections/{id}/note", put(notes::write))
        .route("/connections/{id}/disconnect", post(disconnects::order))
        .route("/log-retention", get(retention::show).put(retention::set))
        .route("/files", get(events::list::<events::FileRow>))
        .route("/files.csv", get(events::file::<events::FileRow>))
        .route("/alarms", get(events::list::<events::AlarmRow>))
        .route("/alarms.csv", get(events::file::<events::AlarmRow>));
    let client = Router::new()
        .route("/login-options", get(client::login_options))
        .route("/login", post(client::login))
        .route("/oidc/auth", post(openid::ask))
        .route("/oidc/auth-query", get(openid::poll))
        .route("/currentUser", post(client::current_user))
        .route("/logout", post(client::logout))
        .route("/users", get(client::users))
        .route("/peers", get(devices::peers))
        .route("/devices/deploy", post(enrollment::deploy))
        .route("/devices/cli", post(enrollment::assign))
        .route("/devices/challenge", post(device_proof::challenge))
        .route("/devices/update-check", post(offers::check))
        .route("/devices/update-file", post(offers::file))
        .route("/devices/update-result", post(offers::result))
        .route("/devices/pending", post(strategies::pending))
        .route("/devices/result", post(strategies::result))
        .route("/ab/settings", post(address_books::settings))
        .route("/ab/personal", post(address_books::personal))
        .route("/ab/shared/profiles", post(address_books::shared))
        .route("/ab/peers", post(address_books::peers))
        .route("/ab/peer/add/{guid}", post(address_books::add_peer))
        .route("/ab/peer/update/{guid}", put(address_books::update_peer))
        .route("/ab/peer/{guid}", delete(address_books::delete_peers))
        .route("/ab/tags/{guid}", post(address_books::tags))
        .route("/ab/tag/add/{guid}", post(address_books::add_tag))
        .route("/ab/tag/rename/{guid}", put(address_books::rename_tag))
        .route("/ab/tag/update/{guid}", put(address_books::update_tag))
        .route("/ab/tag/{guid}", delete(address_books::delete_tags))
        .route("/device-group/accessible", get(client::device_groups))
        .route("/sysinfo_ver", post(client::sysinfo_version))
        .route("/sysinfo", post(devices::sysinfo))
        .route("/heartbeat", post(devices::heartbeat))
        .route("/audit/{kind}", post(connections::report));
    Router::new()
        .nest("/admin/v1", admin)
        .nest("/api", client)
        .route("/internal/v1/admission", post(admission::admit))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(map_response(protect_response))
        .layer(from_fn(sessions::remember_client))
        .with_state(pool)
}

/// Sets the most entries that one address book may have.
pub fn limit_books(router: Router, entries: u32) -> Router {
    router.layer(Extension(address_books::EntryLimit(entries)))
}

/// Lets the service keep secrets that it must read again (ADR-0016).
pub fn keep_secrets(router: Router, keyring: Arc<vault::Keyring>) -> Router {
    router.layer(Extension(keyring))
}

/// Answers hbbs, which proves itself with this secret. Without it `/internal` does not exist.
pub fn accept_service(router: Router, secret: &str) -> anyhow::Result<Router> {
    anyhow::ensure!(
        secret.len() >= MIN_SECRET_BYTES,
        "the service secret needs at least {MIN_SECRET_BYTES} characters"
    );
    Ok(router.layer(Extension(admission::ServiceSecret(secrets::digest(secret)))))
}

/// Trusts this certificate for the mail server, besides those that the operating system trusts.
pub fn trust_mail_server(router: Router, pem: &str) -> anyhow::Result<Router> {
    Ok(router.layer(Extension(mail::Authority::from_pem(pem)?)))
}

/// Trusts only these certificates for identity providers, instead of those that the operating system trusts.
pub fn trust_providers(router: Router, pem: &str) -> anyhow::Result<Router> {
    Ok(router.layer(Extension(providers::Authority::from_pem(pem)?)))
}

/// Lets devices prove their key to the service at this address (ADR-0010). It must be the text that
/// the devices have configured. Without it no device can ask for updates.
pub fn accept_devices(router: Router, address: &str) -> anyhow::Result<Router> {
    let is_host = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | ':' | '[' | ']');
    anyhow::ensure!(
        address
            .strip_prefix("https://")
            .is_some_and(|host| !host.is_empty() && host.chars().all(is_host)),
        "the public address must be https:// and a host in lower case, without a path or final slash"
    );
    Ok(router.layer(Extension(device_proof::PublicAddress(address.to_owned()))))
}

/// Takes releases from this folder and checks them against this root of trust (ADR-0023).
pub fn keep_releases(router: Router, source: releases::Source) -> Router {
    router.layer(Extension(Arc::new(source)))
}

/// Lets administrators update the server with the helper behind this socket (ADR-0021).
pub fn ask_helper(router: Router, socket: std::path::PathBuf) -> Router {
    router.layer(Extension(Arc::new(server_updates::Host::new(socket))))
}

/// Uses the client address that a trusted proxy reports in the last X-Forwarded-For entry.
/// Without this every client behind the proxy shares one sign-in attempt limit.
pub fn behind_proxy(router: Router, proxy: IpAddr) -> Router {
    router.layer(map_request(move |request: Request| async move { forwarded(request, proxy) }))
}

fn forwarded(mut request: Request, proxy: IpAddr) -> Request {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|ConnectInfo(peer)| *peer);
    let reported = request.headers().get_all("x-forwarded-for").iter().next_back();
    let client = reported.and_then(|value| value.to_str().ok()?.rsplit(',').next()?.trim().parse::<IpAddr>().ok());
    if let (Some(peer), Some(client)) = (peer, client)
        && peer.ip().to_canonical() == proxy
    {
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(client, peer.port())));
    }
    request
}

async fn protect_response(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

async fn health(State(pool): State<PgPool>) -> Result<(StatusCode, Json<Value>), ApiError> {
    sqlx::query("SELECT 1").execute(&pool).await?;
    Ok((StatusCode::OK, Json(json!({ "status": "ok" }))))
}
