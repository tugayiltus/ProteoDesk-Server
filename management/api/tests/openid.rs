//! Sign-in through OpenID Connect providers (ADR-0018).

mod common;
#[path = "common/factor.rs"]
mod factor;
#[path = "common/keys.rs"]
mod keys;
#[path = "common/overlap.rs"]
mod overlap;
#[path = "common/provider.rs"]
mod provider;
#[path = "common/tls.rs"]
mod tls;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{Console, PASSWORD, Reply, add_user};
use factor::{client, code, forget_step, require, set_up};
use http_body_util::BodyExt;
use proteodesk_management::{accept_devices, accounts, trust_providers};
use provider::{Fault, Person, Provider, Session, parameters, person};
use serde_json::{Value, json};
use sqlx::PgPool;
use tls::authority;
use tower::ServiceExt;

const ADDRESS: &str = "https://desk.example.test";
const PAGE: &str = "/external/";
const NAME: &str = "Example ID";
const ADA: Person = person("subject-1", "Ada@example.com");
const PENDING: &str = "No authed oidc is found";
const DEVICE: &str = "123456789";
const UUID: &str = "dXVpZA==";

/// The global administrator of a service that trusts the certificate of the provider.
async fn root(pool: &PgPool) -> Console {
    let mut root = keys::root(pool).await;
    root.app = trust_providers(accept_devices(root.app, ADDRESS).unwrap(), authority()).unwrap();
    root
}

async fn add(root: &Console, settings: Value) -> String {
    let reply = root.post("/providers", settings).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}

/// A provider that creates accounts at the first sign-in, and its ID.
async fn ready(pool: &PgPool) -> (Console, Provider, String) {
    let root = root(pool).await;
    let provider = Provider::open().await;
    let id = add(&root, provider.settings(NAME)).await;
    (root, provider, id)
}

fn with(mut settings: Value, key: &str, value: impl Into<Value>) -> Value {
    settings[key] = value.into();
    settings
}

async fn change(root: &Console, id: &str, settings: Value) -> StatusCode {
    root.call(Method::PUT, &format!("/providers/{id}"), settings).await.status
}

/// A browser without any cookie.
fn browser(root: &Console) -> Console {
    Console {
        app: root.app.clone(),
        cookie: None,
        csrf: None,
    }
}

fn keep_cookie(browser: &mut Console, cookie: &str) {
    browser.cookie = Some(cookie.split(';').next().unwrap().to_owned());
}

/// Asks for a sign-in at the console and returns the address of the provider.
async fn start(browser: &mut Console, body: Value) -> String {
    let reply = browser.post("/oidc/start", body).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    keep_cookie(browser, &reply.cookie.unwrap());
    reply.body["url"].as_str().unwrap().to_owned()
}

/// Follows the redirect of the provider. Returns the problem that the page has to show, if there is one.
async fn come_back(browser: &mut Console, address: &str) -> Option<String> {
    let mut request = Request::get(address.strip_prefix(ADDRESS).unwrap());
    if let Some(cookie) = &browser.cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let response = browser.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let to = response.headers()[header::LOCATION].to_str().unwrap().to_owned();
    if let Some(cookie) = response.headers().get(header::SET_COOKIE) {
        keep_cookie(browser, cookie.to_str().unwrap());
    }
    assert!(response.into_body().collect().await.unwrap().to_bytes().is_empty());
    if to == PAGE {
        return None;
    }
    assert!(to.starts_with(&format!("{PAGE}?problem=")), "{to}");
    Some(parameters(&to)["problem"].clone())
}

/// Signs in at the provider for the console, up to the page of the service.
async fn arrive(root: &Console, provider: &Provider, person: &Person) -> (Console, Option<String>) {
    let mut browser = browser(root);
    let address = start(&mut browser, json!({ "provider": NAME })).await;
    let problem = come_back(&mut browser, &provider.sign_in(&address, person)).await;
    (browser, problem)
}

/// What the page shows and then confirms. It is null when nothing waits.
async fn shown(browser: &Console) -> Value {
    browser.get("/oidc/pending").await.body["flow"].clone()
}

async fn confirm_shown(browser: &Console, flow: &Value, code: Option<&str>) -> Reply {
    browser.post("/oidc/confirm", json!({ "flow": flow, "code": code })).await
}

/// Confirms what waits in this browser now.
async fn confirm(browser: &Console, code: Option<&str>) -> Reply {
    let flow = shown(browser).await;
    confirm_shown(browser, &json!(flow.as_str().unwrap_or_default()), code).await
}

/// The console after the confirmation.
fn opened(browser: &Console, reply: Reply) -> Console {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let mut console = browser.clone();
    keep_cookie(&mut console, &reply.cookie.unwrap());
    console.csrf = Some(reply.body["csrf_token"].as_str().unwrap().to_owned());
    console
}

/// Signs in to the console without a second factor.
async fn enter(root: &Console, provider: &Provider, person: &Person) -> Console {
    let (browser, problem) = arrive(root, provider, person).await;
    assert_eq!(problem, None);
    let reply = confirm(&browser, None).await;
    opened(&browser, reply)
}

async fn username(browser: &Console) -> Value {
    browser.get("/session").await.body["user"]["username"].clone()
}

/// Asks for a sign-in of the stock client and returns its code and the address of the provider.
async fn ask(root: &Console, id: &str) -> (String, String) {
    let body = json!({ "op": NAME, "id": id, "uuid": UUID, "apiDomain": ADDRESS,
                       "deviceInfo": { "os": "Linux", "type": "client", "name": "ada-laptop" } });
    let (status, body) = client(root, "oidc/auth", None, body).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    (body["code"].as_str().unwrap().to_owned(), body["url"].as_str().unwrap().to_owned())
}

async fn poll(root: &Console, code: &str, id: &str, uuid: &str) -> Value {
    let request = Request::get(format!("/api/oidc/auth-query?code={code}&id={id}&uuid={}", uuid.replace('=', "%3D")));
    let response = root.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

/// Issues an invitation that binds the account to the provider.
async fn invite(root: &Console, user: &str, provider: &str) -> Reply {
    root.post(&format!("/users/{user}/provider"), json!({ "provider_id": provider })).await
}

/// Accepts an invitation at the provider, up to the page of the service.
async fn accept(root: &Console, provider: &Provider, invitation: &Value, person: &Person) -> (Console, Option<String>) {
    let mut browser = browser(root);
    let address = start(&mut browser, json!({ "invite": invitation })).await;
    let problem = come_back(&mut browser, &provider.sign_in(&address, person)).await;
    (browser, problem)
}

async fn count(pool: &PgPool, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(pool).await.unwrap()
}

async fn hours_left(pool: &PgPool, kind: &str) -> f64 {
    sqlx::query_scalar("SELECT (extract(epoch FROM expires_at - now()) / 3600)::float8 FROM sessions WHERE kind = $1 ORDER BY created_at DESC LIMIT 1")
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn only_global_administrators_manage_providers(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    add_user(&root, "someone").await;
    let someone = browser(&root).signed_in("someone", PASSWORD).await;
    assert_eq!(someone.get("/providers").await.status, StatusCode::FORBIDDEN);
    assert_eq!(someone.post("/providers", provider.settings("Another")).await.status, StatusCode::FORBIDDEN);
    assert_eq!(change(&someone, &id, provider.settings(NAME)).await, StatusCode::FORBIDDEN);
    let path = format!("/providers/{id}");
    assert_eq!(someone.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::FORBIDDEN);
    let user = add_user(&root, "another").await;
    assert_eq!(invite(&someone, &user, &id).await.status, StatusCode::FORBIDDEN);

    let list = root.get("/providers").await.body;
    assert_eq!(list["callback"], format!("{ADDRESS}/admin/v1/oidc/callback"));
    assert_eq!(list["items"][0]["name"], NAME);
    let audit: String = sqlx::query_scalar("SELECT string_agg(changes::text, ' ') FROM audit_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(audit.contains(&provider.issuer));
    assert!(!list.to_string().contains(provider::SECRET) && !audit.contains(provider::SECRET));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit_events WHERE action = 'provider.create'").await, 1);
}

#[sqlx::test]
async fn settings_that_are_not_safe_are_refused(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let other = Provider::open().await;
    let good = other.settings("Other");
    let mut without_secret = good.clone();
    without_secret.as_object_mut().unwrap().remove("secret");
    let plain = other.issuer.replace("https", "http");
    for (bad, status) in [
        (without_secret, StatusCode::BAD_REQUEST),
        (with(good.clone(), "issuer", plain), StatusCode::BAD_REQUEST),
        (
            with(good.clone(), "issuer", "https://login.microsoftonline.com/common/v2.0"),
            StatusCode::BAD_REQUEST,
        ),
        (
            with(good.clone(), "issuer", "https://login.microsoftonline.com/Organizations/v2.0"),
            StatusCode::BAD_REQUEST,
        ),
        (with(good.clone(), "issuer", format!("{}?a=b", other.issuer)), StatusCode::BAD_REQUEST),
        (with(good.clone(), "name", "a/b"), StatusCode::BAD_REQUEST),
        (with(good.clone(), "client_id", ""), StatusCode::BAD_REQUEST),
        (with(good.clone(), "name", NAME.to_uppercase()), StatusCode::CONFLICT),
        (with(good.clone(), "issuer", provider.issuer.clone()), StatusCode::CONFLICT),
        (with(good.clone(), "issuer", "https://localhost:1/realm"), StatusCode::SERVICE_UNAVAILABLE),
        // The provider there calls itself something else.
        (
            with(good.clone(), "issuer", other.issuer.replace("localhost", "LOCALHOST")),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let reply = root.post("/providers", bad.clone()).await;
        assert_eq!(reply.status, status, "{bad} {}", reply.body);
    }
    // The accounts belong to the issuer, so another one is another provider.
    assert_eq!(
        change(&root, &id, with(provider.settings(NAME), "issuer", other.issuer.clone())).await,
        StatusCode::CONFLICT
    );
    // Without a new secret the old one stays.
    let mut same = provider.settings(NAME);
    same.as_object_mut().unwrap().remove("secret");
    assert_eq!(change(&root, &id, same).await, StatusCode::NO_CONTENT);
    enter(&root, &provider, &ADA).await;
}

/// The page and the stock client open the address, so it must not start anything but a website.
#[sqlx::test]
async fn a_provider_cannot_send_people_to_a_program(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    provider.fail(Some(Fault::Page));
    let reply = browser(&root).post("/oidc/start", json!({ "provider": NAME })).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{}", reply.body);
}

#[sqlx::test]
async fn a_certificate_that_is_not_trusted_ends_the_request(pool: PgPool) {
    let root = keys::root(&pool).await;
    let provider = Provider::open().await;
    let app = accept_devices(root.app.clone(), ADDRESS).unwrap();
    let root = Console { app, ..root };
    assert_eq!(root.post("/providers", provider.settings(NAME)).await.status, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn the_first_sign_in_creates_an_ordinary_account(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    assert_eq!(browser(&root).get("/oidc").await.body, json!([NAME]));
    let ada = enter(&root, &provider, &ADA).await;
    let session = ada.get("/session").await.body;
    assert_eq!(session["user"]["username"], "ada@example.com");
    assert_eq!(session["user"]["display_name"], "Someone from outside");
    assert_eq!((&session["user"]["is_admin"], &session["user"]["external"]), (&json!(false), &json!(true)));
    assert_eq!(session["user"]["invited"], false);
    assert_eq!(ada.get("/me").await.body["email"], Value::Null, "an address of the provider is not verified");
    assert!((11.9..=12.0).contains(&hours_left(&pool, "console").await));

    // The provider renamed the person. The subject counts.
    let again = enter(&root, &provider, &person(ADA.subject, "ada.byron@example.com")).await;
    assert_eq!(username(&again).await, "ada@example.com");
    assert_eq!(count(&pool, "SELECT count(*) FROM users").await, 2);
}

#[sqlx::test]
async fn an_invited_only_provider_refuses_strangers(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    assert_eq!(
        change(&root, &id, with(provider.settings(NAME), "sign_up", false)).await,
        StatusCode::NO_CONTENT
    );
    let (browser, problem) = arrive(&root, &provider, &ADA).await;
    assert_eq!(problem.as_deref(), Some("not-invited"));
    assert_eq!(confirm(&browser, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&pool, "SELECT count(*) FROM users").await, 1);
}

#[sqlx::test]
async fn a_taken_name_is_refused_and_reported(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    for (person, problem) in [
        (person("subject-9", "ROOT"), "name-taken"),
        (person("subject-9", "no spaces allowed"), "name-unusable"),
        (Person { username: None, ..ADA }, "name-unusable"),
    ] {
        assert_eq!(arrive(&root, &provider, &person).await.1.as_deref(), Some(problem));
    }
    let reported = "SELECT count(*) FROM audit_events WHERE action = 'session.refused' AND target = 'root' AND changes->>'reason' = 'name taken'";
    assert_eq!(count(&pool, reported).await, 1);
    assert_eq!(username(&root).await, "root");
}

#[sqlx::test]
async fn faulty_answers_open_nothing(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    for fault in [
        Fault::Issuer,
        Fault::Audience,
        Fault::SecondAudience,
        Fault::Nonce,
        Fault::Signature,
        Fault::Unsigned,
        Fault::Expired,
        Fault::NoToken,
        Fault::Redirect,
    ] {
        provider.fail(Some(fault));
        let (browser, problem) = arrive(&root, &provider, &ADA).await;
        assert_eq!(problem.as_deref(), Some("invalid"), "{fault:?}");
        assert_eq!(confirm(&browser, None).await.status, StatusCode::UNAUTHORIZED, "{fault:?}");
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM users").await, 1);
    provider.fail(None);
    enter(&root, &provider, &ADA).await;
}

#[sqlx::test]
async fn the_way_back_works_once_and_only_in_the_same_browser(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let mut first = browser(&root);
    let address = start(&mut first, json!({ "provider": NAME })).await;
    let back = provider.sign_in(&address, &ADA);
    let mut stranger = browser(&root);
    assert_eq!(come_back(&mut stranger, &back).await.as_deref(), Some("expired"));

    let address = start(&mut first, json!({ "provider": NAME })).await;
    let back = provider.sign_in(&address, &ADA);
    let mut copy = first.clone();
    assert_eq!(come_back(&mut first, &back).await, None);
    assert_eq!(come_back(&mut copy, &back).await.as_deref(), Some("expired"));
    // A second return in the same browser, such as a reload, does not end the sign-in that waits.
    assert_eq!(come_back(&mut first.clone(), &back).await.as_deref(), Some("expired"));
    let unknown = format!("{ADDRESS}/admin/v1/oidc/callback?code=code-0&state=unknown");
    assert_eq!(come_back(&mut copy, &unknown).await.as_deref(), Some("expired"));
    // The provider reports that the person gave up.
    let address = start(&mut copy, json!({ "provider": NAME })).await;
    let gave_up = format!("{ADDRESS}/admin/v1/oidc/callback?error=access_denied&state={}", parameters(&address)["state"]);
    assert_eq!(come_back(&mut copy, &gave_up).await.as_deref(), Some("refused"));

    let flow = shown(&first).await;
    assert_eq!(confirm_shown(&first, &flow, None).await.status, StatusCode::OK);
    assert_eq!(confirm_shown(&first, &flow, None).await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn a_sign_in_ends_after_five_minutes(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let mut late = browser(&root);
    let address = start(&mut late, json!({ "provider": NAME })).await;
    let (waiting, problem) = arrive(&root, &provider, &ADA).await;
    assert_eq!(problem, None);
    let flow = shown(&waiting).await;
    let (code, _) = ask(&root, DEVICE).await;
    let longest = "SELECT round(extract(epoch FROM max(expires_at) - now()) / 60)::bigint FROM sign_in_flows";
    assert_eq!(count(&pool, longest).await, 5);
    sqlx::query("UPDATE sign_in_flows SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(come_back(&mut late, &provider.sign_in(&address, &ADA)).await.as_deref(), Some("expired"));
    assert_eq!(waiting.get("/oidc/pending").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(confirm_shown(&waiting, &flow, None).await.status, StatusCode::UNAUTHORIZED);
    let answer = poll(&root, &code, DEVICE, UUID).await;
    assert!(!answer["error"].as_str().unwrap().contains(PENDING), "{answer}");
}

#[sqlx::test]
async fn the_client_waits_for_a_confirmation(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let options = Request::get("/api/login-options").body(Body::empty()).unwrap();
    let options = root.app.clone().oneshot(options).await.unwrap().into_body().collect().await.unwrap().to_bytes();
    assert_eq!(serde_json::from_slice::<Value>(&options).unwrap(), json!([format!("oidc/{NAME}")]));

    let (code, address) = ask(&root, DEVICE).await;
    assert_eq!(poll(&root, &code, DEVICE, UUID).await["error"], PENDING);
    let mut browser = browser(&root);
    assert_eq!(come_back(&mut browser, &provider.sign_in(&address, &ADA)).await, None);
    assert_eq!(poll(&root, &code, DEVICE, UUID).await["error"], PENDING, "nobody has confirmed yet");
    let page = browser.get("/oidc/pending").await.body;
    assert_eq!(page["username"], "ada@example.com");
    assert_eq!(page["provider"], NAME);
    assert_eq!(page["device"], json!({ "id": DEVICE, "name": "ada-laptop", "address": "192.0.2.1" }));

    let reply = confirm(&browser, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(!reply.body.to_string().contains("token"), "the browser gets no session");
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions WHERE kind = 'client'").await, 0);

    // Someone who saw the code has another device.
    for (id, uuid) in [("987654321", UUID), (DEVICE, "b3RoZXI=")] {
        let answer = poll(&root, &code, id, uuid).await;
        assert!(answer["access_token"].is_null() && answer["error"] != PENDING, "{answer}");
    }
    let answer = poll(&root, &code, DEVICE, UUID).await;
    assert_eq!((&answer["type"], &answer["user"]["name"]), (&json!("access_token"), &json!("ada@example.com")));
    assert!(answer["user"]["info"].is_object(), "the client needs it");
    let token = answer["access_token"].as_str().unwrap();
    assert_eq!(client(&root, "currentUser", Some(token), json!({})).await.0, StatusCode::OK);
    assert!((11.9..=12.0).contains(&hours_left(&pool, "client").await));
    assert_eq!(count(&pool, "SELECT count(*) FROM devices WHERE rustdesk_id = '123456789'").await, 1);
    let again = poll(&root, &code, DEVICE, UUID).await;
    assert!(again["access_token"].is_null() && again["error"] != PENDING, "{again}");
}

#[sqlx::test]
async fn a_cancelled_sign_in_stops_the_client(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let (code, address) = ask(&root, DEVICE).await;
    let mut browser = browser(&root);
    assert_eq!(come_back(&mut browser, &provider.sign_in(&address, &ADA)).await, None);
    let flow = shown(&browser).await;
    let cancelled = browser.call(Method::DELETE, "/oidc/pending", Value::Null).await;
    assert_eq!(cancelled.status, StatusCode::NO_CONTENT);
    assert_eq!(confirm_shown(&browser, &flow, None).await.status, StatusCode::UNAUTHORIZED);
    let answer = poll(&root, &code, DEVICE, UUID).await;
    assert!(answer["access_token"].is_null() && answer["error"] != PENDING, "{answer}");
}

#[sqlx::test]
async fn too_many_open_sign_ins_are_refused(pool: PgPool) {
    const PARALLEL: usize = 8;
    let (root, provider, _) = ready(&pool).await;
    ask(&root, DEVICE).await;
    sqlx::query(
        "INSERT INTO sign_in_flows (state_hash, provider_id, kind, network, nonce, verifier, expires_at) \
         SELECT int4send(n), provider_id, 'console', network, '', '', expires_at FROM sign_in_flows, generate_series(1, 98) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    // One place is left. All of them ask before the provider has answered any of them.
    provider.fail(Some(Fault::Slow));
    let mut starts = tokio::task::JoinSet::new();
    for _ in 0..PARALLEL {
        let browser = browser(&root);
        starts.spawn(async move { browser.post("/oidc/start", json!({ "provider": NAME })).await.status });
    }
    let answers = starts.join_all().await;
    let refused = answers.iter().filter(|status| **status == StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.count(), PARALLEL - 1, "{answers:?}");
}

#[sqlx::test]
async fn a_start_counts_the_ones_before_it(pool: PgPool) {
    let (root, _provider, _) = ready(&pool).await;
    ask(&root, DEVICE).await;
    let mut others = pool.begin().await.unwrap();
    for query in [
        "SELECT pg_advisory_xact_lock(hashtextextended('sign_in_flows ' || network, 0)) FROM sign_in_flows",
        "INSERT INTO sign_in_flows (state_hash, provider_id, kind, network, nonce, verifier, expires_at) \
         SELECT int4send(n), provider_id, 'console', network, '', '', expires_at FROM sign_in_flows, generate_series(1, 99) n",
    ] {
        sqlx::query(query).execute(&mut *others).await.unwrap();
    }
    let browser = browser(&root);
    let start = browser.post("/oidc/start", json!({ "provider": NAME }));
    assert_eq!(overlap::after(&pool, others, start).await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn an_unreachable_provider_does_not_free_the_places(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    provider.fail(Some(Fault::Page));
    let reply = browser(&root).post("/oidc/start", json!({ "provider": NAME })).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{}", reply.body);
    assert_eq!(count(&pool, "SELECT count(*) FROM sign_in_flows").await, 1);
}

/// Another tab can bring back another sign-in while the page is open.
#[sqlx::test]
async fn only_the_sign_in_on_the_page_is_confirmed(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let mut browser = browser(&root);
    let (own, address) = ask(&root, DEVICE).await;
    assert_eq!(come_back(&mut browser, &provider.sign_in(&address, &ADA)).await, None);
    let on_the_page = shown(&browser).await;
    let (other, address) = ask(&root, "987654321").await;
    assert_eq!(come_back(&mut browser, &provider.sign_in(&address, &ADA)).await, None);

    assert_eq!(confirm_shown(&browser, &on_the_page, None).await.status, StatusCode::UNAUTHORIZED);
    assert!(browser.post("/oidc/confirm", json!({})).await.status.is_client_error());
    assert_eq!(poll(&root, &other, "987654321", UUID).await["error"], PENDING);
    assert_eq!(poll(&root, &own, DEVICE, UUID).await["error"], PENDING);
    assert_eq!(confirm(&browser, None).await.status, StatusCode::OK);
    assert!(poll(&root, &other, "987654321", UUID).await["access_token"].is_string());
}

#[sqlx::test]
async fn an_invitation_binds_an_account_and_removes_its_password(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let user = add_user(&root, "ada").await;
    let before = browser(&root).signed_in("ada", PASSWORD).await;
    let reply = invite(&root, &user, &id).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let invitation = &reply.body["invite_code"];
    assert_eq!(username(&before).await, "ada", "nothing changes before the invitation is used");
    let found = browser(&root).post("/invites/look", json!({ "code": invitation })).await;
    assert_eq!(found.body, json!({ "provider": NAME, "directory": false }));
    let with_password = json!({ "code": invitation, "password": "another synthetic password" });
    assert_eq!(browser(&root).post("/invites/accept", with_password).await.status, StatusCode::FORBIDDEN);

    let (browser_of_ada, problem) = accept(&root, &provider, invitation, &ADA).await;
    assert_eq!(problem, None);
    assert_eq!(browser_of_ada.get("/oidc/pending").await.body["username"], "ada");
    let reply = confirm(&browser_of_ada, None).await;
    let ada = opened(&browser_of_ada, reply);
    assert_eq!(username(&ada).await, "ada");
    assert_eq!(before.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(root.sign_in("ada", PASSWORD).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(username(&enter(&root, &provider, &ADA).await).await, "ada");

    // The code is used up, and a password invitation does not bring the password back.
    let reused = browser(&root).post("/oidc/start", json!({ "invite": invitation })).await;
    assert_eq!(reused.status, StatusCode::FORBIDDEN);
    assert_eq!(root.post(&format!("/users/{user}/invite"), Value::Null).await.status, StatusCode::CONFLICT);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit_events WHERE action = 'user.bind'").await, 1);

    // One person at the provider has one account.
    let second = add_user(&root, "second").await;
    let reply = invite(&root, &second, &id).await;
    let (_, problem) = accept(&root, &provider, &reply.body["invite_code"], &ADA).await;
    assert_eq!(problem.as_deref(), Some("other-account"));
    assert_eq!(root.sign_in("second", PASSWORD).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn an_invitation_to_a_provider_never_sets_a_password(pool: PgPool) {
    let (root, _, id) = ready(&pool).await;
    // This account never had a password, so only the invitation itself can refuse one.
    let user = root.post("/users", json!({ "username": "ada" })).await.body["id"].as_str().unwrap().to_owned();
    let code = invite(&root, &user, &id).await.body["invite_code"].clone();
    let with_password = json!({ "code": code, "password": PASSWORD });
    assert_eq!(browser(&root).post("/invites/accept", with_password).await.status, StatusCode::FORBIDDEN);
    assert_eq!(root.sign_in("ada", PASSWORD).await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn a_withdrawn_invitation_does_not_bind(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let user = add_user(&root, "ada").await;
    let reply = invite(&root, &user, &id).await;
    let (waiting, problem) = accept(&root, &provider, &reply.body["invite_code"], &ADA).await;
    assert_eq!(problem, None);
    // A new invitation replaces the first one while its sign-in waits for the confirmation.
    assert_eq!(invite(&root, &user, &id).await.status, StatusCode::OK);
    assert_eq!(confirm(&waiting, None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(root.sign_in("ada", PASSWORD).await.status, StatusCode::OK);
}

/// Whoever is signed out everywhere must not come back through a sign-in that was already confirmed.
#[sqlx::test]
async fn a_change_of_the_account_ends_its_open_sign_ins(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let (code, address) = ask(&root, DEVICE).await;
    let mut ada = browser(&root);
    assert_eq!(come_back(&mut ada, &provider.sign_in(&address, &ADA)).await, None);
    assert_eq!(confirm(&ada, None).await.status, StatusCode::OK);
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE provider_id IS NOT NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    for disabled in [true, false] {
        let reply = root.call(Method::PATCH, &format!("/users/{id}"), json!({ "disabled": disabled })).await;
        assert!(reply.status.is_success(), "{}", reply.body);
    }
    let answer = poll(&root, &code, DEVICE, UUID).await;
    assert_eq!(answer.get("access_token"), None);
    assert!(!answer["error"].as_str().unwrap().contains(PENDING), "{answer}");
}

#[sqlx::test]
async fn an_older_password_invitation_does_not_open_a_bound_account(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let created = root.post("/users", json!({ "username": "ada" })).await.body;
    let user = created["id"].as_str().unwrap();
    let reply = invite(&root, user, &id).await;
    let accept_password = async |code: &Value| {
        browser(&root)
            .post("/invites/accept", json!({ "code": code, "password": PASSWORD }))
            .await
            .status
    };
    assert_eq!(accept_password(&created["invite_code"]).await, StatusCode::FORBIDDEN);
    let (browser_of_ada, _) = accept(&root, &provider, &reply.body["invite_code"], &ADA).await;
    assert_eq!(confirm(&browser_of_ada, None).await.status, StatusCode::OK);
    sqlx::query("UPDATE one_time_codes SET used_at = NULL, provider_id = NULL")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(accept_password(&reply.body["invite_code"]).await, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn the_last_local_administrator_keeps_the_password(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let own = root.get("/me").await.body["id"].as_str().unwrap().to_owned();
    // An administrator who never chose a password cannot help either.
    root.post("/users", json!({ "username": "invited", "is_admin": true })).await;
    assert_eq!(invite(&root, &own, &id).await.status, StatusCode::CONFLICT);

    let second = root
        .post("/users", json!({ "username": "second", "password": PASSWORD, "is_admin": true }))
        .await
        .body;
    let second = second["id"].as_str().unwrap();
    let reply = invite(&root, second, &id).await;
    let (browser_of_second, _) = accept(&root, &provider, &reply.body["invite_code"], &ADA).await;
    let reply = confirm(&browser_of_second, None).await;
    let external = opened(&browser_of_second, reply);
    let disable = external.call(Method::PATCH, &format!("/users/{own}"), json!({ "disabled": true })).await;
    assert_eq!(disable.status, StatusCode::CONFLICT, "{}", disable.body);

    // Both had an invitation. Whoever comes second is refused.
    let third = root
        .post("/users", json!({ "username": "third", "password": PASSWORD, "is_admin": true }))
        .await
        .body;
    let reply = invite(&root, third["id"].as_str().unwrap(), &id).await;
    sqlx::query("UPDATE users SET disabled_at = now() WHERE username = 'root'")
        .execute(&pool)
        .await
        .unwrap();
    let (browser_of_third, _) = accept(&root, &provider, &reply.body["invite_code"], &person("subject-3", "third")).await;
    assert_eq!(confirm(&browser_of_third, None).await.status, StatusCode::CONFLICT);
    assert_eq!(root.sign_in("third", PASSWORD).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn a_recovered_administrator_is_local_again(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let second = root
        .post("/users", json!({ "username": "second", "password": PASSWORD, "is_admin": true }))
        .await
        .body;
    let reply = invite(&root, second["id"].as_str().unwrap(), &id).await;
    let (browser_of_second, _) = accept(&root, &provider, &reply.body["invite_code"], &ADA).await;
    let reply = confirm(&browser_of_second, None).await;
    let external = opened(&browser_of_second, reply);
    let code = accounts::issue_recovery_code(&pool, "second").await.unwrap();
    let reply = browser(&root).post("/invites/accept", json!({ "code": code, "password": PASSWORD })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
    assert_eq!(external.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(root.sign_in("second", PASSWORD).await.status, StatusCode::OK);
    assert_eq!(arrive(&root, &provider, &person(ADA.subject, "second")).await.1.as_deref(), Some("name-taken"));
}

#[sqlx::test]
async fn the_second_factor_of_the_account_is_asked(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    // Even a provider that checks a second factor does not replace the one that the person set up.
    assert_eq!(
        change(&root, &id, with(provider.settings(NAME), "checks_factor", true)).await,
        StatusCode::NO_CONTENT
    );
    let ada = enter(&root, &provider, &ADA).await;
    let (key, _) = set_up(&pool, &ada).await;

    let (browser_of_ada, _) = arrive(&root, &provider, &ADA).await;
    assert_eq!(browser_of_ada.get("/oidc/pending").await.body["by"], "app");
    assert_eq!(confirm(&browser_of_ada, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(confirm(&browser_of_ada, Some("000000x")).await.status, StatusCode::UNAUTHORIZED);
    // The step belongs to the confirmation. It opens nothing where a password was the first step.
    let reference = browser_of_ada.cookie.as_ref().unwrap().split_once('=').unwrap().1;
    let console_step = json!({ "reference": reference, "code": code(&key, 0) });
    assert_eq!(browser(&root).post("/session/code", console_step).await.status, StatusCode::UNAUTHORIZED);
    let client_step = json!({ "username": "ada@example.com", "id": DEVICE, "uuid": UUID, "type": "email_code",
                              "verificationCode": code(&key, 0), "tfaCode": code(&key, 0), "secret": reference });
    assert_eq!(client(&root, "login", None, client_step).await.0, StatusCode::UNAUTHORIZED);
    let reply = confirm(&browser_of_ada, Some(&code(&key, 0))).await;
    assert_eq!(username(&opened(&browser_of_ada, reply)).await, "ada@example.com");

    forget_step(&pool).await;
    let (waiting, address) = ask(&root, DEVICE).await;
    let mut browser_of_ada = browser(&root);
    assert_eq!(come_back(&mut browser_of_ada, &provider.sign_in(&address, &ADA)).await, None);
    assert_eq!(confirm(&browser_of_ada, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(poll(&root, &waiting, DEVICE, UUID).await["error"], PENDING);
    assert_eq!(confirm(&browser_of_ada, Some(&code(&key, 0))).await.status, StatusCode::OK);
    assert!(poll(&root, &waiting, DEVICE, UUID).await["access_token"].is_string());
}

#[sqlx::test]
async fn a_required_second_factor_also_counts_for_external_accounts(pool: PgPool) {
    const CHECKED: &str = "SELECT count(*) FROM sessions s JOIN users u ON u.id = s.user_id WHERE u.provider_id IS NOT NULL AND s.second_factor";
    let (root, provider, id) = ready(&pool).await;
    set_up(&pool, &root).await;
    assert_eq!(require(&root, "everyone").await, StatusCode::NO_CONTENT);
    let (_, address) = ask(&root, DEVICE).await;
    let mut browser_of_ada = browser(&root);
    assert_eq!(come_back(&mut browser_of_ada, &provider.sign_in(&address, &ADA)).await, None);
    let refused = confirm(&browser_of_ada, None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    // The console opens, so that the person can set one up.
    assert_eq!(enter(&root, &provider, &ADA).await.get("/me").await.body["required"], true);
    assert_eq!(count(&pool, CHECKED).await, 0);

    assert_eq!(
        change(&root, &id, with(provider.settings(NAME), "checks_factor", true)).await,
        StatusCode::NO_CONTENT
    );
    let (waiting, address) = ask(&root, DEVICE).await;
    assert_eq!(come_back(&mut browser_of_ada, &provider.sign_in(&address, &ADA)).await, None);
    assert_eq!(confirm(&browser_of_ada, None).await.status, StatusCode::OK);
    let token = poll(&root, &waiting, DEVICE, UUID).await["access_token"].as_str().unwrap().to_owned();
    assert_eq!(client(&root, "currentUser", Some(&token), json!({})).await.0, StatusCode::OK);
    enter(&root, &provider, &ADA).await;
    assert_eq!(count(&pool, CHECKED).await, 2);
}

#[sqlx::test]
async fn an_account_without_password_changes_its_factor_only_after_a_new_sign_in(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let ada = enter(&root, &provider, &ADA).await;
    let older = "UPDATE sessions SET authenticated_at = authenticated_at - interval '11 minutes'";
    let asked = async |console: &Console| console.post("/me/second-factor", json!({ "password": "" })).await.status;
    sqlx::query(older).execute(&pool).await.unwrap();
    assert_eq!(asked(&ada).await, StatusCode::FORBIDDEN);
    // The provider opens a new session for whoever has the browser, without a new sign-in.
    for session in [Session::HourAgo, Session::Unknown] {
        provider.remember(session);
        assert_eq!(asked(&enter(&root, &provider, &ADA).await).await, StatusCode::FORBIDDEN);
    }
    provider.remember(Session::InAnHour);
    let ahead = enter(&root, &provider, &ADA).await;
    sqlx::query(older).execute(&pool).await.unwrap();
    assert_eq!(asked(&ahead).await, StatusCode::FORBIDDEN);

    provider.remember(Session::HourAgo);
    assert_eq!(ada.get("/me").await.body["provider"], NAME);
    let mut browser_of_ada = browser(&root);
    let address = start(&mut browser_of_ada, json!({ "fresh": NAME })).await;
    assert_eq!(come_back(&mut browser_of_ada, &provider.sign_in(&address, &ADA)).await, None);
    let reply = confirm(&browser_of_ada, None).await;
    set_up(&pool, &opened(&browser_of_ada, reply)).await;
}

#[sqlx::test]
async fn groups_of_the_provider_manage_only_the_mapped_groups(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let mut groups = Vec::new();
    for name in ["Support", "Sales", "By hand"] {
        groups.push(root.post("/user-groups", json!({ "name": name })).await.body["id"].clone());
    }
    let mapping = json!([{ "name": "it-support", "user_group_id": groups[0] }, { "name": "helpers", "user_group_id": groups[0] },
                         { "name": "sales", "user_group_id": groups[1] }]);
    let mapped = with(provider.settings(NAME), "groups", mapping.clone());
    assert_eq!(change(&root, &id, mapped).await, StatusCode::NO_CONTENT);
    assert_eq!(root.get("/providers").await.body["items"][0]["groups"].as_array().unwrap().len(), 3);
    let unknown = json!([{ "name": "x", "user_group_id": id }]);
    assert_eq!(
        change(&root, &id, with(provider.settings(NAME), "groups", unknown)).await,
        StatusCode::BAD_REQUEST
    );

    let members = async || -> Vec<String> {
        sqlx::query_scalar(
            "SELECT g.name FROM user_group_members m JOIN user_groups g ON g.id = m.user_group_id \
             JOIN users u ON u.id = m.user_id WHERE u.username = 'ada@example.com' ORDER BY g.name",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let ada = |groups| Person { groups, ..ADA };
    let console = enter(&root, &provider, &ada(&["helpers", "sales", "administrators"])).await;
    assert_eq!(members().await, ["Sales", "Support"]);
    let user = console.get("/me").await.body["id"].as_str().unwrap().to_owned();
    let path = format!("/user-groups/{}/members/{user}", groups[2].as_str().unwrap());
    assert_eq!(root.call(Method::PUT, &path, Value::Null).await.status, StatusCode::NO_CONTENT);
    enter(&root, &provider, &ada(&["it-support"])).await;
    assert_eq!(members().await, ["By hand", "Support"]);
    let session = enter(&root, &provider, &ADA).await.get("/session").await.body;
    assert_eq!(members().await, ["By hand"]);
    assert_eq!((&session["administrator"], &session["rights"]), (&json!(false), &json!([])));
}

#[sqlx::test]
async fn a_disabled_account_stays_out(pool: PgPool) {
    let (root, provider, _) = ready(&pool).await;
    let ada = enter(&root, &provider, &ADA).await;
    let user = ada.get("/me").await.body["id"].as_str().unwrap().to_owned();
    let (code, address) = ask(&root, DEVICE).await;
    let mut browser_of_ada = browser(&root);
    assert_eq!(come_back(&mut browser_of_ada, &provider.sign_in(&address, &ADA)).await, None);
    assert_eq!(confirm(&browser_of_ada, None).await.status, StatusCode::OK);
    let disable = root.call(Method::PATCH, &format!("/users/{user}"), json!({ "disabled": true })).await;
    assert_eq!(disable.status, StatusCode::OK);
    assert!(poll(&root, &code, DEVICE, UUID).await["access_token"].is_null());
    assert_eq!(arrive(&root, &provider, &ADA).await.1.as_deref(), Some("disabled"));
}

#[sqlx::test]
async fn a_removed_provider_ends_its_sessions(pool: PgPool) {
    let (root, provider, id) = ready(&pool).await;
    let ada = enter(&root, &provider, &ADA).await;
    let (waiting, _) = arrive(&root, &provider, &ADA).await;
    let flow = shown(&waiting).await;
    let user = ada.get("/me").await.body["id"].as_str().unwrap().to_owned();
    let removed = root.call(Method::DELETE, &format!("/providers/{id}"), Value::Null).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
    assert_eq!(ada.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(confirm_shown(&waiting, &flow, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(browser(&root).get("/oidc").await.body, json!([]));
    assert_eq!(count(&pool, "SELECT count(*) FROM sealed_secrets WHERE kind = 'oidc'").await, 0);
    let gone = browser(&root).post("/oidc/start", json!({ "provider": NAME })).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);

    // The account stays without a way in, until an administrator invites it.
    let reply = root.post(&format!("/users/{user}/invite"), Value::Null).await;
    let accepted = json!({ "code": reply.body["invite_code"], "password": PASSWORD });
    assert_eq!(browser(&root).post("/invites/accept", accepted).await.status, StatusCode::NO_CONTENT);
    assert_eq!(root.sign_in("ada@example.com", PASSWORD).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn a_provider_that_is_down_stops_only_its_own_accounts(pool: PgPool) {
    let (root, _, _) = ready(&pool).await;
    let issuer = "UPDATE identity_providers SET issuer = 'https://localhost:1/realm'";
    sqlx::query(issuer).execute(&pool).await.unwrap();
    let reply = browser(&root).post("/oidc/start", json!({ "provider": NAME })).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(root.sign_in("root", PASSWORD).await.status, StatusCode::OK);
}
