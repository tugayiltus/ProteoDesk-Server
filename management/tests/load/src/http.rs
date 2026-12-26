//! One request on one new connection. Every failure has a short name to count it under.

use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

pub const PATIENCE: Duration = Duration::from_secs(30);

pub struct Reply {
    pub status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    pub fn header(&self, wanted: &str) -> Option<&str> {
        let mut lines = self.head.lines().filter_map(|line| line.split_once(':'));
        lines.find(|(name, _)| name.eq_ignore_ascii_case(wanted)).map(|(_, value)| value.trim())
    }

    /// The JSON of an answer with this status.
    pub fn expect(&self, status: u16) -> Result<Value, String> {
        if self.status != status {
            return Err(format!("status {}", self.status));
        }
        serde_json::from_slice(&self.body).map_err(|_| "answer is not JSON".to_owned())
    }
}

pub async fn send(host: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Reply, String> {
    timeout(PATIENCE, exchange(host, method, path, headers, body))
        .await
        .unwrap_or_else(|_| Err("timeout".to_owned()))
}

async fn exchange(host: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Reply, String> {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\n");
    for (name, value) in headers {
        head += &format!("{name}: {value}\r\n");
    }
    head += &format!("Content-Length: {}\r\n\r\n", body.len());
    let mut message = head.into_bytes();
    message.extend_from_slice(body);

    let mut stream = TcpStream::connect(host).await.map_err(|error| format!("connect {:?}", error.kind()))?;
    stream.write_all(&message).await.map_err(|error| format!("send {:?}", error.kind()))?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.map_err(|error| format!("receive {:?}", error.kind()))?;
    parse(&answer).ok_or_else(|| "answer cut off".to_owned())
}

fn parse(answer: &[u8]) -> Option<Reply> {
    const END: &[u8] = b"\r\n\r\n";
    let end = answer.windows(END.len()).position(|part| part == END)?;
    let head = String::from_utf8(answer[..end].to_vec()).ok()?;
    let reply = Reply {
        status: head.split(' ').nth(1)?.parse().ok()?,
        head,
        body: answer[end + END.len()..].to_vec(),
    };
    let length: usize = reply.header("content-length").unwrap_or("0").parse().ok()?;
    (reply.body.len() == length).then_some(reply)
}
