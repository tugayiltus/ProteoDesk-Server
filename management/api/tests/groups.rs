//! User groups, device groups and administrative rights: two groups and three accounts.

mod common;
#[path = "common/overlap.rs"]
mod overlap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

/// `ada` and `ben` are in Support, `cem` is in Sales. Each owns the device `<name>-pc`.
struct World {
    root: Console,
    ada: String,
    ben: String,
    cem: String,
    support: String,
    sales: String,
}

async fn api(console: &Console, method: Method, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api{path}"))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = console.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Signs in with a native client on the device `<name>-pc`.
async fn client(console: &Console, name: &str) -> String {
    let login = json!({
        "username": name, "password": PASSWORD, "id": format!("{name}-pc"), "uuid": format!("{name}-uuid"),
        "autoLogin": true, "type": "account", "deviceInfo": { "os": "linux", "type": "client", "name": name },
    });
    let (status, reply) = api(console, Method::POST, "/login", "", login).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    reply["access_token"].as_str().unwrap().to_owned()
}

/// The total and the sorted values of `field` in a client list.
async fn seen(console: &Console, path: &str, token: &str, field: &str) -> (u64, Vec<String>) {
    let (status, reply) = api(console, Method::GET, &format!("{path}?current=1&pageSize=100"), token, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    (reply["total"].as_u64().unwrap(), values(&reply["data"], field))
}

fn values(rows: &Value, field: &str) -> Vec<String> {
    let mut values: Vec<_> = rows.as_array().unwrap().iter().map(|row| row[field].as_str().unwrap().to_owned()).collect();
    values.sort();
    values
}

/// The total and the sorted values of `field` in a console list.
async fn listed(console: &Console, path: &str, field: &str) -> (u64, Vec<String>) {
    let reply = console.get(path).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    (reply.body["total"].as_u64().unwrap(), values(&reply.body["items"], field))
}

async fn put(console: &Console, path: &str, body: Value) -> StatusCode {
    console.call(Method::PUT, path, body).await.status
}

async fn remove(console: &Console, path: &str) -> StatusCode {
    console.call(Method::DELETE, path, Value::Null).await.status
}

async fn create(console: &Console, path: &str, body: Value) -> String {
    let reply = console.post(path, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}

async fn device(pool: &PgPool, name: &str) -> String {
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE rustdesk_id = $1")
        .bind(format!("{name}-pc"))
        .fetch_one(pool)
        .await
        .unwrap();
    id.to_string()
}

async fn assign(console: &Console, device: &str, group: Value) -> StatusCode {
    console
        .call(Method::PATCH, &format!("/devices/{device}"), json!({ "device_group_id": group }))
        .await
        .status
}

async fn world(pool: &PgPool) -> World {
    let root = admin(pool).await;
    let mut ids = Vec::new();
    for name in ["ada", "ben", "cem"] {
        ids.push(add_user(&root, name).await);
        client(&root, name).await;
    }
    let support = create(&root, "/user-groups", json!({ "name": "Support" })).await;
    let sales = create(&root, "/user-groups", json!({ "name": "Sales" })).await;
    let [ada, ben, cem] = ids.try_into().unwrap();
    for (group, user) in [(&support, &ada), (&support, &ben), (&sales, &cem)] {
        assert_eq!(
            put(&root, &format!("/user-groups/{group}/members/{user}"), Value::Null).await,
            StatusCode::NO_CONTENT
        );
    }
    World {
        root,
        ada,
        ben,
        cem,
        support,
        sales,
    }
}

impl World {
    /// Creates a device group that the user group may see.
    async fn device_group(&self, name: &str, user_group: &str) -> String {
        let id = create(&self.root, "/device-groups", json!({ "name": name })).await;
        assert_eq!(self.grant(&id, user_group).await, StatusCode::NO_CONTENT);
        id
    }

    async fn grant(&self, device_group: &str, user_group: &str) -> StatusCode {
        put(&self.root, &format!("/device-groups/{device_group}/user-groups/{user_group}"), Value::Null).await
    }

    /// Gives `ada` these rights in Support and signs in.
    async fn ada_with(&self, rights: &[&str]) -> Console {
        self.set_rights(&self.ada, rights).await;
        self.root.signed_in("ada", PASSWORD).await
    }

    async fn set_rights(&self, user: &str, rights: &[&str]) {
        let path = format!("/user-groups/{}/rights/{user}", self.support);
        assert_eq!(put(&self.root, &path, json!({ "rights": rights })).await, StatusCode::NO_CONTENT);
    }
}

// What clients see

#[sqlx::test]
async fn a_group_alone_shows_no_devices_or_people(pool: PgPool) {
    let w = world(&pool).await;
    let ada = client(&w.root, "ada").await;
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, (1, vec!["ada-pc".into()]));
    assert_eq!(seen(&w.root, "/users", &ada, "name").await, (1, vec!["ada".into()]));
    assert_eq!(seen(&w.root, "/device-group/accessible", &ada, "name").await, (0, vec![]));
}

#[sqlx::test]
async fn a_device_group_shows_its_devices_to_the_granted_group_only(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    assert_eq!(assign(&w.root, &device(&pool, "cem").await, json!(lab)).await, StatusCode::OK);
    let (ada, ben, cem) = (client(&w.root, "ada").await, client(&w.root, "ben").await, client(&w.root, "cem").await);

    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, (2, vec!["ada-pc".into(), "cem-pc".into()]));
    assert_eq!(seen(&w.root, "/peers", &ben, "id").await, (2, vec!["ben-pc".into(), "cem-pc".into()]));
    // The owner is counted once and needs no grant. The grant has one direction.
    assert_eq!(seen(&w.root, "/peers", &cem, "id").await, (1, vec!["cem-pc".into()]));
    assert_eq!(seen(&w.root, "/device-group/accessible", &ada, "name").await, (1, vec!["Lab".into()]));
    assert_eq!(seen(&w.root, "/device-group/accessible", &cem, "name").await, (0, vec![]));
}

#[sqlx::test]
async fn a_shared_device_does_not_name_an_owner_the_caller_may_not_see(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    for name in ["ben", "cem"] {
        assign(&w.root, &device(&pool, name).await, json!(lab)).await;
    }
    w.root
        .call(Method::PATCH, &format!("/user-groups/{}", w.support), json!({ "members_visible": true }))
        .await;
    let ada = client(&w.root, "ada").await;
    let (_, reply) = api(&w.root, Method::GET, "/peers?current=1&pageSize=100", &ada, Value::Null).await;
    let names: Vec<_> = reply["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (&d["id"], &d["user_name"], &d["device_group_name"]))
        .collect();
    assert_eq!(
        names,
        [
            (&json!("ada-pc"), &json!("ada"), &json!("")),
            (&json!("ben-pc"), &json!("ben"), &json!("Lab")),
            (&json!("cem-pc"), &json!(""), &json!("Lab")),
        ]
    );
}

#[sqlx::test]
async fn members_see_each_other_only_when_the_group_allows_it(pool: PgPool) {
    let w = world(&pool).await;
    let visible = w
        .root
        .call(Method::PATCH, &format!("/user-groups/{}", w.support), json!({ "members_visible": true }))
        .await;
    assert_eq!(visible.status, StatusCode::OK);
    let (ada, cem) = (client(&w.root, "ada").await, client(&w.root, "cem").await);
    assert_eq!(seen(&w.root, "/users", &ada, "name").await, (2, vec!["ada".into(), "ben".into()]));
    assert_eq!(seen(&w.root, "/users", &cem, "name").await, (1, vec!["cem".into()]));
    // Seeing a person does not show their devices.
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, (1, vec!["ada-pc".into()]));

    w.root.call(Method::PATCH, &format!("/users/{}", w.ben), json!({ "disabled": true })).await;
    assert_eq!(seen(&w.root, "/users", &ada, "name").await, (1, vec!["ada".into()]));
}

#[sqlx::test]
async fn every_removal_changes_the_next_answer_and_never_opens_a_device(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    let cem_pc = device(&pool, "cem").await;
    let (ada, ben) = (client(&w.root, "ada").await, client(&w.root, "ben").await);
    let own = |name: &str| (1, vec![format!("{name}-pc")]);
    let both = (2, vec!["ada-pc".to_owned(), "cem-pc".to_owned()]);
    let grant = format!("/device-groups/{lab}/user-groups/{}", w.support);
    let member = format!("/user-groups/{}/members/{}", w.support, w.ada);

    assign(&w.root, &cem_pc, json!(lab)).await;
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, both);
    assert_eq!(remove(&w.root, &member).await, StatusCode::NO_CONTENT);
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, own("ada"));
    assert_eq!(seen(&w.root, "/peers", &ben, "id").await.0, 2);

    put(&w.root, &member, Value::Null).await;
    assert_eq!(remove(&w.root, &grant).await, StatusCode::NO_CONTENT);
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, own("ada"));

    put(&w.root, &grant, Value::Null).await;
    assert_eq!(assign(&w.root, &cem_pc, Value::Null).await, StatusCode::OK);
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, own("ada"));

    assign(&w.root, &cem_pc, json!(lab)).await;
    assert_eq!(remove(&w.root, &format!("/device-groups/{lab}")).await, StatusCode::NO_CONTENT);
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, own("ada"));
    assert_eq!(seen(&w.root, "/peers", &ben, "id").await, own("ben"));
}

#[sqlx::test]
async fn totals_and_pages_cover_only_what_the_caller_sees(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    // 101 shared devices of cem and 101 that stay private.
    sqlx::query(
        "INSERT INTO devices (id, rustdesk_id, uuid, owner_id, device_group_id) \
         SELECT gen_random_uuid(), 'bulk-' || n, 'u', $1, CASE WHEN n <= 101 THEN $2 END FROM generate_series(1, 202) n",
    )
    .bind(w.cem.parse::<uuid::Uuid>().unwrap())
    .bind(lab.parse::<uuid::Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let ada = client(&w.root, "ada").await;
    let (_, second) = api(&w.root, Method::GET, "/peers?current=2&pageSize=100", &ada, Value::Null).await;
    assert_eq!((second["total"].as_u64(), second["data"].as_array().unwrap().len()), (Some(102), 2));
}

// Administration

#[sqlx::test]
async fn groups_are_created_renamed_and_deleted(pool: PgPool) {
    let w = world(&pool).await;
    for path in ["/user-groups", "/device-groups"] {
        let id = create(&w.root, path, json!({ "name": " Night shift " })).await;
        assert_eq!(w.root.post(path, json!({ "name": "night SHIFT" })).await.status, StatusCode::CONFLICT);
        assert_eq!(w.root.post(path, json!({ "name": "  " })).await.status, StatusCode::BAD_REQUEST);
        let other = create(&w.root, path, json!({ "name": "Other" })).await;
        let one = format!("{path}/{id}");
        assert_eq!(w.root.call(Method::PATCH, &one, json!({ "name": "other" })).await.status, StatusCode::CONFLICT);
        let renamed = w.root.call(Method::PATCH, &one, json!({ "name": "Days" })).await;
        assert_eq!((renamed.status, &renamed.body["name"]), (StatusCode::OK, &json!("Days")));
        assert_eq!(remove(&w.root, &one).await, StatusCode::NO_CONTENT);
        assert_eq!(remove(&w.root, &one).await, StatusCode::NOT_FOUND);
        assert!(!listed(&w.root, path, "name").await.1.contains(&"Days".to_owned()));
        remove(&w.root, &format!("{path}/{other}")).await;
    }
    let missing = uuid::Uuid::new_v4();
    assert_eq!(
        put(&w.root, &format!("/user-groups/{missing}/members/{}", w.ada), Value::Null).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        put(&w.root, &format!("/user-groups/{}/members/{missing}", w.support), Value::Null).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(assign(&w.root, &device(&pool, "ada").await, json!(missing)).await, StatusCode::NOT_FOUND);
    assert_eq!(assign(&w.root, &missing.to_string(), Value::Null).await, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn an_account_without_rights_cannot_open_the_administration(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(w.root.sign_in("ada", PASSWORD).await.body["administrator"], false);
    let ada = w.ada_with(&["view_members"]).await;
    assert_eq!(ada.get("/session").await.body["rights"], json!(["view_members"]));
    // Removing the last right counts at once, without a new sign-in.
    w.set_rights(&w.ada, &[]).await;
    assert_eq!(ada.get("/users").await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn global_actions_are_closed_to_group_administrators(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    let ada = w.ada_with(&["view_members", "manage_members", "assign_devices"]).await;
    let (support, ben) = (&w.support, &w.ben);
    for (method, path, body) in [
        (Method::GET, "/audit".into(), Value::Null),
        (Method::POST, "/user-groups".into(), json!({ "name": "X" })),
        (Method::PATCH, format!("/user-groups/{support}"), json!({ "members_visible": true })),
        (Method::DELETE, format!("/user-groups/{support}"), Value::Null),
        (Method::PUT, format!("/user-groups/{support}/members/{}", w.cem), Value::Null),
        (Method::DELETE, format!("/user-groups/{support}/members/{ben}"), Value::Null),
        (Method::GET, format!("/user-groups/{support}/rights"), Value::Null),
        (
            Method::PUT,
            format!("/user-groups/{support}/rights/{ben}"),
            json!({ "rights": ["view_members"] }),
        ),
        (Method::POST, "/device-groups".into(), json!({ "name": "X" })),
        (Method::PATCH, format!("/device-groups/{lab}"), json!({ "name": "X" })),
        (Method::DELETE, format!("/device-groups/{lab}"), Value::Null),
        (Method::PUT, format!("/device-groups/{lab}/user-groups/{}", w.sales), Value::Null),
        (Method::DELETE, format!("/device-groups/{lab}/user-groups/{support}"), Value::Null),
    ] {
        let reply = ada.call(method.clone(), &path, body).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[sqlx::test]
async fn each_right_opens_only_its_own_lists(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    w.device_group("Shop", &w.sales).await;
    let (none, people): ((u64, Vec<String>), _) = ((0, vec![]), (2, vec!["ada".into(), "ben".into()]));

    let ada = w.ada_with(&["view_members"]).await;
    assert_eq!(listed(&ada, "/users", "username").await, people);
    assert_eq!(listed(&ada, "/user-groups", "name").await, (1, vec!["Support".into()]));
    assert_eq!(listed(&ada, &format!("/user-groups/{}/members", w.support), "username").await, people);
    assert_eq!(ada.get(&format!("/user-groups/{}/members", w.sales)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(listed(&ada, "/devices", "rustdesk_id").await, none);
    assert_eq!(listed(&ada, "/device-groups", "name").await, none);
    let change = ada.call(Method::PATCH, &format!("/users/{}", w.ben), json!({ "disabled": true })).await;
    assert_eq!(change.status, StatusCode::NOT_FOUND);
    assert_eq!(assign(&ada, &device(&pool, "ben").await, json!(lab)).await, StatusCode::NOT_FOUND);

    let ada = w.ada_with(&["assign_devices"]).await;
    assert_eq!(listed(&ada, "/users", "username").await, none);
    assert_eq!(ada.get(&format!("/user-groups/{}/members", w.support)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(listed(&ada, "/devices", "rustdesk_id").await, (2, vec!["ada-pc".into(), "ben-pc".into()]));
    assert_eq!(listed(&ada, "/device-groups", "name").await, (1, vec!["Lab".into()]));
}

#[sqlx::test]
async fn a_right_never_shows_devices_in_the_client(pool: PgPool) {
    let w = world(&pool).await;
    w.ada_with(&["view_members", "manage_members", "assign_devices"]).await;
    let ada = client(&w.root, "ada").await;
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await, (1, vec!["ada-pc".into()]));
    let root = client(&w.root, "root").await;
    assert_eq!(seen(&w.root, "/peers", &root, "id").await, (1, vec!["root-pc".into()]));
}

#[sqlx::test]
async fn a_member_manager_manages_ordinary_members_only(pool: PgPool) {
    let w = world(&pool).await;
    let ada = w.ada_with(&["manage_members"]).await;
    let disable = |id: String| {
        let ada = ada.clone();
        async move { ada.call(Method::PATCH, &format!("/users/{id}"), json!({ "disabled": true })).await.status }
    };
    let root_id = w.root.get("/session").await.body["user"]["id"].as_str().unwrap().to_owned();
    put(&w.root, &format!("/user-groups/{}/members/{root_id}", w.support), Value::Null).await;

    assert_eq!(disable(w.cem.clone()).await, StatusCode::NOT_FOUND);
    assert_eq!(remove(&ada, &format!("/users/{}/sessions", w.cem)).await, StatusCode::NOT_FOUND);
    // An administrator who happens to be a member, another group administrator, and ada.
    assert_eq!(disable(root_id.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(remove(&ada, &format!("/users/{root_id}/sessions")).await, StatusCode::FORBIDDEN);
    assert_eq!(disable(w.ada.clone()).await, StatusCode::FORBIDDEN);
    w.set_rights(&w.ben, &["view_members"]).await;
    assert_eq!(disable(w.ben.clone()).await, StatusCode::FORBIDDEN);
    w.set_rights(&w.ben, &[]).await;
    assert_eq!(remove(&ada, &format!("/users/{}/sessions", w.ben)).await, StatusCode::NO_CONTENT);
    assert_eq!(disable(w.ben.clone()).await, StatusCode::OK);

    let items = ada.get("/users").await.body["items"].clone();
    let manageable: Vec<_> = items.as_array().unwrap().iter().map(|u| (&u["username"], &u["manageable"])).collect();
    assert_eq!(
        manageable,
        [(&json!("ada"), &json!(false)), (&json!("ben"), &json!(true)), (&json!("root"), &json!(false))]
    );
}

#[sqlx::test]
async fn an_account_that_is_also_in_another_group_is_not_changed_by_a_member_manager(pool: PgPool) {
    let w = world(&pool).await;
    let ada = w.ada_with(&["manage_members"]).await;
    let ben = format!("/users/{}", w.ben);
    let sessions = format!("{ben}/sessions");
    let in_sales = format!("/user-groups/{}/members/{}", w.sales, w.ben);
    put(&w.root, &in_sales, Value::Null).await;

    // Neither the own order nor one of a global administrator is changed.
    for disabled in [true, false] {
        assert_eq!(w.root.call(Method::PATCH, &ben, json!({ "disabled": !disabled })).await.status, StatusCode::OK);
        assert_eq!(
            ada.call(Method::PATCH, &ben, json!({ "disabled": disabled })).await.status,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(remove(&ada, &sessions).await, StatusCode::FORBIDDEN);
    let listed = ada.get("/users?username=ben").await.body["items"][0].clone();
    assert_eq!((&listed["username"], &listed["manageable"]), (&json!("ben"), &json!(false)));
    assert_eq!(w.root.get("/users?username=ben").await.body["items"][0]["manageable"], json!(true));

    // The right in the other group is needed as well, not only any right.
    let rights = format!("/user-groups/{}/rights/{}", w.sales, w.ada);
    for (right, status) in [("view_members", StatusCode::FORBIDDEN), ("manage_members", StatusCode::NO_CONTENT)] {
        put(&w.root, &rights, json!({ "rights": [right] })).await;
        assert_eq!(remove(&ada, &sessions).await, status, "{right}");
    }
    put(&w.root, &rights, json!({ "rights": [] })).await;
    assert_eq!(remove(&w.root, &in_sales).await, StatusCode::NO_CONTENT);
    assert_eq!(remove(&ada, &sessions).await, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn a_member_manager_creates_accounts_only_in_that_group(pool: PgPool) {
    let w = world(&pool).await;
    let ada = w.ada_with(&["manage_members"]).await;
    let new = |name: &str, group: Value, is_admin: bool| json!({ "username": name, "user_group_id": group, "is_admin": is_admin });
    assert_eq!(ada.post("/users", new("dan", Value::Null, false)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(ada.post("/users", new("dan", json!(w.sales), false)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(ada.post("/users", new("dan", json!(w.support), true)).await.status, StatusCode::FORBIDDEN);
    let reply = ada.post("/users", new("dan", json!(w.support), false)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(listed(&ada, "/users", "username").await.1, ["ada", "ben", "dan"]);
    let again = ada.post(&format!("/users/{}/invite", reply.body["id"].as_str().unwrap()), Value::Null).await;
    assert_eq!(again.status, StatusCode::OK);

    let ada = w.ada_with(&["view_members"]).await;
    assert_eq!(ada.post("/users", new("eve", json!(w.support), false)).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn a_device_assigner_cannot_widen_access_beyond_the_group(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    let shop = w.device_group("Shop", &w.sales).await;
    let both = w.device_group("Both", &w.support).await;
    w.grant(&both, &w.sales).await;
    let unused = create(&w.root, "/device-groups", json!({ "name": "Unused" })).await;
    let ada = w.ada_with(&["assign_devices"]).await;
    let (ben_pc, cem_pc) = (device(&pool, "ben").await, device(&pool, "cem").await);

    for group in [&shop, &both, &unused] {
        assert_eq!(assign(&ada, &ben_pc, json!(group)).await, StatusCode::NOT_FOUND);
    }
    assert_eq!(assign(&ada, &cem_pc, json!(lab)).await, StatusCode::NOT_FOUND);
    assert_eq!(assign(&ada, &ben_pc, json!(lab)).await, StatusCode::OK);
    assert_eq!(assign(&ada, &ben_pc, Value::Null).await, StatusCode::OK);
    let owner = ada.call(Method::PATCH, &format!("/devices/{ben_pc}"), json!({ "owner_id": w.ada })).await;
    assert_eq!(owner.status, StatusCode::FORBIDDEN);

    // Devices of other administrators stay out of reach. The own device does not.
    w.set_rights(&w.ben, &["view_members"]).await;
    assert_eq!(assign(&ada, &ben_pc, json!(lab)).await, StatusCode::NOT_FOUND);
    assert_eq!(assign(&ada, &device(&pool, "ada").await, json!(lab)).await, StatusCode::OK);
}

#[sqlx::test]
async fn a_device_assigner_cannot_take_a_device_out_of_a_group_of_others(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    let shop = w.device_group("Shop", &w.sales).await;
    let ada = w.ada_with(&["assign_devices"]).await;
    let ben_pc = device(&pool, "ben").await;
    // The group may carry a strategy that this administrator cannot see or change.
    assert_eq!(assign(&w.root, &ben_pc, json!(shop)).await, StatusCode::OK);
    for group in [Value::Null, json!(lab)] {
        assert_eq!(assign(&ada, &ben_pc, group).await, StatusCode::FORBIDDEN);
    }
    assert_eq!(assign(&w.root, &ben_pc, json!(lab)).await, StatusCode::OK);
    assert_eq!(assign(&ada, &ben_pc, Value::Null).await, StatusCode::OK);
}

#[sqlx::test]
async fn a_wrong_owner_can_be_corrected(pool: PgPool) {
    let w = world(&pool).await;
    let ben_pc = device(&pool, "ben").await;
    let path = format!("/devices/{ben_pc}");
    let missing = json!({ "owner_id": uuid::Uuid::new_v4() });
    assert_eq!(w.root.call(Method::PATCH, &path, missing).await.status, StatusCode::NOT_FOUND);
    let reply = w.root.call(Method::PATCH, &path, json!({ "owner_id": w.ada })).await;
    assert_eq!((reply.status, &reply.body["owner"]), (StatusCode::OK, &json!("ada")));
    let (ada, ben) = (client(&w.root, "ada").await, client(&w.root, "ben").await);
    assert_eq!(seen(&w.root, "/peers", &ada, "id").await.0, 2);
    // Signing in again on the device does not take it back.
    assert_eq!(seen(&w.root, "/peers", &ben, "id").await, (0, vec![]));
}

#[sqlx::test]
async fn group_changes_are_audited_once(pool: PgPool) {
    let w = world(&pool).await;
    let lab = w.device_group("Lab", &w.support).await;
    let member = format!("/user-groups/{}/members/{}", w.support, w.ada);
    // Repeating a change that is already in place adds no record.
    put(&w.root, &member, Value::Null).await;
    w.grant(&lab, &w.support).await;
    w.set_rights(&w.ada, &["view_members"]).await;
    w.set_rights(&w.ada, &["view_members"]).await;
    let ada_pc = device(&pool, "ada").await;
    assign(&w.root, &ada_pc, json!(lab)).await;
    assign(&w.root, &ada_pc, json!(lab)).await;
    remove(&w.root, &member).await;
    assert_eq!(remove(&w.root, &member).await, StatusCode::NOT_FOUND);
    remove(&w.root, &format!("/device-groups/{lab}")).await;

    let counts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT action, count(*) FROM audit_events WHERE action LIKE '%group%' OR action IN ('user.rights', 'device.update') GROUP BY action ORDER BY action",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let expected = [
        ("device.update", 1),
        ("device_group.create", 1),
        ("device_group.delete", 1),
        ("device_group.grant", 1),
        ("user.rights", 1),
        ("user_group.add_member", 3),
        ("user_group.create", 2),
        ("user_group.remove_member", 1),
    ];
    assert_eq!(counts, expected.map(|(action, count)| (action.to_owned(), count)));
}

#[sqlx::test]
async fn an_invitation_is_not_reissued_by_someone_who_manages_only_one_of_its_groups(pool: PgPool) {
    let w = world(&pool).await;
    let ada = w.ada_with(&["manage_members"]).await;
    let new = json!({ "username": "dan", "user_group_id": w.support });
    let dan = w.root.post("/users", new).await.body["id"].as_str().unwrap().to_owned();
    let invite = format!("/users/{dan}/invite");
    assert_eq!(ada.post(&invite, Value::Null).await.status, StatusCode::OK);
    // Whoever has the code becomes that account, with everything Sales may see.
    put(&w.root, &format!("/user-groups/{}/members/{dan}", w.sales), Value::Null).await;
    assert_eq!(ada.post(&invite, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.root.post(&invite, Value::Null).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn an_invitation_is_not_reissued_for_an_account_that_already_holds_something(pool: PgPool) {
    let w = world(&pool).await;
    let ada = w.ada_with(&["manage_members"]).await;
    let new = json!({ "username": "dan", "user_group_id": w.support });
    let dan = w.root.post("/users", new).await.body["id"].as_str().unwrap().to_owned();
    let invite = format!("/users/{dan}/invite");

    let ben_pc = format!("/devices/{}", device(&pool, "ben").await);
    for (owner, status) in [(&dan, StatusCode::FORBIDDEN), (&w.ben, StatusCode::OK)] {
        assert_eq!(w.root.call(Method::PATCH, &ben_pc, json!({ "owner_id": owner })).await.status, StatusCode::OK);
        assert_eq!(ada.post(&invite, Value::Null).await.status, status);
    }

    let book: uuid::Uuid = create(&w.root, "/address-books", json!({ "name": "Servers" })).await.parse().unwrap();
    let dan: uuid::Uuid = dan.parse().unwrap();
    sqlx::query("INSERT INTO address_book_shares (id, book_id, user_id, rule) VALUES ($1, $1, $2, 1)")
        .bind(book)
        .bind(dan)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ada.post(&invite, Value::Null).await.status, StatusCode::FORBIDDEN);
    sqlx::query("DELETE FROM address_book_shares").execute(&pool).await.unwrap();
    assert_eq!(ada.post(&invite, Value::Null).await.status, StatusCode::OK);
    sqlx::query("UPDATE address_books SET owner_id = $2 WHERE id = $1")
        .bind(book)
        .bind(dan)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ada.post(&invite, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.root.post(&invite, Value::Null).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn assigning_devices_while_their_group_is_deleted_does_not_fail(pool: PgPool) {
    let w = world(&pool).await;
    let ada_pc = device(&pool, "ada").await;
    for round in 0..25 {
        let old = create(&w.root, "/device-groups", json!({ "name": format!("Old {round}") })).await;
        assign(&w.root, &ada_pc, json!(old)).await;
        let path = format!("/device-groups/{old}");
        let (deleted, assigned, again) = tokio::join!(
            remove(&w.root, &path),
            assign(&w.root, &ada_pc, json!(old)),
            assign(&w.root, &ada_pc, json!(old)),
        );
        assert_eq!(deleted, StatusCode::NO_CONTENT, "round {round}");
        for status in [assigned, again] {
            assert!(matches!(status, StatusCode::OK | StatusCode::NOT_FOUND), "round {round}: {status}");
        }
    }
}

#[sqlx::test]
async fn assigning_a_device_waits_for_a_change_of_the_group(pool: PgPool) {
    let w = world(&pool).await;
    let ada_pc = device(&pool, "ada").await;
    let group = create(&w.root, "/device-groups", json!({ "name": "Old" })).await;
    // The device is in the group already, so that nothing but the lock of the group makes the request wait.
    assert_eq!(assign(&w.root, &ada_pc, json!(group)).await, StatusCode::OK);
    let mut change = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM device_groups WHERE name = 'Old' FOR UPDATE")
        .execute(&mut *change)
        .await
        .unwrap();
    let assigned = overlap::after(&pool, change, assign(&w.root, &ada_pc, json!(group))).await;
    assert_eq!(assigned, StatusCode::OK);
}

#[sqlx::test]
async fn an_account_is_found_by_its_user_name_inside_the_scope(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(listed(&w.root, "/users?username=%20BEN%20", "username").await, (1, vec!["ben".into()]));
    assert_eq!(listed(&w.root, "/users?username=be", "username").await, (0, vec![]));
    let ada = w.ada_with(&["view_members"]).await;
    assert_eq!(listed(&ada, "/users?username=ben", "username").await, (1, vec!["ben".into()]));
    assert_eq!(listed(&ada, "/users?username=cem", "username").await, (0, vec![]));
}

#[sqlx::test]
async fn the_group_list_tells_where_accounts_can_be_added(pool: PgPool) {
    let w = world(&pool).await;
    let manageable = |reply: common::Reply| reply.body["items"][0]["manageable"].clone();
    assert_eq!(manageable(w.root.get("/user-groups").await), json!(true));
    assert_eq!(manageable(w.ada_with(&["view_members"]).await.get("/user-groups").await), json!(false));
    assert_eq!(manageable(w.ada_with(&["manage_members"]).await.get("/user-groups").await), json!(true));
}

// The whole phase in one place

/// Lists, counts, sharing, enrollment and revocation stay inside each of the two groups.
#[sqlx::test]
async fn two_groups_share_a_server_without_seeing_each_other(pool: PgPool) {
    let w = world(&pool).await;
    let root = &w.root;
    let (ada, ben, cem) = (client(root, "ada").await, client(root, "ben").await, client(root, "cem").await);
    for (group, user_group, owner) in [("Desks", &w.support, "ada"), ("Shops", &w.sales, "cem")] {
        let id = w.device_group(group, user_group).await;
        assert_eq!(assign(root, &device(&pool, owner).await, json!(id)).await, StatusCode::OK);
        let book = create(root, "/address-books", json!({ "name": format!("{group} book") })).await;
        let share = json!({ "user_group_id": user_group, "rule": "read" });
        assert_eq!(put(root, &format!("/address-books/{book}/shares"), share).await, StatusCode::NO_CONTENT);
    }

    // A machine is enrolled and assigned with a token, without anyone signing in on it.
    let token = root
        .post(
            "/tokens",
            json!({ "name": "Setup", "scopes": ["enroll", "assign", "address_books"], "days": 1 }),
        )
        .await
        .body;
    let secret = token["token"].as_str().unwrap();
    let machine = |id: &str| json!({ "id": id, "uuid": id, "pk": format!("{}=", "A".repeat(43)) });
    let (_, reply) = api(root, Method::POST, "/devices/deploy", secret, machine("kiosk")).await;
    assert_eq!(reply["result"], "OK");
    let assignment = json!({ "id": "kiosk", "uuid": "kiosk", "device_group_name": "Desks", "address_book_name": "Desks book" });
    for _ in 0..2 {
        assert_eq!(
            api(root, Method::POST, "/devices/cli", secret, assignment.clone()).await,
            (StatusCode::OK, Value::Null)
        );
    }

    let names = |names: &[&str]| (names.len() as u64, names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
    for (client, peers, groups, books) in [
        (&ada, &["ada-pc", "kiosk"][..], &["Desks"][..], &["Desks book"][..]),
        (&ben, &["ada-pc", "ben-pc", "kiosk"], &["Desks"], &["Desks book"]),
        (&cem, &["cem-pc"], &["Shops"], &["Shops book"]),
    ] {
        assert_eq!(seen(root, "/peers", client, "id").await, names(peers));
        assert_eq!(seen(root, "/device-group/accessible", client, "name").await, names(groups));
        assert_eq!(shared_books(root, client).await, names(books));
    }

    // Leaving the group and revoking the token both work at once.
    let membership = format!("/user-groups/{}/members/{}", w.support, w.ben);
    assert_eq!(remove(root, &membership).await, StatusCode::NO_CONTENT);
    assert_eq!(seen(root, "/peers", &ben, "id").await, names(&["ben-pc"]));
    assert_eq!(shared_books(root, &ben).await, names(&[]));
    assert_eq!(
        remove(root, &format!("/tokens/{}", token["id"].as_str().unwrap())).await,
        StatusCode::NO_CONTENT
    );
    let (status, _) = api(root, Method::POST, "/devices/deploy", secret, machine("third")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let devices = names(&["ada-pc", "ben-pc", "cem-pc", "kiosk"]);
    assert_eq!(listed(root, "/devices", "rustdesk_id").await, devices);
}

async fn shared_books(console: &Console, token: &str) -> (u64, Vec<String>) {
    let (status, reply) = api(console, Method::POST, "/ab/shared/profiles?current=1&pageSize=100", token, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    (reply["total"].as_u64().unwrap(), values(&reply["data"], "name"))
}
