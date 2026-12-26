//! Measures the management service with synthetic devices, and hbbr with synthetic sessions. start.sh starts what it measures.
#![deny(clippy::unwrap_used, clippy::expect_used)]

mod device;
mod http;
mod relay;
mod report;
mod service;
mod summary;
mod watch;

use std::process::ExitCode;

use anyhow::{Context, bail};

const USAGE: &str = "usage: proteodesk-load service REPORT [decision | device | error] | relay REPORT [relay] | summary REPORT...";
/// Something was lost, wrong or refused. Every other failure of the program itself gives 2.
const GATE_FAILED: u8 = 1;
const NOT_MEASURED: u8 = 2;

pub fn setting(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set"))
}

async fn run(arguments: &[&str]) -> anyhow::Result<bool> {
    let (file, phases) = match arguments {
        ["summary", files @ ..] => {
            print!("{}", summary::markdown(files)?);
            return Ok(true);
        }
        ["service", file] => (file, service::run(None).await?),
        ["service", file, fault] => (file, service::run(Some(fault.parse()?)).await?),
        ["relay", file] => (file, relay::run(false).await?),
        ["relay", file, "relay"] => (file, relay::run(true).await?),
        _ => bail!(USAGE),
    };
    let views: Vec<_> = phases.iter().map(|phase| &phase.view).collect();
    std::fs::write(file, serde_json::to_string_pretty(&views)?)?;
    let mut passed = true;
    for error in phases.iter().flat_map(|phase| &phase.errors) {
        println!("GATE FAILED {error}");
        passed = false;
    }
    Ok(passed)
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments.iter().map(String::as_str).collect::<Vec<_>>()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(GATE_FAILED),
        Err(error) => {
            eprintln!("not measured: {error:#}");
            ExitCode::from(NOT_MEASURED)
        }
    }
}
