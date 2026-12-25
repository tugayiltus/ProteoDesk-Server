//! Sealed secrets and the change of their key.

use std::process::{Command, Output, Stdio};

use proteodesk_management::vault::{Keyring, Kind, new_key};
use sqlx::PgPool;
use uuid::Uuid;

const SECRET: &[u8] = b"synthetic secret";

fn ring(keys: &[&str]) -> Keyring {
    Keyring::parse(&keys.join("\n")).unwrap()
}

async fn put(pool: &PgPool, ring: &Keyring, owner: Uuid) {
    ring.put(&mut pool.acquire().await.unwrap(), Kind::Totp, owner, SECRET).await.unwrap();
}

async fn get(pool: &PgPool, ring: &Keyring, owner: Uuid) -> anyhow::Result<Option<Vec<u8>>> {
    ring.get(&mut pool.acquire().await.unwrap(), Kind::Totp, owner).await
}

#[sqlx::test]
async fn a_secret_comes_back_and_is_not_readable_in_the_database(pool: PgPool) {
    let (ring, owner) = (ring(&[&new_key().unwrap()]), Uuid::new_v4());
    assert_eq!(get(&pool, &ring, owner).await.unwrap(), None);
    put(&pool, &ring, owner).await;
    assert_eq!(get(&pool, &ring, owner).await.unwrap().unwrap(), SECRET);
    let row = || sqlx::query_scalar::<_, Vec<u8>>("SELECT sealed FROM sealed_secrets").fetch_one(&pool);
    let first = row().await.unwrap();
    assert!(!first.windows(SECRET.len()).any(|part| part == SECRET));
    put(&pool, &ring, owner).await;
    assert_ne!(row().await.unwrap(), first, "each write has its own nonce");
}

#[sqlx::test]
async fn a_moved_or_changed_value_is_refused(pool: PgPool) {
    let (ring, owner) = (ring(&[&new_key().unwrap()]), Uuid::new_v4());
    put(&pool, &ring, owner).await;
    let other = Uuid::new_v4();
    sqlx::query("UPDATE sealed_secrets SET owner = $1").bind(other).execute(&pool).await.unwrap();
    assert!(get(&pool, &ring, other).await.is_err(), "another owner");
    sqlx::query("UPDATE sealed_secrets SET owner = $1, kind = 'smtp'")
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let as_smtp = ring.get(&mut pool.acquire().await.unwrap(), Kind::Smtp, owner).await;
    assert!(as_smtp.is_err(), "another kind");
    sqlx::query("UPDATE sealed_secrets SET kind = 'totp', sealed = set_byte(sealed, 14, get_byte(sealed, 14) # 1)")
        .execute(&pool)
        .await
        .unwrap();
    assert!(get(&pool, &ring, owner).await.is_err(), "one changed bit");
}

#[sqlx::test]
async fn a_wrong_key_is_an_error_and_keeps_the_value(pool: PgPool) {
    let (right, owner) = (new_key().unwrap(), Uuid::new_v4());
    put(&pool, &ring(&[&right]), owner).await;
    let wrong = ring(&[&new_key().unwrap()]);
    assert!(get(&pool, &wrong, owner).await.is_err());
    assert!(wrong.check(&pool).await.is_err());
    assert!(wrong.reseal(&pool).await.is_err());
    let right = ring(&[&right]);
    right.check(&pool).await.unwrap();
    assert_eq!(get(&pool, &right, owner).await.unwrap().unwrap(), SECRET);
}

#[test]
fn unusable_key_files_are_refused() {
    let key = new_key().unwrap();
    for text in ["", "\n", "short", &key[2..], &format!("{key}\n{key}"), &"é".repeat(32), &format!("{key}\nmore")] {
        let error = Keyring::parse(text).err().unwrap_or_else(|| panic!("{text:?} was accepted"));
        assert!(!format!("{error:#}").contains(&key), "the error shows the key");
    }
    assert!(Keyring::parse(&format!("{key}\n")).is_ok());
}

#[sqlx::test]
async fn a_key_change_can_stop_halfway_and_go_on(pool: PgPool) {
    let (old, new) = (new_key().unwrap(), new_key().unwrap());
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    put(&pool, &ring(&[&old]), first).await;
    let both = ring(&[&new, &old]);
    // As if the command had stopped here: one value has the new key, one the old key.
    put(&pool, &both, second).await;
    let only_new = ring(&[&new]);
    assert!(only_new.check(&pool).await.is_err(), "the old key is still needed");
    for owner in [first, second] {
        assert_eq!(get(&pool, &both, owner).await.unwrap().unwrap(), SECRET);
    }
    assert_eq!(both.reseal(&pool).await.unwrap(), 1);
    assert_eq!(both.reseal(&pool).await.unwrap(), 0);
    only_new.check(&pool).await.unwrap();
    for owner in [first, second] {
        assert_eq!(get(&pool, &only_new, owner).await.unwrap().unwrap(), SECRET);
    }
}

fn program(pool: &PgPool, command: &str, key_file: Option<&std::path::Path>) -> Output {
    let base = std::env::var("DATABASE_URL").unwrap();
    let (server, _) = base.rsplit_once('/').unwrap();
    let options = pool.connect_options();
    let mut program = Command::new(env!("CARGO_BIN_EXE_proteodesk-management"));
    program
        .arg(command)
        .env("DATABASE_URL", format!("{server}/{}", options.get_database().unwrap()))
        .env_remove("PROTEODESK_SECRETS_KEY_FILE")
        // Never listens, so that a missing check cannot keep the test waiting.
        .env("PROTEODESK_LISTEN", "nowhere")
        .stdin(Stdio::null());
    if let Some(path) = key_file {
        program.env("PROTEODESK_SECRETS_KEY_FILE", path);
    }
    program.output().unwrap()
}

#[sqlx::test]
async fn the_commands_make_and_change_a_key(pool: PgPool) {
    let make = program(&pool, "secrets-key", None);
    assert!(make.status.success());
    let new = String::from_utf8(make.stdout).unwrap();
    let (old, owner) = (new_key().unwrap(), Uuid::new_v4());
    put(&pool, &ring(&[&old]), owner).await;
    let path = std::env::temp_dir().join(format!("proteodesk-test-{owner}"));
    std::fs::write(&path, format!("{new}{old}\n")).unwrap();
    let change = program(&pool, "reseal-secrets", Some(&path));
    // The service itself refuses to start with a key that does not fit.
    std::fs::write(&path, format!("{old}\n")).unwrap();
    let start = program(&pool, "serve", Some(&path));
    std::fs::remove_file(&path).unwrap();
    assert!(change.status.success(), "{}", String::from_utf8_lossy(&change.stderr));
    assert_eq!(get(&pool, &ring(&[new.trim()]), owner).await.unwrap().unwrap(), SECRET);
    let reason = String::from_utf8(start.stderr).unwrap();
    assert!(reason.contains("not in the key file"), "{reason}");
    assert!(!program(&pool, "reseal-secrets", None).status.success(), "without a key file");
}
