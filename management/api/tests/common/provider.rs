//! An OpenID Connect provider on this computer, with faults on request.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use axum::extract::Query;
use axum::http::Uri;
use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::tls::{acceptor, certificate};

pub const CLIENT: &str = "proteodesk";
pub const SECRET: &str = "a secret of the provider";
/// The client name and secret above as HTTP Basic sends them.
const BASIC: &str = "authorization: basic chjvdgvvzgvzazphk3nly3jldctvzit0agurchjvdmlkzxi=";
const LIFETIME: u64 = 300;
const HOUR: u64 = 3600;
const SLOW: Duration = Duration::from_millis(300);

/// What is wrong with the answers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    Issuer,
    Audience,
    /// Issued for this service and for another one.
    SecondAudience,
    Nonce,
    Signature,
    /// Not signed at all.
    Unsigned,
    Expired,
    NoToken,
    /// Sends the request for the token to another address.
    Redirect,
    /// Names an address for people that is not a web address.
    Page,
    /// Takes its time for every answer.
    Slow,
}

#[derive(Clone)]
pub struct Person {
    pub subject: &'static str,
    pub username: Option<&'static str>,
    pub groups: &'static [&'static str],
}

pub const fn person(subject: &'static str, username: &'static str) -> Person {
    Person {
        subject,
        username: Some(username),
        groups: &[],
    }
}

struct Grant {
    person: Person,
    nonce: String,
    challenge: String,
    redirect: String,
    signed_in_at: Option<u64>,
}

/// When the person entered the password at the provider, which then opens every service without it.
#[derive(Clone, Copy, Default)]
pub enum Session {
    #[default]
    New,
    HourAgo,
    /// The clock of the provider is wrong.
    InAnHour,
    /// The provider does not tell.
    Unknown,
}

#[derive(Default)]
struct State {
    grants: HashMap<String, Grant>,
    fault: Option<Fault>,
    session: Session,
}

#[derive(Clone)]
pub struct Provider {
    pub issuer: String,
    state: Arc<Mutex<State>>,
}

pub fn parameters(address: &str) -> HashMap<String, String> {
    Query::try_from_uri(&address.parse::<Uri>().unwrap()).unwrap().0
}

fn key() -> RsaKeyPair {
    let text: String = certificate().1.lines().filter(|line| !line.starts_with('-')).collect();
    RsaKeyPair::from_pkcs8(&BASE64_STANDARD.decode(text).unwrap()).unwrap()
}

fn seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn encoded(value: &Value) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(value.to_string())
}

impl Provider {
    pub async fn open() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let issuer = format!("https://localhost:{}/realm", listener.local_addr().unwrap().port());
        let provider = Self { issuer, state: Arc::default() };
        let server = provider.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move { server.serve(stream).await });
            }
        });
        provider
    }

    pub fn fail(&self, fault: Option<Fault>) {
        self.state.lock().unwrap().fault = fault;
    }

    /// The session that the next people have, unless the service asks for a new sign-in.
    pub fn remember(&self, session: Session) {
        self.state.lock().unwrap().session = session;
    }

    pub fn settings(&self, name: &str) -> Value {
        json!({ "name": name, "issuer": self.issuer, "client_id": CLIENT, "secret": SECRET,
                "sign_up": true, "checks_factor": false, "groups": [] })
    }

    /// The person signs in at the address. Returns where the provider sends the browser then.
    pub fn sign_in(&self, address: &str, person: &Person) -> String {
        assert!(address.starts_with(&format!("{}/authorize?", self.issuer)), "{address}");
        let mut asked = parameters(address);
        assert_eq!(asked["client_id"], CLIENT);
        assert_eq!(asked["response_type"], "code");
        assert_eq!(asked["code_challenge_method"], "S256");
        let mut state = self.state.lock().unwrap();
        let code = format!("code-{}", state.grants.len());
        let redirect = asked.remove("redirect_uri").unwrap();
        let now = seconds();
        let asks_again = asked.get("prompt").is_some_and(|prompt| prompt == "login") && asked.get("max_age").is_some_and(|age| age == "0");
        let grant = Grant {
            signed_in_at: match state.session {
                _ if asks_again => Some(now),
                Session::New => Some(now),
                Session::HourAgo => Some(now - HOUR),
                Session::InAnHour => Some(now + HOUR),
                Session::Unknown => None,
            },
            person: person.clone(),
            nonce: asked.remove("nonce").unwrap(),
            challenge: asked.remove("code_challenge").unwrap(),
            redirect: redirect.clone(),
        };
        state.grants.insert(code.clone(), grant);
        format!("{redirect}?code={code}&state={}", asked["state"])
    }

    fn token(&self, grant: &Grant, fault: Option<Fault>) -> String {
        let now = seconds();
        let issued = if fault == Some(Fault::Expired) { now - 2 * LIFETIME } else { now };
        let mut claims = json!({
            "iss": self.issuer, "sub": grant.person.subject, "aud": CLIENT, "nonce": grant.nonce,
            "iat": issued, "exp": issued + LIFETIME, "name": "Someone from outside",
            // Never used, because the provider may not have checked it.
            "email": "root@example.com", "groups": grant.person.groups,
        });
        if let Some(username) = grant.person.username {
            claims["preferred_username"] = username.into();
        }
        if let Some(at) = grant.signed_in_at {
            claims["auth_time"] = at.into();
        }
        match fault {
            Some(Fault::Issuer) => claims["iss"] = "https://localhost/another".into(),
            Some(Fault::Audience) => claims["aud"] = "another".into(),
            Some(Fault::SecondAudience) => claims["aud"] = json!([CLIENT, "another"]),
            Some(Fault::Nonce) => claims["nonce"] = "another".into(),
            _ => {}
        }
        if fault == Some(Fault::Unsigned) {
            return format!("{}.{}.", encoded(&json!({ "alg": "none" })), encoded(&claims));
        }
        let text = format!("{}.{}", encoded(&json!({ "alg": "RS256", "typ": "JWT", "kid": "one" })), encoded(&claims));
        let key = key();
        let mut signature = vec![0; key.public_modulus_len()];
        key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), text.as_bytes(), &mut signature).unwrap();
        if fault == Some(Fault::Signature) {
            signature[7] ^= 1;
        }
        format!("{text}.{}", BASE64_URL_SAFE_NO_PAD.encode(signature))
    }

    /// The answer to one request, with a redirect address instead of a body for `Fault::Redirect`.
    fn answer(&self, head: &str, body: &str) -> (&'static str, Value) {
        let mut state = self.state.lock().unwrap();
        let fault = state.fault;
        let path = head.split(' ').nth(1).unwrap();
        match path.strip_prefix("/realm").unwrap_or_default() {
            "/.well-known/openid-configuration" => (
                "200 OK",
                json!({
                    "issuer": self.issuer,
                    "authorization_endpoint": if fault == Some(Fault::Page) { "javascript:alert(1)".to_owned() } else { format!("{}/authorize", self.issuer) },
                    "token_endpoint": format!("{}/token", self.issuer), "jwks_uri": format!("{}/keys", self.issuer),
                    "response_types_supported": ["code"], "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["RS256"],
                }),
            ),
            "/keys" => {
                let key = key();
                // The public key is a sequence of the modulus, after 9 bytes of headers and sign, and the exponent.
                let modulus = BASE64_URL_SAFE_NO_PAD.encode(&key.public_key().as_ref()[9..][..key.public_modulus_len()]);
                (
                    "200 OK",
                    json!({ "keys": [{ "kty": "RSA", "use": "sig", "alg": "RS256", "kid": "one", "n": modulus, "e": "AQAB" }] }),
                )
            }
            "/token" if fault == Some(Fault::Redirect) => ("307 Temporary Redirect", Value::Null),
            "/token" | "/elsewhere" => {
                let sent = parameters(&format!("/?{body}"));
                // Each code works once.
                let grant = state.grants.get_mut(&sent["code"]).unwrap();
                let verifier = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&sent["code_verifier"]));
                let right = verifier == grant.challenge && sent["redirect_uri"] == grant.redirect;
                if !right || !head.to_lowercase().contains(BASIC) {
                    return ("400 Bad Request", json!({ "error": "invalid_grant" }));
                }
                grant.challenge.clear();
                let mut answer = json!({ "access_token": "unused", "token_type": "Bearer" });
                if fault != Some(Fault::NoToken) {
                    answer["id_token"] = self.token(grant, fault).into();
                }
                ("200 OK", answer)
            }
            _ => ("404 Not Found", Value::Null),
        }
    }

    async fn serve(self, stream: TcpStream) {
        // A client that does not trust the certificate hangs up here.
        let Ok(mut stream) = acceptor().accept(stream).await else { return };
        let mut read = Vec::new();
        let (head, body) = loop {
            let mut part = [0; 4096];
            let Ok(size @ 1..) = stream.read(&mut part).await else { return };
            read.extend_from_slice(&part[..size]);
            let text = String::from_utf8(read.clone()).unwrap();
            let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
            let length = head.lines().find_map(|line| line.to_lowercase().strip_prefix("content-length: ")?.parse().ok());
            if body.len() >= length.unwrap_or(0) {
                break (head.to_owned(), body.to_owned());
            }
        };
        if self.state.lock().unwrap().fault == Some(Fault::Slow) {
            tokio::time::sleep(SLOW).await;
        }
        let (status, body) = self.answer(&head, &body);
        let body = body.to_string();
        let answer = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nlocation: {}/elsewhere\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            self.issuer,
            body.len()
        );
        // The service may have given up in the meantime. Its own answer shows that.
        if stream.write_all(answer.as_bytes()).await.is_ok() {
            stream.shutdown().await.ok();
        }
    }
}
