//! Asks the management service whether a connection request may continue (ADR-0009).
//! Every answer that is not a valid "allow" refuses the connection.
use crate::common::get_arg;
use hbb_common::{
    anyhow::Context,
    bail, log,
    protobuf::{EnumOrUnknown, MessageField},
    rendezvous_proto::{ConnType, ControlPermissions, ControlledContext},
    ResultType,
};
use serde_derive::{Deserialize, Serialize};
use std::{net::IpAddr, time::Duration};

/// Shorter than the 3 seconds that the client waits for its first attempt.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(2_500);
const NOT_DECIDED: &str = "The server cannot check this connection now. Try again later.";

/// One connection request, as described in internal-api.yaml.
#[derive(Serialize)]
pub(crate) struct Question<'a> {
    pub target: &'a str,
    pub token: &'a str,
    pub request: &'static str,
    pub connection_type: Option<&'static str>,
    pub transport: &'static str,
    pub address: IpAddr,
}

#[derive(Deserialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
enum Answer {
    Allow {
        control_permissions: u64,
        audit_ref: String,
    },
    Deny {
        message: String,
    },
}

/// What the message to the target carries. Empty when admission is not configured.
#[derive(Clone, Default)]
pub(crate) struct Grant {
    pub control_permissions: MessageField<ControlPermissions>,
    pub controlled_context: MessageField<ControlledContext>,
}

pub(crate) struct Admission {
    url: String,
    secret: String,
    client: reqwest::Client,
}

impl Admission {
    /// `None` when the operator configured neither the address nor the secret.
    pub fn from_args() -> ResultType<Option<Self>> {
        let url = get_arg("PROTEODESK_ADMISSION_URL");
        let secret = get_arg("PROTEODESK_ADMISSION_SECRET");
        if url.is_empty() && secret.is_empty() {
            return Ok(None);
        }
        if url.is_empty() || secret.is_empty() {
            bail!("PROTEODESK_ADMISSION_URL and PROTEODESK_ADMISSION_SECRET must be set together");
        }
        let parsed = reqwest::Url::parse(&url).context("PROTEODESK_ADMISSION_URL is not valid")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("PROTEODESK_ADMISSION_URL must start with http:// or https://");
        }
        Ok(Some(Self {
            url,
            secret,
            // The request carries the token of an account, so it goes to no other address.
            client: reqwest::Client::builder()
                .timeout(ANSWER_TIMEOUT)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        }))
    }

    /// The error is the text for the caller.
    pub async fn ask(&self, question: &Question<'_>) -> Result<Grant, String> {
        match self.answer(question).await {
            Ok(Answer::Allow {
                control_permissions,
                audit_ref,
            }) => Ok(Grant {
                control_permissions: MessageField::some(ControlPermissions {
                    permissions: control_permissions,
                    ..Default::default()
                }),
                controlled_context: MessageField::some(ControlledContext {
                    conn_audit_ref: audit_ref,
                    ..Default::default()
                }),
            }),
            Ok(Answer::Deny { message }) => Err(message),
            Err(err) => {
                log::error!("No admission decision, connection refused: {err}");
                Err(NOT_DECIDED.to_owned())
            }
        }
    }

    async fn answer(&self, question: &Question<'_>) -> ResultType<Answer> {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.secret)
            .json(question)
            .send()
            .await?;
        // A redirect is not an error for the library, but its body is no decision.
        if response.status() != reqwest::StatusCode::OK {
            bail!("the management service answered {}", response.status());
        }
        Ok(response.json().await?)
    }
}

/// The management service refuses a request whose type it does not know.
pub(crate) fn connection_type(kind: EnumOrUnknown<ConnType>) -> &'static str {
    match kind.enum_value() {
        Ok(ConnType::DEFAULT_CONN) => "desktop",
        Ok(ConnType::FILE_TRANSFER) => "file_transfer",
        Ok(ConnType::PORT_FORWARD) => "port_forward",
        Ok(ConnType::RDP) => "rdp",
        Ok(ConnType::VIEW_CAMERA) => "camera",
        Ok(ConnType::TERMINAL) => "terminal",
        Err(_) => "unknown",
    }
}
