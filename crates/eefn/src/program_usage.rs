//! Which programs use the memory and the processor: names and amounts, never
//! what is open in them. Part of `application.control`, under its permission.
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// The processor is measured between two looks.
const BETWEEN: Duration = Duration::from_millis(600);

#[derive(Clone, Debug, Default, PartialEq)]
struct Program {
    name: String,
    processes: usize,
    memory_bytes: u64,
    /// Of the whole processor.
    cpu_percent: f64,
}

/// One line for each name, the ones that use the most first, by memory and by
/// processor.
fn grouped(processes: impl Iterator<Item = (String, u64, f64)>, top: usize) -> [Vec<Program>; 2] {
    let mut programs = BTreeMap::<String, Program>::new();
    for (name, memory, cpu) in processes {
        let name = name
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect::<String>();
        let program = programs.entry(name.to_lowercase()).or_default();
        program.name = name;
        program.processes += 1;
        program.memory_bytes = program.memory_bytes.saturating_add(memory);
        program.cpu_percent += cpu;
    }
    let mut memory = programs.into_values().collect::<Vec<_>>();
    let mut cpu = memory.clone();
    memory.sort_by_key(|program| std::cmp::Reverse(program.memory_bytes));
    cpu.retain(|program| program.cpu_percent >= 0.5);
    cpu.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent));
    memory.truncate(top);
    cpu.truncate(top);
    [memory, cpu]
}

/// Blocks for a moment. `shown` gets the path of each program.
pub fn report(top: usize, shown: impl Fn(&str) -> bool) -> Result<Value> {
    let kind = ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .with_exe(UpdateKind::OnlyIfNotSet);
    let mut system = System::new();
    system.refresh_memory();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    std::thread::sleep(BETWEEN);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    let threads = std::thread::available_parallelism().map_or(1, usize::from) as f64;
    let (mut hidden, mut list) = (0_usize, Vec::new());
    for process in system.processes().values() {
        // Linux lists the threads of a program beside it.
        if process.thread_kind().is_some() {
            continue;
        }
        let path = process.exe().map(|exe| exe.to_string_lossy());
        if !shown(path.as_deref().unwrap_or("")) {
            hidden += 1;
            continue;
        }
        list.push((
            process.name().to_string_lossy().into_owned(),
            process.memory(),
            f64::from(process.cpu_usage()) / threads,
        ));
    }
    let [memory, cpu] = grouped(list.into_iter(), top).map(|programs| {
        let programs = programs.into_iter().map(|program| {
            json!({"name": program.name, "processes": program.processes,
                "memory_bytes": program.memory_bytes,
                "cpu_percent": (program.cpu_percent * 10.0).round() / 10.0})
        });
        programs.collect::<Vec<_>>()
    });
    Ok(
        json!({"schema_version": 1, "report_type": "program_usage", "by_memory": memory,
        "by_cpu": cpu, "hidden_processes": hidden, "memory_used_bytes": system.used_memory(),
        "memory_total_bytes": system.total_memory()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_one_line_each_and_the_biggest_first() {
        let list = [
            ("chrome.exe", 300, 1.0),
            ("Game.exe", 500, 40.0),
            ("Chrome.exe", 400, 2.0),
            ("idle.exe", 10, 0.0),
        ];
        let list = list.map(|(name, memory, cpu)| (name.to_owned(), memory, cpu));
        let [memory, cpu] = grouped(list.into_iter(), 2);
        let names = |of: &[Program]| of.iter().map(|p| p.name.to_lowercase()).collect::<Vec<_>>();
        assert_eq!(names(&memory), ["chrome.exe", "game.exe"]);
        assert_eq!((memory[0].processes, memory[0].memory_bytes), (2, 700));
        assert_eq!(names(&cpu), ["game.exe", "chrome.exe"]);
    }

    #[test]
    fn this_program_is_found_and_what_may_not_be_shown_is_only_counted() {
        let all = report(50, |_| true).unwrap();
        assert!(!all["by_memory"].as_array().unwrap().is_empty());
        assert!(all["memory_total_bytes"].as_u64() > all["by_memory"][0]["memory_bytes"].as_u64());
        let none = report(5, |_| false).unwrap();
        assert!(none["by_memory"].as_array().unwrap().is_empty());
        assert!(none["hidden_processes"].as_u64() > Some(0));
    }
}
