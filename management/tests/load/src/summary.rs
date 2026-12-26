//! The reports of all runs as tables. Each cell is the middle run, with the lowest and the highest one behind it.

use std::collections::BTreeMap;

use anyhow::Context;
use serde_json::Value;

/// All values of one row and column, one for each run.
type Table = BTreeMap<String, Vec<(&'static str, Vec<f64>)>>;

const TIMES: [&str; 5] = ["p50", "p95", "p99", "max", "over 1 s"];

fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else if value.abs() < 10.0 {
        format!("{value:.2}")
    } else {
        format!("{value:.1}")
    }
}

fn cell(values: &[f64]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let (Some(low), Some(middle), Some(high)) = (sorted.first(), sorted.get(sorted.len() / 2), sorted.last()) else {
        return "-".to_owned();
    };
    if low == high {
        number(*low)
    } else {
        format!("{} ({} to {})", number(*middle), number(*low), number(*high))
    }
}

fn add(table: &mut Table, row: &str, column: &'static str, value: Option<f64>) {
    let columns = table.entry(row.to_owned()).or_default();
    let place = columns.iter().position(|(name, _)| *name == column).unwrap_or_else(|| {
        columns.push((column, Vec::new()));
        columns.len() - 1
    });
    if let Some((_, values)) = columns.get_mut(place) {
        values.extend(value);
    }
}

fn draw(title: &str, table: &Table) -> String {
    let Some(first) = table.values().next() else { return String::new() };
    let names: Vec<&str> = first.iter().map(|(name, _)| *name).collect();
    let mut text = format!("\n### {title}\n\n| | {} |\n|---|{}\n", names.join(" | "), "---|".repeat(names.len()));
    for (row, columns) in table {
        let cells: Vec<String> = columns.iter().map(|(_, values)| cell(values)).collect();
        text += &format!("| {row} | {} |\n", cells.join(" | "));
    }
    text
}

fn errors(row: &Value) -> f64 {
    let counts = row["errors"].as_object().into_iter().flat_map(|errors| errors.values());
    counts.filter_map(Value::as_u64).sum::<u64>() as f64
}

pub fn markdown(files: &[&str]) -> anyhow::Result<String> {
    let (mut times, mut resources) = (Table::new(), Table::new());
    let mut notes = String::new();
    let mut statements = BTreeMap::new();
    for file in files {
        let phases: Vec<Value> = serde_json::from_slice(&std::fs::read(file).with_context(|| (*file).to_owned())?)?;
        for phase in &phases {
            let scenario = phase["scenario"].as_str().context("no scenario")?;
            for row in phase["rows"].as_array().context("no rows")? {
                let name = format!("{scenario}: {}", row["kind"].as_str().unwrap_or_default());
                add(&mut times, &name, "runs", None);
                add(&mut times, &name, "requests", row["measured"].as_f64());
                for time in TIMES {
                    add(&mut times, &name, time, row["times"][time].as_f64());
                }
                add(&mut times, &name, "errors", Some(errors(row)));
                notes += &row["errors"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(error, count)| format!("- {name}: {error}: {count}\n"))
                    .collect::<String>();
            }
            let used = &phase["resources"];
            for container in used["containers"].as_array().context("no containers")? {
                let name = format!("{scenario}: {}", container["name"].as_str().unwrap_or_default());
                add(&mut resources, &name, "CPU cores", container["cores"].as_f64());
                add(&mut resources, &name, "peak memory MiB", container["peak_mib"].as_f64());
                add(&mut resources, &name, "runner busy %", used["runner_busy_percent"].as_f64());
                add(&mut resources, &name, "cores of this program", used["program_cores"].as_f64());
                add(&mut resources, &name, "program late p99 ms", phase["program_delay"]["p99"].as_f64());
                add(&mut resources, &name, "connections dropped", used["dropped_connections"].as_f64());
                add(&mut resources, &name, "DB connections", used["database"]["connections"]["open"].as_f64());
                add(&mut resources, &name, "busy DB connections", used["database"]["connections"]["active"].as_f64());
            }
            notes += &format!("- {scenario}: {}\n", phase["notes"]);
            if let Some(list) = used["database"]["statements"].as_array() {
                statements.entry(scenario.to_owned()).or_insert_with(|| list.clone());
            }
        }
    }
    for columns in times.values_mut() {
        let runs = columns.iter().find(|(name, _)| *name == "requests").map_or(0, |(_, values)| values.len());
        if let Some((_, values)) = columns.first_mut() {
            values.push(runs as f64);
        }
    }
    let mut text = draw("Times in ms since the planned time", &times) + &draw("Resources", &resources);
    text += &format!("\n### Each run\n\n{notes}\n### Statements with the most time in the database, first run\n");
    for (scenario, list) in statements {
        text += &format!("\n{scenario}\n\n| calls | total ms | mean ms | max ms | statement |\n|---|---|---|---|---|\n");
        for item in list {
            let statement = item["statement"].as_str().unwrap_or_default().replace('|', "\\|");
            text += &format!(
                "| {} | {} | {} | {} | `{statement}` |\n",
                item["calls"], item["total_ms"], item["mean_ms"], item["max_ms"]
            );
        }
    }
    Ok(text)
}
