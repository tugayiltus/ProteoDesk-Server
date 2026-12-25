//! Two changes at the same time, in a fixed order.

use std::pin::pin;
use std::time::Duration;

use sqlx::{PgPool, Postgres, Transaction};

/// Runs the request while another change holds its locks, and commits that change when the request waits for one of them.
/// A request that ends without waiting has not seen the other change, which is an error.
pub async fn after<T>(pool: &PgPool, change: Transaction<'static, Postgres>, request: impl Future<Output = T>) -> T {
    let mut request = pin!(request);
    let waits = async {
        let waiting = "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')";
        while !sqlx::query_scalar::<_, bool>(waiting).fetch_one(pool).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = &mut request => panic!("the request did not wait for the other change"),
        () = waits => {}
    }
    change.commit().await.unwrap();
    request.await
}
