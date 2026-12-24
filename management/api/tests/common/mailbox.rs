//! A mail server on this computer that keeps what it receives.

use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

pub const USERNAME: &str = "mailer";
pub const PASSWORD: &str = "a password of the mail server";
/// `mailer` and the password above as SASL PLAIN sends them.
const PLAIN: &str = "AG1haWxlcgBhIHBhc3N3b3JkIG9mIHRoZSBtYWlsIHNlcnZlcg==";

/// What the server does besides taking messages.
#[derive(Clone, Copy, PartialEq)]
pub enum Manner {
    Tls,
    StartTls,
    /// Speaks SMTP but offers no encryption.
    Plain,
    /// Answers this many recipients with a passing error first.
    Busy(usize),
    /// Refuses every recipient for good.
    Refuses,
}

#[derive(Default)]
pub struct Seen {
    pub connections: usize,
    pub recipients: Vec<String>,
    pub messages: Vec<String>,
    /// Every line that arrived without encryption.
    pub readable: Vec<String>,
}

pub struct Mailbox {
    pub port: u16,
    pub seen: Arc<Mutex<Seen>>,
}

/// A certificate for `localhost` and its key, made new for each run.
fn certificate() -> &'static (String, String) {
    static MADE: OnceLock<(String, String)> = OnceLock::new();
    MADE.get_or_init(|| {
        let folder = std::env::temp_dir().join(format!("proteodesk-mail-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let config = "[req]\ndistinguished_name=name\nx509_extensions=ext\nprompt=no\n[name]\nCN=localhost\n\
                      [ext]\nsubjectAltName=DNS:localhost\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n";
        std::fs::write(folder.join("config"), config).unwrap();
        let made = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "30",
                "-config",
                "config",
                "-keyout",
                "key",
                "-out",
                "certificate",
            ])
            .current_dir(&folder)
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
        let pair = (read("certificate"), read("key"));
        std::fs::remove_dir_all(&folder).unwrap();
        pair
    })
}

/// The certificate that the service has to trust.
pub fn authority() -> &'static str {
    &certificate().0
}

fn acceptor() -> TlsAcceptor {
    let (certificate, key) = certificate();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(certificate.as_bytes()).unwrap()],
            PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap(),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

impl Mailbox {
    pub async fn open(manner: Manner) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let all = seen.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                all.lock().unwrap().connections += 1;
                // A client that hangs up ends only its own connection.
                tokio::spawn(serve(stream, manner, all.clone()));
            }
        });
        Self { port, seen }
    }

    /// The settings of a service that uses this server.
    pub fn settings(&self, security: &str) -> serde_json::Value {
        serde_json::json!({
            "host": "localhost", "port": self.port, "security": security,
            "username": USERNAME, "password": PASSWORD, "sender": "proteodesk@example.com",
        })
    }

    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().messages.len()
    }

    /// The six digits in the last message.
    pub fn code(&self) -> String {
        let seen = self.seen.lock().unwrap();
        let message = seen.messages.last().expect("a message");
        let is_code = |line: &&str| line.len() == 6 && line.bytes().all(|byte| byte.is_ascii_digit());
        message
            .lines()
            .map(str::trim)
            .find(is_code)
            .unwrap_or_else(|| panic!("no code in {message}"))
            .to_owned()
    }
}

async fn serve(stream: TcpStream, manner: Manner, seen: Arc<Mutex<Seen>>) -> std::io::Result<()> {
    if matches!(manner, Manner::StartTls | Manner::Plain) {
        let offer = manner == Manner::StartTls;
        let Some(stream) = talk(stream, manner, &seen, false, offer).await? else {
            return Ok(());
        };
        talk(acceptor().accept(stream).await?, manner, &seen, true, false).await?;
    } else {
        let stream = acceptor().accept(stream).await?;
        stream_greeting(stream, manner, &seen).await?;
    }
    Ok(())
}

async fn stream_greeting<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, manner: Manner, seen: &Mutex<Seen>) -> std::io::Result<()> {
    stream.write_all(b"220 localhost\r\n").await?;
    talk(stream, manner, seen, true, false).await.map(|_| ())
}

/// Speaks SMTP until the end, or returns the stream when the client asks for encryption.
async fn talk<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    manner: Manner,
    seen: &Mutex<Seen>,
    encrypted: bool,
    offer: bool,
) -> std::io::Result<Option<S>> {
    if !encrypted {
        stream.write_all(b"220 localhost\r\n").await?;
    }
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    let mut message: Option<String> = None;
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        if !encrypted {
            seen.lock().unwrap().readable.push(line.clone());
        }
        if let Some(text) = &mut message {
            if line == ".\r\n" {
                seen.lock().unwrap().messages.push(std::mem::take(text));
                message = None;
                stream.write_all(b"250 taken\r\n").await?;
            } else {
                text.push_str(&line);
            }
            continue;
        }
        let command = line.trim_end();
        let answer = match command.split([' ', ':']).next().unwrap_or_default().to_ascii_uppercase().as_str() {
            "EHLO" if offer => "250-localhost\r\n250 STARTTLS\r\n",
            "EHLO" => "250-localhost\r\n250 AUTH PLAIN\r\n",
            "STARTTLS" => {
                stream.write_all(b"220 go on\r\n").await?;
                return Ok(Some(stream.into_inner()));
            }
            "AUTH" if command == format!("AUTH PLAIN {PLAIN}") => "235 welcome\r\n",
            "AUTH" => "535 who are you\r\n",
            "RCPT" => {
                let mut seen = seen.lock().unwrap();
                seen.recipients.push(command.to_owned());
                match manner {
                    Manner::Busy(times) if seen.recipients.len() <= times => "451 later\r\n",
                    Manner::Refuses => "550 nobody here\r\n",
                    _ => "250 fine\r\n",
                }
            }
            "DATA" => {
                message = Some(String::new());
                "354 go on\r\n"
            }
            "QUIT" => {
                stream.write_all(b"221 bye\r\n").await?;
                return Ok(None);
            }
            _ => "250 fine\r\n",
        };
        stream.write_all(answer.as_bytes()).await?;
    }
}
