//! A synthetic device with a real key pair, which proves itself as management/contracts/device-api.yaml says.

use anyhow::anyhow;
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::http::{self, Reply};

const FIRST_ID: usize = 700_000_000;
const CONTEXT: &[u8] = b"proteodesk-device-proof-v1";

pub struct Device {
    pub number: usize,
    pub id: String,
    pub uuid: String,
    /// Between 0 and 1: when in each interval this device reports. Not evenly spread, as with real devices.
    pub place: f64,
    key: Ed25519KeyPair,
}

impl Device {
    /// The same number always gives the same device, so that runs can be compared.
    pub fn new(number: usize) -> anyhow::Result<Self> {
        let seed = digest(&SHA256, format!("synthetic load device {number}").as_bytes());
        let place = digest(&SHA256, format!("synthetic load place {number}").as_bytes());
        let place = place.as_ref().iter().take(4).fold(0, |sum, byte| (sum << 8) | u32::from(*byte));
        Ok(Self {
            number,
            id: (FIRST_ID + number).to_string(),
            uuid: STANDARD.encode(format!("synthetic-machine-{number}")),
            place: f64::from(place) / (f64::from(u32::MAX) + 1.0),
            key: Ed25519KeyPair::from_seed_unchecked(seed.as_ref()).map_err(|_| anyhow!("no key for device {number}"))?,
        })
    }

    pub fn public_key(&self) -> String {
        STANDARD.encode(self.key.public_key())
    }

    pub fn beat(&self) -> Value {
        json!({ "id": self.id, "uuid": self.uuid, "ver": 1_005_005 })
    }

    pub async fn challenge(&self, host: &str) -> Result<String, String> {
        let body = json!({ "id": self.id }).to_string();
        let answer = http::send(host, "POST", "/api/devices/challenge", &[], body.as_bytes()).await?.expect(200)?;
        answer["challenge"].as_str().map(str::to_owned).ok_or_else(|| "wrong answer".to_owned())
    }

    /// Asks what waits for this device, signed with the key of `signer`.
    pub async fn pending(&self, host: &str, address: &str, challenge: &str, signer: &Self) -> Result<Reply, String> {
        const BODY: &[u8] = b"{}";
        let hash = digest(&SHA256, BODY);
        let mut message = Vec::new();
        for field in [CONTEXT, b"pending", address.as_bytes(), self.id.as_bytes(), challenge.as_bytes(), hash.as_ref()] {
            message.extend((field.len() as u32).to_be_bytes());
            message.extend(field);
        }
        let signature = STANDARD.encode(signer.key.sign(&message));
        let headers = [
            ("X-ProteoDesk-Device", self.id.as_str()),
            ("X-ProteoDesk-Challenge", challenge),
            ("X-ProteoDesk-Signature", &signature),
        ];
        http::send(host, "POST", "/api/devices/pending", &headers, BODY).await
    }
}
