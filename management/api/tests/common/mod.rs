use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use proteodesk_management::{accounts, router};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

pub const PASSWORD: &str = "synthetic password 1";

pub struct Reply {
    pub status: StatusCode,
    pub cookie: Option<String>,
    pub body: Value,
}

/// A console browser: keeps its cookie and CSRF token.
#[derive(Clone)]
pub struct Console {
    pub app: Router,
    pub cookie: Option<String>,
    pub csrf: Option<String>,
}

impl Console {
    pub fn new(pool: &PgPool) -> Self {
        let app = router(pool.clone()).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
        Self { app, cookie: None, csrf: None }
    }

    pub async fn call(&self, method: Method, path: &str, body: Value) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/admin/v1{path}"))
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        if let Some(csrf) = &self.csrf {
            request = request.header("x-csrf-token", csrf);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let cookie = response.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().to_owned());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Reply {
            status,
            cookie,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    pub async fn get(&self, path: &str) -> Reply {
        self.call(Method::GET, path, Value::Null).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Reply {
        self.call(Method::POST, path, body).await
    }

    pub async fn sign_in(&self, username: &str, password: &str) -> Reply {
        self.post("/session", json!({ "username": username, "password": password })).await
    }

    pub async fn signed_in(&self, username: &str, password: &str) -> Self {
        let reply = self.sign_in(username, password).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let cookie = reply.cookie.unwrap().split(';').next().unwrap().to_owned();
        Self {
            app: self.app.clone(),
            cookie: Some(cookie),
            csrf: Some(reply.body["csrf_token"].as_str().unwrap().to_owned()),
        }
    }
}

/// Finishes setup and returns a console signed in as `root`.
pub async fn admin(pool: &PgPool) -> Console {
    let console = Console::new(pool);
    let code = accounts::issue_setup_code(pool).await.unwrap();
    let reply = console.post("/setup", json!({ "code": code, "username": "root", "password": PASSWORD })).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    console.signed_in("root", PASSWORD).await
}

/// Creates a user with a password and returns its ID.
pub async fn add_user(admin: &Console, username: &str) -> String {
    let reply = admin.post("/users", json!({ "username": username, "password": PASSWORD })).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}
