//! A mail server on this computer that keeps what it receives.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::tls::acceptor;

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
