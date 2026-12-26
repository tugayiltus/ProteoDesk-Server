//! 1,000 devices, their reconnection after a restart of the service, and 100 decisions at the same time.

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, anyhow, bail, ensure};
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::device::Device;
use crate::http::{self, Reply};
use crate::report::{Phase, Recorder};
use crate::setting;
use crate::watch::{DATABASE, Database, SERVICE, Watch, docker, sql};

const DEVICES: usize = 1000;
/// The shortest interval of the client, which is also its default.
const INTERVAL: Duration = Duration::from_secs(15);
/// Time to create all tasks before the first request is due.
const LEAD: Duration = Duration::from_millis(500);
const RESTARTS: usize = 3;
const RESTART_PATIENCE: Duration = Duration::from_secs(60);

const PEOPLE: usize = 40;
/// The first people belong to the group that has a role. The others only own devices.
const OPERATORS: usize = 20;
const DECISIONS: usize = 100;
const ROUNDS: usize = 30;
const ROUND: Duration = Duration::from_secs(2);
/// hbbs refuses the connection when it has no decision by then (ANSWER_TIMEOUT in src/admission.rs).
const HBBS_WAITS: Duration = Duration::from_millis(2500);

const PASSWORD: &str = "synthetic-load-password";
const SIGN_IN: &str = "Sign in to your account to connect to this device.";
const NOT_ALLOWED: &str = "Your account may not connect to this device.";
const PAGE: usize = 1000;
/// Requests at the same time while the accounts and devices are created.
const SETUP_WIDTH: usize = 20;
/// One device in this many also tries a key that is not its own.
const IMPOSTORS: usize = 100;

/// What is broken on purpose, to prove that the run then fails.
#[derive(Clone, Copy, PartialEq)]
pub enum Fault {
    Decision,
    Device,
    Error,
}

impl FromStr for Fault {
    type Err = anyhow::Error;

    fn from_str(name: &str) -> anyhow::Result<Self> {
        Ok(match name {
            "decision" => Self::Decision,
            "device" => Self::Device,
            "error" => Self::Error,
            _ => bail!("unknown fault {name}"),
        })
    }
}

/// What a device belongs to, by the last digit of its number.
#[derive(Clone, Copy, PartialEq)]
enum Belongs {
    Person(usize),
    Group,
    Nobody,
}

fn belongs(number: usize) -> Belongs {
    match number % 10 {
        0..=3 => Belongs::Person(number % PEOPLE),
        4..=6 => Belongs::Group,
        _ => Belongs::Nobody,
    }
}

/// These are disabled before the decisions.
fn disabled(number: usize) -> bool {
    number % 50 == 9
}

struct Console {
    host: String,
    headers: Vec<(String, String)>,
}

impl Console {
    async fn call(&self, method: &str, path: &str, body: Value) -> anyhow::Result<Reply> {
        let headers: Vec<(&str, &str)> = self.headers.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        let reply = http::send(&self.host, method, &format!("/admin/v1{path}"), &headers, body.to_string().as_bytes())
            .await
            .map_err(|error| anyhow!("{method} {path}: {error}"))?;
        ensure!((200..300).contains(&reply.status), "{method} {path}: status {}", reply.status);
        Ok(reply)
    }

    async fn create(&self, path: &str, body: Value, field: &str) -> anyhow::Result<String> {
        let answer = self.call("POST", path, body).await?.expect(201).map_err(|error| anyhow!("{path}: {error}"))?;
        answer[field].as_str().map(str::to_owned).with_context(|| format!("{path}: no {field}"))
    }

    async fn page(&self, path: &str, page: usize) -> anyhow::Result<Value> {
        let path = format!("{path}?page={page}&page_size={PAGE}");
        self.call("GET", &path, Value::Null)
            .await?
            .expect(200)
            .map_err(|error| anyhow!("{path}: {error}"))
    }

    async fn devices(&self) -> anyhow::Result<HashMap<String, Value>> {
        let items = self.page("/devices", 1).await?["items"].take();
        let Value::Array(items) = items else { bail!("no list of devices") };
        Ok(items
            .into_iter()
            .filter_map(|item| Some((item["rustdesk_id"].as_str()?.to_owned(), item)))
            .collect())
    }
}

struct Lab {
    host: String,
    /// What the devices have configured as the address of the service. It is part of every proof.
    address: String,
    devices: Vec<Arc<Device>>,
}

/// Runs all jobs, a few at a time, and stops at the first failure.
async fn all<F: Future<Output = anyhow::Result<()>> + Send + 'static>(jobs: impl Iterator<Item = F>) -> anyhow::Result<()> {
    let mut running = JoinSet::new();
    for job in jobs {
        if running.len() >= SETUP_WIDTH
            && let Some(done) = running.join_next().await
        {
            done??;
        }
        running.spawn(job);
    }
    while let Some(done) = running.join_next().await {
        done??;
    }
    Ok(())
}

/// One call with an API token, as `--deploy` and `--assign` of the client make it.
async fn with_token(host: String, path: &'static str, token: String, body: Value) -> anyhow::Result<()> {
    let bearer = format!("Bearer {token}");
    let reply = http::send(&host, "POST", path, &[("Authorization", &bearer)], body.to_string().as_bytes())
        .await
        .map_err(|error| anyhow!("{path}: {error}"))?;
    ensure!(reply.status == 200, "{path}: status {}", reply.status);
    if path.ends_with("deploy") {
        ensure!(reply.expect(200) == Ok(json!({ "result": "OK" })), "{path}: a device was not enrolled");
    }
    Ok(())
}

fn person(number: usize) -> String {
    format!("load-person-{number:02}")
}

struct Accounts {
    console: Console,
    /// The sessions of the people in their clients.
    tokens: Vec<String>,
    role: String,
}

async fn set_up(lab: &Lab) -> anyhow::Result<Accounts> {
    let mut console = Console {
        host: lab.host.clone(),
        headers: Vec::new(),
    };
    let root = json!({ "username": "root", "password": PASSWORD });
    let mut first = root.clone();
    first["code"] = setting("SETUP_CODE")?.into();
    console.call("POST", "/setup", first).await?;
    let reply = console.call("POST", "/session", root).await?;
    let cookie = reply
        .header("set-cookie")
        .and_then(|cookie| cookie.split(';').next())
        .context("no session cookie")?;
    let session = reply.expect(200).map_err(|error| anyhow!("session: {error}"))?;
    let csrf = session["csrf_token"].as_str().context("no CSRF token")?;
    console.headers = vec![("Cookie".to_owned(), cookie.to_owned()), ("X-CSRF-Token".to_owned(), csrf.to_owned())];

    let token = console
        .create("/tokens", json!({ "name": "Load", "scopes": ["enroll", "assign"], "days": 1 }), "token")
        .await?;
    let operators = console.create("/user-groups", json!({ "name": "Load operators" }), "id").await?;
    let machines = console.create("/device-groups", json!({ "name": "Load machines" }), "id").await?;
    let role = console
        .create("/control-roles", json!({ "name": "Load role", "forbidden": ["keyboard", "file"] }), "id")
        .await?;
    let grant = format!("/device-groups/{machines}/user-groups/{operators}");
    console.call("PUT", &grant, Value::Null).await?;
    console
        .call("PUT", &format!("{grant}/control-role"), json!({ "control_role_id": role }))
        .await?;

    let mut tokens = Vec::new();
    for number in 0..PEOPLE {
        let account = json!({ "username": person(number), "password": PASSWORD });
        let id = console.create("/users", account.clone(), "id").await?;
        if number < OPERATORS {
            console.call("PUT", &format!("/user-groups/{operators}/members/{id}"), Value::Null).await?;
        }
        let reply = http::send(&lab.host, "POST", "/api/login", &[], account.to_string().as_bytes()).await;
        let answer = reply.and_then(|reply| reply.expect(200)).map_err(|error| anyhow!("login: {error}"))?;
        tokens.push(answer["access_token"].as_str().context("no access token")?.to_owned());
    }

    all(lab.devices.iter().map(|device| {
        let body = json!({ "id": device.id, "uuid": device.uuid, "pk": device.public_key() });
        with_token(lab.host.clone(), "/api/devices/deploy", token.clone(), body)
    }))
    .await?;
    let assigned = lab.devices.iter().filter_map(|device| {
        let mut body = json!({ "id": device.id, "uuid": device.uuid });
        match belongs(device.number) {
            Belongs::Person(number) => body["user_name"] = person(number).into(),
            Belongs::Group => body["device_group_name"] = "Load machines".into(),
            Belongs::Nobody => return None,
        }
        Some(with_token(lab.host.clone(), "/api/devices/cli", token.clone(), body))
    });
    all(assigned).await?;
    Ok(Accounts { console, tokens, role })
}

fn same(answer: &Value, wanted: &Value) -> Result<(), String> {
    if answer == wanted { Ok(()) } else { Err("wrong answer".to_owned()) }
}

async fn beat(lab: &Lab, device: &Device) -> Result<(), String> {
    let reply = http::send(&lab.host, "POST", "/api/heartbeat", &[], device.beat().to_string().as_bytes()).await?;
    same(&reply.expect(200)?, &json!({}))
}

async fn prove(lab: &Lab, device: &Device, challenge: &str) -> Result<(), String> {
    let reply = device.pending(&lab.host, &lab.address, challenge, device).await?;
    same(&reply.expect(200)?, &json!({ "strategy": null, "id_change": null, "disconnects": [] }))
}

/// The key of another device must not be accepted, however busy the service is.
async fn impostor(lab: &Lab, device: &Device) -> Result<(), String> {
    let other = lab.devices.get(device.number + 1).ok_or("no other device")?;
    let challenge = device.challenge(&lab.host).await?;
    match device.pending(&lab.host, &lab.address, &challenge, other).await?.status {
        401 => Ok(()),
        200 => Err("a wrong key was accepted".to_owned()),
        status => Err(format!("status {status}")),
    }
}

/// What a device sends at `planned`. With `signed` it also proves its key, as after its start or when something waits for it.
async fn cycle(lab: Arc<Lab>, recorder: Arc<Recorder>, device: Arc<Device>, planned: Instant, measured: bool, signed: bool) {
    recorder.started(planned);
    recorder.done("heartbeat", planned, measured, beat(&lab, &device).await);
    if !signed {
        return;
    }
    // Each of these steps waits for the answer to the one before, so its time begins there.
    let asked = Instant::now();
    match device.challenge(&lab.host).await {
        Ok(challenge) => {
            recorder.done("challenge", asked, measured, Ok(()));
            let sent = Instant::now();
            let answer = prove(&lab, &device, &challenge).await;
            recorder.done("signed request", sent, measured, answer.clone());
            if answer.is_ok() {
                recorder.done("all three steps", planned, measured, Ok(()));
            }
        }
        Err(error) => recorder.done("challenge", asked, measured, Err(error)),
    }
    if device.number.is_multiple_of(IMPOSTORS) {
        let sent = Instant::now();
        recorder.done("wrong key, two requests", sent, measured, impostor(&lab, &device).await);
    }
}

fn owned(recorder: Arc<Recorder>) -> anyhow::Result<Recorder> {
    Arc::into_inner(recorder).context("a task still holds the samples")
}

/// Every device must still be there, enrolled and verified, and the service must have seen it in this phase.
fn find_lost(lab: &Lab, recorder: &Recorder, before: &HashMap<String, Value>, after: &HashMap<String, Value>) {
    for device in &lab.devices {
        let error = match (before.get(&device.id), after.get(&device.id)) {
            (_, None) => "lost device",
            (_, Some(now)) if now["enrolled"] != true || now["verified"] != true => "device lost its enrollment",
            (Some(old), Some(now)) if old["last_seen_at"] == now["last_seen_at"] => "device was not seen",
            _ => continue,
        };
        recorder.wrong("devices", error.to_owned());
    }
    if after.len() != lab.devices.len() {
        recorder.wrong("devices", format!("{} devices instead of {}", after.len(), lab.devices.len()));
    }
}

async fn steady(lab: &Arc<Lab>, console: &Console, database: &Database, seconds: u64, signed: bool, fault: Option<Fault>) -> anyhow::Result<Phase> {
    let beats = seconds.div_ceil(INTERVAL.as_secs()) as u32;
    let recorder = Arc::new(Recorder::default());
    let before = console.devices().await?;
    let watch = Watch::start(&[SERVICE, DATABASE], Some(database)).await?;
    let begin = Instant::now() + LEAD;
    let mut devices = JoinSet::new();
    for device in &lab.devices {
        let (lab, recorder, device) = (lab.clone(), recorder.clone(), device.clone());
        devices.spawn(async move {
            let mut cycles = JoinSet::new();
            // The first interval is the start phase.
            for number in 0..=beats {
                let planned = begin + INTERVAL * number + INTERVAL.mul_f64(device.place);
                sleep_until(planned).await;
                // A new request leaves on time, also when the last one has no answer yet.
                cycles.spawn(cycle(lab.clone(), recorder.clone(), device.clone(), planned, number > 0, signed));
            }
            while let Some(done) = cycles.join_next().await {
                done?;
            }
            anyhow::Ok(())
        });
    }
    if let Some(fault) = fault {
        sleep_until(begin + INTERVAL.mul_f64(1.5)).await;
        match fault {
            Fault::Error => {
                docker(&["stop", SERVICE]).await?;
                sleep(Duration::from_secs(1)).await;
                docker(&["start", SERVICE]).await?
            }
            Fault::Device => sql("UPDATE devices SET rustdesk_id = 'gone' WHERE rustdesk_id = '700000123'").await?,
            Fault::Decision => bail!("this fault belongs to the decisions"),
        };
    }
    while let Some(done) = devices.join_next().await {
        done??;
    }
    let resources = watch.stop().await?;
    find_lost(lab, &recorder, &before, &console.devices().await?);
    let requests = if signed { 3 * DEVICES + 2 * DEVICES / IMPOSTORS } else { DEVICES } as f64 / INTERVAL.as_secs_f64();
    let notes = json!({ "requests_per_second": requests, "measured_seconds": u64::from(beats) * INTERVAL.as_secs() });
    let scenario = if signed { "a, every beat signed" } else { "a, idle" };
    Ok(owned(recorder)?.finish(scenario, resources, notes))
}

async fn healthy(host: &str) -> anyhow::Result<()> {
    let ready = async {
        while !http::send(host, "GET", "/admin/v1/health", &[], b"")
            .await
            .is_ok_and(|reply| reply.status == 200)
        {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(RESTART_PATIENCE, ready).await.context("the service did not come back")
}

async fn reconnect(lab: &Arc<Lab>, console: &Console, database: &Database) -> anyhow::Result<Phase> {
    let recorder = Arc::new(Recorder::default());
    let before = console.devices().await?;
    let stopped = Instant::now();
    docker(&["restart", SERVICE]).await?;
    healthy(&lab.host).await?;
    let away = stopped.elapsed().as_secs_f64();
    let watch = Watch::start(&[SERVICE, DATABASE], Some(database)).await?;
    let planned = Instant::now() + LEAD;
    let mut cycles = JoinSet::new();
    for device in &lab.devices {
        let (lab, recorder, device) = (lab.clone(), recorder.clone(), device.clone());
        cycles.spawn(async move {
            sleep_until(planned).await;
            cycle(lab, recorder, device, planned, true, true).await;
        });
    }
    while let Some(done) = cycles.join_next().await {
        done?;
    }
    let finished = planned.elapsed().as_secs_f64();
    let resources = watch.stop().await?;
    find_lost(lab, &recorder, &before, &console.devices().await?);
    let notes = json!({ "restart_seconds": away, "all_devices_done_seconds": finished });
    Ok(owned(recorder)?.finish("b, reconnect", resources, notes))
}

struct Case {
    question: Value,
    /// The permissions of an allowed connection, or the message of a refusal.
    wanted: Result<u64, &'static str>,
    reason: &'static str,
}

/// The cases of management/contracts/admission.md, mixed in the same way in each round.
fn case(lab: &Lab, tokens: &[String], round: usize, slot: usize) -> anyhow::Result<Case> {
    /// keyboard is action 0 and file is action 3, with two bits for each and 1 for off.
    const RESTRICTED: u64 = 1 | (1 << 6);
    let turn = round * DECISIONS + slot;
    let pick = |fits: fn(usize) -> bool| {
        let fitting: Vec<&Arc<Device>> = lab.devices.iter().filter(|device| fits(device.number)).collect();
        fitting.get(turn % fitting.len().max(1)).copied().context("no device fits")
    };
    let (device, caller, kind, wanted, reason) = match slot {
        0..40 => {
            let device = pick(|number| matches!(belongs(number), Belongs::Person(_)))?;
            (Some(device), Some(device.number % PEOPLE), "desktop", Ok(0), "owner")
        }
        40..60 => (
            Some(pick(|number| belongs(number) == Belongs::Group)?),
            Some(turn % OPERATORS),
            "desktop",
            Ok(RESTRICTED),
            "role",
        ),
        60..70 => (
            Some(pick(|number| belongs(number) == Belongs::Group)?),
            Some(turn % OPERATORS),
            "file_transfer",
            Err(NOT_ALLOWED),
            "role_forbids",
        ),
        70..85 => {
            let device = pick(|number| belongs(number) == Belongs::Nobody && !disabled(number))?;
            (Some(device), Some(turn % PEOPLE), "desktop", Err(NOT_ALLOWED), "no_grant")
        }
        85..90 => (Some(pick(disabled)?), Some(turn % PEOPLE), "desktop", Err(NOT_ALLOWED), "device_disabled"),
        90..95 => (None, Some(turn % PEOPLE), "desktop", Err(NOT_ALLOWED), "unknown_device"),
        _ => (Some(pick(|number| !disabled(number))?), None, "desktop", Err(SIGN_IN), "signed_out"),
    };
    let token = match caller {
        Some(number) => tokens.get(number).context("no such person")?.clone(),
        None => format!("synthetic unknown token {turn}"),
    };
    let target = device.map_or_else(|| format!("8{turn:08}"), |device| device.id.clone());
    let question = json!({
        "target": target, "token": token, "request": "punch_hole", "connection_type": kind, "transport": "tcp",
        "address": format!("198.51.100.{}", slot + 1),
    });
    Ok(Case { question, wanted, reason })
}

fn check(case: &Case, answer: &Value) -> Result<(), String> {
    let right = match case.wanted {
        Ok(permissions) => answer["decision"] == "allow" && answer["control_permissions"] == permissions && answer["audit_ref"].is_string(),
        Err(message) => *answer == json!({ "decision": "deny", "message": message }),
    };
    if right { Ok(()) } else { Err(format!("wrong decision for {}", case.reason)) }
}

async fn decisions(lab: &Arc<Lab>, accounts: &Accounts, database: &Database, rounds: usize, fault: Option<Fault>) -> anyhow::Result<Phase> {
    let console = &accounts.console;
    let known = console.devices().await?;
    for device in lab.devices.iter().filter(|device| disabled(device.number)) {
        let id = known.get(&device.id).and_then(|device| device["id"].as_str()).context("a device is missing")?;
        console.call("PATCH", &format!("/devices/{id}"), json!({ "disabled": true })).await?;
    }
    if fault == Some(Fault::Decision) {
        // The role no longer forbids files, but the expected decisions stay.
        let open = json!({ "name": "Load role", "forbidden": ["keyboard"] });
        console.call("PATCH", &format!("/control-roles/{}", accounts.role), open).await?;
    }
    let bearer = format!("Bearer {}", setting("PROTEODESK_SERVICE_SECRET")?);
    let recorder = Arc::new(Recorder::default());
    let watch = Watch::start(&[SERVICE, DATABASE], Some(database)).await?;
    let begin = Instant::now() + LEAD;
    let mut asked = JoinSet::new();
    let mut expected: BTreeMap<&str, i64> = BTreeMap::new();
    for round in 0..rounds {
        for slot in 0..DECISIONS {
            let case = case(lab, &accounts.tokens, round, slot)?;
            *expected.entry(case.reason).or_default() += 1;
            let (host, bearer, recorder) = (lab.host.clone(), bearer.clone(), recorder.clone());
            let planned = begin + ROUND * round as u32;
            asked.spawn(async move {
                let body = case.question.to_string();
                sleep_until(planned).await;
                recorder.started(planned);
                let reply = http::send(&host, "POST", "/internal/v1/admission", &[("Authorization", &bearer)], body.as_bytes()).await;
                let time = planned.elapsed();
                let result = reply.and_then(|reply| reply.expect(200)).and_then(|answer| check(&case, &answer));
                recorder.done("decision", planned, true, result);
                time > HBBS_WAITS
            });
        }
    }
    let mut late = 0;
    while let Some(done) = asked.join_next().await {
        late += u64::from(done?);
    }
    let resources = watch.stop().await?;

    // The answer does not tell the reason of a refusal, but the log does. Repeated requests share one record.
    let mut logged: BTreeMap<String, i64> = BTreeMap::new();
    for page in 1.. {
        let answer = console.page("/connections", page).await?;
        let items = answer["items"].as_array().context("no connection log")?;
        for item in items {
            *logged.entry(item["reason"].as_str().unwrap_or_default().to_owned()).or_default() += item["attempts"].as_i64().unwrap_or_default();
        }
        if items.is_empty() {
            break;
        }
    }
    if logged != expected.iter().map(|(reason, count)| ((*reason).to_owned(), *count)).collect() {
        recorder.wrong("connection log", format!("{logged:?} instead of {expected:?}"));
    }
    let notes = json!({ "rounds": rounds, "at_the_same_time": DECISIONS, "later_than_hbbs_waits": late });
    Ok(owned(recorder)?.finish("c, decisions", resources, notes))
}

pub async fn run(fault: Option<Fault>) -> anyhow::Result<Vec<Phase>> {
    let lab = Arc::new(Lab {
        host: setting("LOAD_HOST")?,
        address: setting("PROTEODESK_PUBLIC_ADDRESS")?,
        devices: (0..DEVICES).map(|number| Device::new(number).map(Arc::new)).collect::<Result<_, _>>()?,
    });
    healthy(&lab.host).await?;
    let seconds: u64 = setting("LOAD_SECONDS")?.parse().context("LOAD_SECONDS")?;
    let accounts = set_up(&lab).await?;
    let database = Database::watch().await?;
    // The first proof of a device verifies it, and only a verified device costs all questions of a heartbeat.
    let mut phases = vec![steady(&lab, &accounts.console, &database, seconds, true, None).await?];
    match fault {
        Some(Fault::Decision) => phases.push(decisions(&lab, &accounts, &database, 1, fault).await?),
        Some(_) => phases.push(steady(&lab, &accounts.console, &database, seconds, false, fault).await?),
        None => {
            phases.push(steady(&lab, &accounts.console, &database, seconds, false, None).await?);
            for _ in 0..RESTARTS {
                phases.push(reconnect(&lab, &accounts.console, &database).await?);
            }
            phases.push(decisions(&lab, &accounts, &database, ROUNDS, None).await?);
        }
    }
    Ok(phases)
}
