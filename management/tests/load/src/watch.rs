//! Memory and CPU of the containers and the runner, and the connections and statements of the database.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval};

pub const SERVICE: &str = "proteodesk-load-service";
pub const DATABASE: &str = "proteodesk-load-database";
pub const RELAY: &str = "proteodesk-load-relay";

const SAMPLE: Duration = Duration::from_millis(100);
const MEBIBYTE: f64 = 1024.0 * 1024.0;
/// USER_HZ of Linux on x86-64.
const TICKS_PER_SECOND: f64 = 100.0;

pub async fn docker(arguments: &[&str]) -> anyhow::Result<String> {
    let done = Command::new("docker").args(arguments).output().await?;
    if !done.status.success() {
        bail!("docker {arguments:?}: {}", String::from_utf8_lossy(&done.stderr));
    }
    Ok(String::from_utf8(done.stdout)?.trim().to_owned())
}

pub async fn sql(statement: &str) -> anyhow::Result<String> {
    docker(&["exec", DATABASE, "psql", "-qAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", statement]).await
}

struct Container {
    name: String,
    cgroup: PathBuf,
}

impl Container {
    async fn find(name: &str) -> anyhow::Result<Self> {
        let pid = docker(&["inspect", "-f", "{{.State.Pid}}", name]).await?;
        let line = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))?;
        let path = line.trim().strip_prefix("0::/").context("the runner does not use cgroup v2")?;
        Ok(Self {
            name: name.to_owned(),
            cgroup: PathBuf::from("/sys/fs/cgroup").join(path),
        })
    }

    fn sum(&self, file: &str, names: &[&str]) -> anyhow::Result<u64> {
        let text = std::fs::read_to_string(self.cgroup.join(file))?;
        let values = text.lines().filter_map(|line| line.split_once(' ')).filter(|(name, _)| names.contains(name));
        values.map(|(_, value)| Ok(value.parse::<u64>()?)).sum()
    }

    fn cpu(&self) -> anyhow::Result<u64> {
        self.sum("cpu.stat", &["usage_usec"])
    }

    /// Without the page cache, which the system takes back when it needs it.
    fn memory(&self) -> anyhow::Result<u64> {
        self.sum("memory.stat", &["anon", "shmem"])
    }
}

/// Connections that the system of this container dropped because the program had not yet taken the ones before. The other
/// side tries again after a second.
async fn dropped(name: &str) -> anyhow::Result<u64> {
    let pid = docker(&["inspect", "-f", "{{.State.Pid}}", name]).await?;
    let text = std::fs::read_to_string(format!("/proc/{pid}/net/netstat"))?;
    let mut lines = text.lines().filter(|line| line.starts_with("TcpExt:"));
    let (names, values) = (lines.next().context("no names")?, lines.next().context("no values")?);
    let place = names.split(' ').position(|name| name == "ListenOverflows").context("no ListenOverflows")?;
    Ok(values.split(' ').nth(place).context("no value")?.parse()?)
}

/// Busy and all ticks of the runner.
fn machine() -> anyhow::Result<(f64, f64)> {
    const IDLE: [usize; 2] = [3, 4];
    /// The later fields are parts of the first ones.
    const FIELDS: usize = 8;
    let text = std::fs::read_to_string("/proc/stat")?;
    let line = text.lines().next().context("/proc/stat is empty")?;
    let ticks: Vec<f64> = line.split_whitespace().skip(1).take(FIELDS).map(str::parse).collect::<Result<_, _>>()?;
    let idle: f64 = IDLE.iter().filter_map(|index| ticks.get(*index)).sum();
    let all: f64 = ticks.iter().sum();
    Ok((all - idle, all))
}

/// CPU seconds of this program.
fn own() -> anyhow::Result<f64> {
    /// utime and stime, counted after the name of the program.
    const TIMES: [usize; 2] = [11, 12];
    let text = std::fs::read_to_string("/proc/self/stat")?;
    let (_, rest) = text.rsplit_once(") ").context("/proc/self/stat is not readable")?;
    let fields: Vec<&str> = rest.split(' ').collect();
    let ticks: f64 = TIMES.iter().filter_map(|index| fields.get(*index)?.parse::<f64>().ok()).sum();
    Ok(ticks / TICKS_PER_SECOND)
}

#[derive(Default)]
struct Connections {
    samples: u64,
    open: u64,
    active: u64,
}

/// One psql that reports the connections of the service all the time.
pub struct Database {
    peak: Arc<Mutex<Connections>>,
    _psql: Child,
}

impl Database {
    pub async fn watch() -> anyhow::Result<Self> {
        const QUESTION: &[u8] = b"SELECT count(*), count(*) FILTER (WHERE state <> 'idle') FROM pg_stat_activity \
            WHERE backend_type = 'client backend' AND application_name <> 'psql' \\watch 0.2\n";
        sql("CREATE EXTENSION IF NOT EXISTS pg_stat_statements").await?;
        let mut psql = Command::new("docker")
            .args(["exec", "-i", DATABASE, "psql", "-qAtU", "postgres"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        psql.stdin.as_mut().context("psql has no input")?.write_all(QUESTION).await?;
        let mut lines = BufReader::new(psql.stdout.take().context("psql has no output")?).lines();
        let peak = Arc::new(Mutex::new(Connections::default()));
        let shared = peak.clone();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let numbers = line.split_once('|').and_then(|(open, active)| Some((open.parse().ok()?, active.parse().ok()?)));
                if let Some((open, active)) = numbers {
                    let mut peak = shared.lock().unwrap_or_else(PoisonError::into_inner);
                    peak.samples += 1;
                    peak.open = peak.open.max(open);
                    peak.active = peak.active.max(active);
                }
            }
        });
        Ok(Self { peak, _psql: psql })
    }

    async fn start(&self) -> anyhow::Result<()> {
        sql("SELECT pg_stat_statements_reset()").await?;
        *self.peak.lock().unwrap_or_else(PoisonError::into_inner) = Connections::default();
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<Value> {
        let connections = {
            let peak = self.peak.lock().unwrap_or_else(PoisonError::into_inner);
            anyhow::ensure!(peak.samples > 0, "the connections of the database were not counted");
            json!({ "samples": peak.samples, "open": peak.open, "active": peak.active })
        };
        let statements = sql("SELECT coalesce(json_agg(s), '[]') FROM (SELECT calls, round(total_exec_time) AS total_ms, \
             round(mean_exec_time::numeric, 3) AS mean_ms, round(max_exec_time::numeric, 1) AS max_ms, left(regexp_replace(query, '\\s+', ' ', 'g'), 110) AS statement \
             FROM pg_stat_statements ORDER BY total_exec_time DESC LIMIT 6) s")
        .await?;
        Ok(json!({ "connections": connections, "statements": serde_json::from_str::<Value>(&statements)? }))
    }
}

struct Reading {
    at: Instant,
    cpu: Vec<u64>,
    machine: (f64, f64),
    own: f64,
}

impl Reading {
    fn take(containers: &[Container]) -> anyhow::Result<Self> {
        Ok(Self {
            at: Instant::now(),
            cpu: containers.iter().map(Container::cpu).collect::<Result<_, _>>()?,
            machine: machine()?,
            own: own()?,
        })
    }
}

/// From `start` to `stop` no container may restart, because its counters begin again.
pub struct Watch<'a> {
    containers: Arc<Vec<Container>>,
    database: Option<&'a Database>,
    before: Reading,
    dropped: u64,
    peaks: Arc<Mutex<Vec<u64>>>,
    sampler: JoinHandle<()>,
}

impl<'a> Watch<'a> {
    pub async fn start(names: &[&str], database: Option<&'a Database>) -> anyhow::Result<Self> {
        let mut containers = Vec::new();
        for name in names {
            containers.push(Container::find(name).await?);
        }
        if let Some(database) = database {
            database.start().await?;
        }
        let containers = Arc::new(containers);
        let peaks = Arc::new(Mutex::new(vec![0; containers.len()]));
        let (watched, shared) = (containers.clone(), peaks.clone());
        let sampler = tokio::spawn(async move {
            let mut tick = interval(SAMPLE);
            loop {
                tick.tick().await;
                let mut peaks = shared.lock().unwrap_or_else(PoisonError::into_inner);
                for (peak, container) in peaks.iter_mut().zip(watched.iter()) {
                    // A container that is gone gives no reading. `stop` reports that.
                    *peak = container.memory().map_or(*peak, |now| now.max(*peak));
                }
            }
        });
        let dropped = dropped(names.first().context("nothing to watch")?).await?;
        let before = Reading::take(&containers)?;
        Ok(Self {
            containers,
            database,
            before,
            dropped,
            peaks,
            sampler,
        })
    }

    pub async fn stop(self) -> anyhow::Result<Value> {
        self.sampler.abort();
        let after = Reading::take(&self.containers).context("a container stopped while it was measured")?;
        let seconds = (after.at - self.before.at).as_secs_f64();
        let peaks = self.peaks.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let containers = self.containers.iter().zip(peaks).zip(after.cpu.iter().zip(&self.before.cpu));
        let containers: Vec<Value> = containers
            .map(|((container, peak), (end, start))| {
                let cores = end.saturating_sub(*start) as f64 / 1_000_000.0 / seconds;
                json!({ "name": container.name, "cores": cores, "peak_mib": peak as f64 / MEBIBYTE })
            })
            .collect();
        let dropped = match self.containers.first() {
            Some(container) => dropped(&container.name).await?.saturating_sub(self.dropped),
            None => 0,
        };
        let database = match self.database {
            Some(database) => database.stop().await?,
            None => Value::Null,
        };
        Ok(json!({
            "seconds": seconds,
            "containers": containers,
            "dropped_connections": dropped,
            "runner_busy_percent": 100.0 * (after.machine.0 - self.before.machine.0) / (after.machine.1 - self.before.machine.1),
            "program_cores": (after.own - self.before.own) / seconds,
            "database": database,
        }))
    }
}
