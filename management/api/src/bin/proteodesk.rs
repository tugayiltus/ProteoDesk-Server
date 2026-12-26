//! Command line tool for scripts. It uses the same route as `--assign` of the client, but works
//! from any computer. The token comes from the environment, because other people on the
//! computer can read the arguments of a process.

#![deny(clippy::unwrap_used, clippy::expect_used)]

use std::env;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Map, Value};
use ureq::Agent;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig};

const USAGE: &str = "\
usage: proteodesk assign <device ID> [options]

  --user <name>            new owner of the device
  --device-group <name>    new device group
  --address-book <name>    shared address book that gets an entry for the device
  --tag <name>             tag to add to the entry
  --alias <text>           alias of the entry
  --note <text>            note of the entry

Set PROTEODESK_URL to the address of the management service and PROTEODESK_TOKEN to an API token.";
const TIMEOUT: Duration = Duration::from_secs(30);
const WRONG_USE: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let (id, body) = match parse(&args) {
        Ok(parsed) => parsed,
        Err(reason) => {
            eprintln!("{reason}\n\n{USAGE}");
            return ExitCode::from(WRONG_USE);
        }
    };
    match send(&body) {
        Ok(()) => {
            println!("{id} is assigned as requested.");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Returns the ID and the request body.
fn parse(args: &[String]) -> Result<(&str, Value), String> {
    let [command, id, options @ ..] = args else {
        return Err("A command and an ID are needed.".to_owned());
    };
    if command != "assign" {
        return Err(format!("There is no command {command:?}."));
    }
    if id.starts_with('-') {
        return Err("The ID comes before the options.".to_owned());
    }
    let mut body = Map::from_iter([("id".to_owned(), Value::from(id.as_str()))]);
    for option in options.chunks(2) {
        let field = match option[0].as_str() {
            "--user" => "user_name",
            "--device-group" => "device_group_name",
            "--address-book" => "address_book_name",
            "--tag" => "address_book_tag",
            "--alias" => "address_book_alias",
            "--note" => "address_book_note",
            other => return Err(format!("There is no option {other:?}.")),
        };
        let value = option.get(1).ok_or_else(|| format!("{} needs a value.", option[0]))?;
        if body.insert(field.to_owned(), Value::from(value.as_str())).is_some() {
            return Err(format!("{} is given twice.", option[0]));
        }
    }
    if body.len() == 1 {
        return Err("Nothing to assign.".to_owned());
    }
    let has_entry_details = ["address_book_tag", "address_book_alias", "address_book_note"]
        .iter()
        .any(|field| body.contains_key(*field));
    if has_entry_details && !body.contains_key("address_book_name") {
        return Err("--tag, --alias and --note need --address-book.".to_owned());
    }
    Ok((id, body.into()))
}

/// The address of the route. Without TLS the token may only stay inside this computer.
fn endpoint(url: &str) -> anyhow::Result<String> {
    const NOT_SECURE: &str = "PROTEODESK_URL must start with https://";
    let uri: Uri = url.parse().context(NOT_SECURE)?;
    let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
        bail!(NOT_SECURE);
    };
    let is_local = matches!(authority.host(), "localhost" | "127.0.0.1" | "[::1]");
    if !(scheme == "https" || (scheme == "http" && is_local)) {
        bail!(NOT_SECURE);
    }
    if uri.path_and_query().is_some_and(|path| path != "/") {
        bail!("PROTEODESK_URL must be an address without a path");
    }
    Ok(format!("{scheme}://{authority}/api/devices/cli"))
}

fn send(body: &Value) -> anyhow::Result<()> {
    let endpoint = endpoint(&env::var("PROTEODESK_URL").context("PROTEODESK_URL is not set")?)?;
    let token = env::var("PROTEODESK_TOKEN").context("PROTEODESK_TOKEN is not set")?;
    // The certificates that this computer trusts, so a private authority works too.
    let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
    let agent: Agent = Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .post(&endpoint)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .send(body.to_string())
        .context("cannot reach the management service")?;
    let status = response.status();
    let text = response.body_mut().read_to_string().context("cannot read the answer")?;
    if status.as_u16() == 200 && text.is_empty() {
        return Ok(());
    }
    let answer: Value = serde_json::from_str(&text).unwrap_or_default();
    match answer["error"].as_str() {
        Some(reason) if !reason.chars().any(char::is_control) => bail!("{reason}"),
        _ => bail!("unexpected answer with status {status}. Is PROTEODESK_URL the management service?"),
    }
}
