//! What a phase measured, and what went wrong in it.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

#[derive(Default)]
struct Samples {
    times: Vec<Duration>,
    /// Correct answers of the start phase, which are not in the times.
    start: u64,
    errors: BTreeMap<String, u64>,
}

#[derive(Default)]
pub struct Recorder {
    kinds: Mutex<BTreeMap<&'static str, Samples>>,
    delays: Mutex<Vec<Duration>>,
}

pub struct Phase {
    pub view: Value,
    pub errors: Vec<String>,
}

fn milliseconds(time: Duration) -> f64 {
    (time.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

/// Nearest rank: the time within which this part of the sorted times stayed.
fn percentile(times: &[Duration], part: f64) -> Option<f64> {
    let rank = (part * times.len() as f64).ceil() as usize;
    times.get(rank.saturating_sub(1)).copied().map(milliseconds)
}

fn times(mut times: Vec<Duration>) -> Value {
    times.sort_unstable();
    json!({
        "p50": percentile(&times, 0.50), "p95": percentile(&times, 0.95), "p99": percentile(&times, 0.99),
        "max": times.last().copied().map(milliseconds), "over 1 s": times.iter().filter(|time| time.as_secs() >= 1).count(),
    })
}

impl Recorder {
    /// Counts the time since `planned`, not since the request really left, so that a stalled server is not hidden.
    pub fn done(&self, kind: &'static str, planned: Instant, measured: bool, result: Result<(), String>) {
        let time = planned.elapsed();
        let mut kinds = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        let samples = kinds.entry(kind).or_default();
        match result {
            Ok(()) if measured => samples.times.push(time),
            Ok(()) => samples.start += 1,
            Err(error) => *samples.errors.entry(error).or_default() += 1,
        }
    }

    /// How late this program itself was. It has to stay small against the times that it reports.
    pub fn started(&self, planned: Instant) {
        self.delays.lock().unwrap_or_else(PoisonError::into_inner).push(planned.elapsed());
    }

    /// Something that must not be, without a time.
    pub fn wrong(&self, kind: &'static str, error: String) {
        self.done(kind, Instant::now(), false, Err(error));
    }

    pub fn finish(self, scenario: &str, resources: Value, notes: Value) -> Phase {
        let mut errors = Vec::new();
        let mut rows = Vec::new();
        for (kind, samples) in self.kinds.into_inner().unwrap_or_else(PoisonError::into_inner) {
            errors.extend(samples.errors.iter().map(|(error, count)| format!("{scenario}, {kind}: {error} ({count})")));
            rows.push(json!({
                "kind": kind, "measured": samples.times.len(), "start_phase": samples.start, "errors": samples.errors, "times": times(samples.times),
            }));
        }
        let delay = times(self.delays.into_inner().unwrap_or_else(PoisonError::into_inner));
        let view = json!({ "scenario": scenario, "rows": rows, "program_delay": delay, "resources": resources, "notes": notes });
        println!("{view}");
        Phase { view, errors }
    }
}
