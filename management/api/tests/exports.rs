//! Files of slow readers. The limit counts for the whole process, so this test runs alone in its file.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use common::{Console, add_user, admin};
use http_body_util::BodyExt;
use sqlx::PgPool;
use tower::ServiceExt;

/// Files that are written at the same time.
const FILES: usize = 3;

async fn start(console: &Console) -> Response {
    let request = Request::get("/admin/v1/audit.csv")
        .header(header::COOKIE, console.cookie.as_ref().unwrap())
        .body(Body::empty())
        .unwrap();
    console.app.clone().oneshot(request).await.unwrap()
}

#[sqlx::test]
async fn slow_readers_do_not_take_all_database_connections(pool: PgPool) {
    let root = admin(&pool).await;
    // More than fits between the database and a reader that does not read.
    sqlx::query("INSERT INTO audit_events (actor_name, action, scope, target, changes) SELECT 'x', 'x', 'x', 'x', '{}' FROM generate_series(1, 3000)")
        .execute(&pool)
        .await
        .unwrap();
    let mut slow = Vec::new();
    for _ in 0..FILES {
        let response = start(&root).await;
        assert_eq!(response.status(), StatusCode::OK);
        slow.push(response);
    }
    assert_eq!(start(&root).await.status(), StatusCode::TOO_MANY_REQUESTS);
    // Everything else still works.
    add_user(&root, "ada").await;
    assert_eq!(root.get("/audit").await.status, StatusCode::OK);
    // A closed download makes room, and the others are still complete.
    slow.pop();
    slow.push(start(&root).await);
    for response in slow {
        assert_eq!(response.status(), StatusCode::OK);
        let file = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8(file.to_vec()).unwrap().lines().count() > 3000);
    }
}
