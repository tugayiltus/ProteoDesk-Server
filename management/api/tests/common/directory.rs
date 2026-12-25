//! A part of the test directory, and the encryption in front of it.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ldap3::{Ldap, LdapConnAsync, Mod};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::common::PASSWORD;
use crate::tls::acceptor;

const ROOT: &str = "dc=example,dc=test";
const ADMIN_PASSWORD: &str = "synthetic";
const SEARCH_PASSWORD: &str = "synthetic search password";
const ALREADY_EXISTS: u32 = 68;
/// The length of a request for StartTLS, and where its number is.
const START_TLS_BYTES: usize = 31;
const NUMBER_AT: usize = 4;

/// How the server in front of the directory treats a connection.
#[derive(Clone, Copy, PartialEq)]
pub enum Gate {
    Tls,
    StartTls,
    /// Answers that it has no encryption.
    Plain,
    /// Takes connections and says nothing.
    Silent,
    Down,
}

pub struct Directory {
    /// Changes the entries as an administrator of the directory.
    ldap: Ldap,
    pub base: String,
    port: u16,
    gate: watch::Sender<Gate>,
    connections: Arc<AtomicUsize>,
    pub received_plain: Arc<AtomicUsize>,
}

/// Answers a request for StartTLS. The code 0 is success and 2 is a protocol error.
async fn answer_start_tls(stream: &mut TcpStream, code: u8) {
    let mut request = [0; START_TLS_BYTES];
    stream.read_exact(&mut request).await.unwrap();
    let answer = [0x30, 0x0c, 0x02, 0x01, request[NUMBER_AT], 0x78, 0x07, 0x0a, 0x01, code, 0x04, 0x00, 0x04, 0x00];
    stream.write_all(&answer).await.unwrap();
}

async fn pass(mut stream: TcpStream, way: Gate, received_plain: Arc<AtomicUsize>) {
    match way {
        Gate::Tls => {}
        Gate::StartTls => answer_start_tls(&mut stream, 0).await,
        Gate::Plain => {
            answer_start_tls(&mut stream, 2).await;
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).await.ok();
            received_plain.fetch_add(rest.len(), Ordering::SeqCst);
            return;
        }
        Gate::Silent => return std::future::pending().await,
        Gate::Down => return,
    }
    // The service may refuse the certificate.
    let Ok(mut outside) = acceptor().accept(stream).await else {
        return;
    };
    let mut inside = TcpStream::connect(address()).await.unwrap();
    copy_bidirectional(&mut outside, &mut inside).await.ok();
}

fn address() -> String {
    std::env::var("LDAP_URL").unwrap().trim_start_matches("ldap://").to_owned()
}

fn set(values: &[&str]) -> Values {
    values.iter().map(|value| value.as_bytes().to_vec()).collect()
}

type Values = HashSet<Vec<u8>>;

/// The library wants the names in the same type as the values.
fn as_bytes(attributes: Vec<(&str, Values)>) -> Vec<(Vec<u8>, Values)> {
    attributes.into_iter().map(|(name, values)| (name.as_bytes().to_vec(), values)).collect()
}

impl Directory {
    pub async fn open() -> Self {
        let (connection, mut ldap) = LdapConnAsync::new(&format!("ldap://{}", address())).await.unwrap();
        ldap3::drive!(connection);
        let bound = ldap.simple_bind(&format!("cn=admin,{ROOT}"), ADMIN_PASSWORD).await.unwrap();
        bound.success().unwrap();
        let top = vec![
            ("objectClass", set(&["organization", "dcObject"])),
            ("dc", set(&["example"])),
            ("o", set(&["Example"])),
        ];
        let added = ldap.add(ROOT, as_bytes(top)).await.unwrap();
        assert!(added.rc == 0 || added.rc == ALREADY_EXISTS, "{added}");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (gate, mut way) = watch::channel(Gate::Tls);
        let connections = Arc::new(AtomicUsize::new(0));
        let received_plain = Arc::new(AtomicUsize::new(0));
        let (count, plain) = (connections.clone(), received_plain.clone());
        tokio::spawn(async move {
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        count.fetch_add(1, Ordering::SeqCst);
                        let now = *way.borrow();
                        open.spawn(pass(accepted.unwrap().0, now, plain.clone()));
                    }
                    changed = way.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        open.abort_all();
                    }
                }
            }
        });

        let unit = Uuid::new_v4().to_string();
        let mut directory = Self {
            ldap,
            base: format!("ou={unit},{ROOT}"),
            port,
            gate,
            connections,
            received_plain,
        };
        let base = directory.base.clone();
        directory
            .add(&base, vec![("objectClass", set(&["organizationalUnit"])), ("ou", set(&[&unit]))])
            .await;
        let search = vec![
            ("objectClass", set(&["organizationalRole", "simpleSecurityObject"])),
            ("cn", set(&["service"])),
            ("userPassword", set(&[SEARCH_PASSWORD])),
        ];
        directory.add(&format!("cn=service,{base}"), search).await;
        directory
    }

    pub fn set_gate(&self, gate: Gate) {
        self.gate.send_replace(gate);
    }

    /// How many connections the service has opened.
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    async fn add(&mut self, dn: &str, attributes: Vec<(&str, Values)>) {
        self.ldap.add(dn, as_bytes(attributes)).await.unwrap().success().unwrap();
    }

    /// Adds a person and returns the full name of the entry.
    pub async fn person(&mut self, entry: &str, login: &str) -> String {
        let dn = format!("cn={},{}", ldap3::dn_escape(entry), self.base);
        let mut id = vec![0xff];
        id.extend(Uuid::new_v4().as_bytes());
        id.truncate(16);
        let attributes = vec![
            ("objectClass", set(&["inetOrgPerson", "testAccount"])),
            ("cn", set(&[entry])),
            ("sn", set(&["Example"])),
            ("displayName", set(&[&format!("{entry} Example")])),
            ("uid", set(&[login])),
            ("sAMAccountName", set(&[login])),
            ("objectGUID", HashSet::from([id])),
            ("userAccountControl", set(&["512"])),
            ("userPassword", set(&[PASSWORD])),
        ];
        self.add(&dn, attributes).await;
        dn
    }

    /// Adds a group with its members and returns the full name of the entry.
    pub async fn group(&mut self, name: &str, class: &str, attribute: &str, members: &[&str]) -> String {
        let dn = format!("cn={name},{}", self.base);
        let attributes = vec![("objectClass", set(&[class])), ("cn", set(&[name])), (attribute, set(members))];
        self.add(&dn, attributes).await;
        dn
    }

    pub async fn replace(&mut self, dn: &str, attribute: &str, values: &[&str]) {
        let change = Mod::Replace(attribute.as_bytes().to_vec(), set(values));
        self.ldap.modify(dn, vec![change]).await.unwrap().success().unwrap();
    }

    pub async fn delete(&mut self, dn: &str) {
        self.ldap.delete(dn).await.unwrap().success().unwrap();
    }

    pub fn url(&self, scheme: &str) -> String {
        format!("{scheme}://localhost:{}", self.port)
    }

    /// The settings of an OpenLDAP that creates accounts at the first sign-in.
    pub fn settings(&self) -> Value {
        json!({
            "name": "Example directory", "url": self.url("ldaps"), "search_account": format!("cn=service,{}", self.base),
            "password": SEARCH_PASSWORD, "base": self.base, "people": "(objectClass=inetOrgPerson)",
            "login_attribute": "uid", "id_attribute": "entryUUID", "sign_up": true, "groups": [],
        })
    }
}
