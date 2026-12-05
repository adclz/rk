// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Reporting for `rk test`: execution is [`crate::test_host`]'s, this is
//! presentation, in three output shapes. The records are
//! [`debug_format::test_report`]'s, so a tool that runs the module
//! elsewhere renders through the same functions. Results stream as they
//! happen.

use std::path::Path;
use std::time::Duration;

use debug_format::test_report::{Frame, ReportLine, Status, Summary, TestRecord};
use yansi::Paint;

use crate::cli::OutputFormat;
use crate::ui;

/// `file:line` suffix for a test, empty when the manifest has no position.
fn loc_suffix(record: &TestRecord) -> String {
    match (&record.file, record.line) {
        (Some(file), Some(line)) if !file.is_empty() && line > 0 => format!(" ({file}:{line})"),
        _ => String::new(),
    }
}

/// One call of a failure's backtrace: `Scale (main.st:7:5)`, as far as the
/// line tables place it.
fn frame_text(frame: &Frame) -> String {
    match (&frame.file, frame.line, frame.column) {
        (Some(file), Some(line), Some(column)) => {
            format!("{} ({file}:{line}:{column})", frame.function)
        }
        (Some(file), Some(line), None) => format!("{} ({file}:{line})", frame.function),
        _ => frame.function.clone(),
    }
}

/// What a failed test wrote, as the recap shows it under the test: a
/// heading, then each line indented under it.
fn output_block(output: &str) -> Vec<String> {
    let mut block = vec![format!("             {}", "output:".dim())];
    block.extend(output.lines().map(|line| format!("               {line}")));
    block
}

/// What a failed test wrote, on the line of its failure: in quotes, with
/// the line breaks escaped.
fn output_inline(output: &str) -> String {
    format!(" [output: \"{}\"]", output.escape_debug())
}

fn fmt_duration(d: Duration) -> String {
    let us = d.as_micros();
    if us < 1_000 {
        format!("{us}µs")
    } else if us < 1_000_000 {
        format!("{:.1}ms", us as f64 / 1_000.0)
    } else {
        format!("{:.2}s", us as f64 / 1_000_000.0)
    }
}

/// Run the tests of the component at `wasm_path`, with the components
/// beside it, and report them. Returns the failure count.
pub fn run_tests(
    wasm_path: &Path,
    filter: Option<&str>,
    timeout: Option<Duration>,
    format: OutputFormat,
) -> usize {
    let read = std::fs::read(wasm_path)
        .map_err(|e| format!("reading {}: {e}", wasm_path.display()))
        .and_then(|wasm| Ok((wasm, beside_of(wasm_path)?)));
    let (wasm, beside) = match read {
        Ok(read) => read,
        Err(e) => {
            ui::error(e);
            return 1;
        }
    };
    announce(wasm_path, format);

    let total_start = std::time::Instant::now();
    let mut failures = Vec::new();
    let mut passed = 0;
    let run = crate::test_host::run_each(&wasm, &beside, filter, timeout, |record| {
        report_one(record, format);
        if record.status == Status::Fail {
            failures.push(record.clone());
        } else {
            passed += 1;
        }
    });
    let total_elapsed = total_start.elapsed();

    match run {
        Ok(_) => summarize(
            Summary {
                total: passed + failures.len(),
                passed,
                failed: failures.len(),
            },
            &failures,
            total_elapsed,
            format,
        ),
        Err(e) => {
            ui::error(format!("the test run did not finish: {e:#}"));
            1
        }
    }
}

/// The libraries' components beside the component at `wasm_path`, in
/// `components/`, each in the folder named after its library: those the
/// build wrote there, which a runtime runs beside it.
pub fn beside_of(wasm_path: &Path) -> Result<Vec<crate::test_host::Beside>, String> {
    let folder = wasm_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("components");
    let unread = |e: std::io::Error| format!("reading {}: {e}", folder.display());
    if !folder.is_dir() {
        return Ok(Vec::new());
    }
    let mut beside = Vec::new();
    for entry in std::fs::read_dir(&folder).map_err(unread)? {
        let path = entry.map_err(unread)?.path();
        let Some(wasm) = crate::component::the_one_wasm(&path)? else {
            continue;
        };
        let library = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bytes = std::fs::read(&wasm).map_err(|e| format!("reading {}: {e}", wasm.display()))?;
        beside.push(crate::test_host::Beside { library, bytes });
    }
    beside.sort_by(|a, b| a.library.cmp(&b.library));
    Ok(beside)
}

/// Say what is about to run, in the human format only.
pub fn announce(wasm_path: &Path, format: OutputFormat) {
    if format == OutputFormat::Full {
        println!("{}  {}", "    Running".dim(), wasm_path.display());
    }
}

/// The recap once every test has been reported. Returns the failure count;
/// a run with no tests counts as one failure, not as a green build.
pub fn summarize(
    summary: Summary,
    failures: &[TestRecord],
    total_elapsed: Duration,
    format: OutputFormat,
) -> usize {
    if summary.total == 0 {
        if format == OutputFormat::JsonLines {
            print_json(&ReportLine::Summary(summary));
        } else {
            println!("No test functions found");
        }
        return 1;
    }

    match format {
        OutputFormat::Full => {
            let rule = "────────────────────────────────────────────────────────────";
            println!("{}", rule.dim());
            if !failures.is_empty() {
                println!("     {}:", "Failures".bold().red());
                for f in failures {
                    println!(
                        "        {} {}{}: {}",
                        "FAIL".red(),
                        f.name,
                        loc_suffix(f).dim(),
                        f.reason.as_deref().unwrap_or_default().bold()
                    );
                    for frame in &f.backtrace {
                        println!("             {} {}", "at".dim(), frame_text(frame));
                    }
                    for line in f.output.as_deref().map(output_block).unwrap_or_default() {
                        println!("{line}");
                    }
                }
                println!("{}", rule.dim());
            }
            let passed = if summary.failed == 0 {
                format!("{} passed", summary.passed).green().to_string()
            } else {
                format!("{} passed", summary.passed)
            };
            let failed = if summary.failed == 0 {
                format!("{} failed", summary.failed).green().to_string()
            } else {
                format!("{} failed", summary.failed).red().to_string()
            };
            println!(
                "    {} {} {} tests run: {}, {}",
                "Summary".dim(),
                format!("[{:>7}]", fmt_duration(total_elapsed)).dim(),
                summary.total,
                passed,
                failed,
            );
        }
        // Failure reasons were already inline on the FAIL lines.
        OutputFormat::Concise => {
            println!(
                "summary: {} run, {} passed, {} failed",
                summary.total, summary.passed, summary.failed
            );
        }
        OutputFormat::JsonLines => print_json(&ReportLine::Summary(summary)),
    }

    summary.failed
}

/// Print one NDJSON record to stdout.
pub fn print_json<T: serde::Serialize>(record: &T) {
    if let Ok(json) = serde_json::to_string(record) {
        println!("{json}");
    }
}

/// Render one finished test.
pub fn report_one(r: &TestRecord, format: OutputFormat) {
    let name = &r.name;
    match format {
        OutputFormat::Full => {
            let tag = if r.passed() {
                "PASS".green().to_string()
            } else {
                "FAIL".red().to_string()
            };
            println!(
                "        {} {} {}",
                tag,
                format!(
                    "[{:>7}]",
                    fmt_duration(Duration::from_micros(r.duration_us))
                )
                .dim(),
                name,
            );
        }
        // Reason inline, no durations/decoration — line-stable for agents.
        OutputFormat::Concise => match &r.reason {
            None => println!("PASS {name}"),
            Some(reason) => {
                // One line still: the calls, innermost first.
                let calls: Vec<String> = r.backtrace.iter().map(frame_text).collect();
                let at = match calls.is_empty() {
                    true => String::new(),
                    false => format!(" [at {}]", calls.join(" < ")),
                };
                let output = r.output.as_deref().map(output_inline).unwrap_or_default();
                println!(
                    "FAIL {name}{}: {}{at}{output}",
                    loc_suffix(r),
                    reason.replace('\n', " ")
                )
            }
        },
        // The report's own shape, forwarded unchanged.
        OutputFormat::JsonLines => print_json(&ReportLine::Test(r.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failed test's output stands under its failure, one line of its own
    /// for each it wrote, and on the failure's line in the concise format,
    /// where a line break would end the record.
    #[test]
    fn a_failure_shows_what_the_test_wrote() {
        yansi::disable();
        assert_eq!(
            output_block("pump started\nvalve \"A\" open\n"),
            [
                "             output:",
                "               pump started",
                "               valve \"A\" open",
            ]
        );
        assert_eq!(
            output_inline("pump started\nvalve \"A\" open\n"),
            r#" [output: "pump started\nvalve \"A\" open\n"]"#
        );
    }
}
