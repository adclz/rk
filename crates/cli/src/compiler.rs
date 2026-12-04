// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use std::io::Write;

use db::RootDatabase;
use hir::hir_def::semantic_index::semantic_index;

use crate::diagnostics::{DiagnosticReporter, collect_diagnostics};
use crate::ui;

/// Where an internal compiler error should be reported.
const ISSUES_URL: &str = "https://github.com/adclz/rk/issues";

/// Render a MIR-lowering failure as an INTERNAL COMPILER ERROR:
/// diagnostic-clean source must never fail to lower, so an error here is a
/// compiler bug, not a user-code diagnostic. Rendered with the source
/// excerpt when it carries a location.
fn render_codegen_error(
    db: &RootDatabase,
    workspace: &std::path::Path,
    err: &mir::lower::lower_type::LowerTypeError,
    format: crate::cli::OutputFormat,
) -> Option<String> {
    render_lowering_error(
        db,
        workspace,
        err,
        format,
        format!("internal compiler error: {err}"),
        "the workspace passed `rk check`: this is a compiler bug or an unimplemented construct",
        Some(format!("report it at {ISSUES_URL}")),
    )
}

/// A failure to lower, under the caret of the source it carries.
fn render_lowering_error(
    db: &RootDatabase,
    workspace: &std::path::Path,
    err: &mir::lower::lower_type::LowerTypeError,
    format: crate::cli::OutputFormat,
    message: String,
    note: &str,
    help: Option<String>,
) -> Option<String> {
    use auto_lsp::lsp_types::DiagnosticSeverity;

    let (file, span) = err.location()?;
    let range = hir::denormalize(db, file, &span)?;
    let mut diagnostic = ide_diagnostic::diag()
        .range(range)
        .message(message)
        .severity(DiagnosticSeverity::ERROR)
        .source("codegen".to_string())
        .call();
    diagnostic.with_note(note.to_string());
    if let Some(help) = help {
        diagnostic.with_help(help);
    }

    let mut buffer: Vec<u8> = Vec::new();
    DiagnosticReporter::new(db, workspace)
        .with_format(format)
        .report_files(&[(file, vec![diagnostic])], &mut buffer);
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

/// Size the module's stack as `config.toml` asks (`stack_size`), or say why
/// that stack does not fit in the memory. A build checks it before codegen,
/// which lays the stack out regardless. A frame larger than the stack is
/// refused before, by `rk check` (E1430).
fn size_stack(db: &RootDatabase, module: &mut mir::MirModule) -> Result<(), String> {
    let configured = db::config_file::get_config(db)
        .settings
        .as_ref()
        .and_then(|settings| settings.stack_size);
    module.stack_size = configured.map(|size| size.bytes());
    wasm_codegen::check_stack(module).map_err(|wasm_codegen::StackTooLarge { size, base }| {
        let stack = match configured {
            Some(configured) => format!("`stack_size` in config.toml is {configured}"),
            None => format!("the stack takes {size} bytes"),
        };
        format!(
            "{stack}, and the memory before the stack takes {base} bytes: a module addresses at most 4 GiB"
        )
    })
}

/// Check diagnostics and lower HIR → MIR → core WASM. On success returns the
/// core wasm + MIR; on failure returns the rendered diagnostics (also echoed to
/// stderr) so a caller that serves another transport can forward them.
pub fn build_core(
    db: &RootDatabase,
    workspace: &std::path::Path,
    verbose: bool,
) -> Result<(Vec<u8>, mir::MirModule), String> {
    build_core_with_format(db, workspace, verbose, crate::cli::OutputFormat::Full)
}

/// [`build_core`] with an explicit diagnostics format — `rk compile` passes the
/// user's `--output-format`; the other callers keep `full`.
pub fn build_core_with_format(
    db: &RootDatabase,
    workspace: &std::path::Path,
    verbose: bool,
    format: crate::cli::OutputFormat,
) -> Result<(Vec<u8>, mir::MirModule), String> {
    build(db, workspace, verbose, format, false)
}

/// The module `rk test` runs: the one `rk compile` builds, which also tells
/// its host where each raise is ([`mir::raise_hook`]). No other build does.
pub fn build_test_core(
    db: &RootDatabase,
    workspace: &std::path::Path,
    verbose: bool,
    format: crate::cli::OutputFormat,
) -> Result<(Vec<u8>, mir::MirModule), String> {
    build(db, workspace, verbose, format, true)
}

/// [`build_core_with_format`], for `rk test` when `for_tests`.
fn build(
    db: &RootDatabase,
    workspace: &std::path::Path,
    _verbose: bool,
    format: crate::cli::OutputFormat,
    for_tests: bool,
) -> Result<(Vec<u8>, mir::MirModule), String> {
    // Report into a buffer, so the text can be echoed to stderr and returned
    // to the caller.
    let per_file = collect_diagnostics(db, false);
    let reporter = DiagnosticReporter::new(db, workspace).with_format(format);
    let mut rendered: Vec<u8> = Vec::new();
    let total_errors = reporter.report_files(&per_file, &mut rendered).errors;

    // Echo to stderr for CLI usage; a tool reads the returned string instead.
    let _ = std::io::stderr().write_all(&rendered);

    if total_errors > 0 {
        ui::failure(
            "compilation failed:",
            format!("{total_errors} error(s) found, cannot compile."),
        );
        let mut text = String::from_utf8_lossy(&rendered).into_owned();
        text.push_str(&format!(
            "\ncompilation failed: {total_errors} error(s) found, cannot compile.\n"
        ));
        return Err(text);
    }

    // A library that does not check does not compile either: a broken
    // library lowers into an invalid module with no message naming the
    // cause.
    let lib_files = crate::diagnostics::collect_library_errors(db);
    if !lib_files.is_empty() {
        let mut lib_rendered: Vec<u8> = Vec::new();
        let lib_errors = reporter.report_files(&lib_files, &mut lib_rendered).errors;
        let _ = std::io::stderr().write_all(&lib_rendered);
        ui::failure(
            "compilation failed:",
            format!("{lib_errors} error(s) in library files, cannot compile."),
        );
        let mut text = String::from_utf8_lossy(&lib_rendered).into_owned();
        text.push_str(&format!(
            "\ncompilation failed: {lib_errors} error(s) in library files, cannot compile.\n"
        ));
        return Err(text);
    }

    let sem_indices: Vec<_> = crate::file_order::ordered_files_with_libraries(db)
        .into_iter()
        .map(|file| semantic_index(db, file))
        .collect();

    let mut mir_module = match mir::lower::lower_module::lower_modules(db, &sem_indices) {
        Ok(m) => m,
        // The program's fault, not the compiler's.
        Err(e @ mir::lower::lower_type::LowerTypeError::MemoryTooLarge { .. }) => {
            let message = e.to_string();
            ui::failure("compilation failed:", &message);
            return Err(format!("compilation failed: {message}\n"));
        }
        Err(e) => {
            // An ICE, not a user error (see `render_codegen_error`).
            return match render_codegen_error(db, workspace, &e, format) {
                Some(report) => {
                    let _ = std::io::stderr().write_all(report.as_bytes());
                    ui::failure("internal compiler error:", "cannot compile.");
                    Err(format!(
                        "{report}\ninternal compiler error: cannot compile.\n"
                    ))
                }
                None => {
                    ui::error(format!(
                        "internal compiler error: {e} (report it at {ISSUES_URL})"
                    ));
                    Err(format!(
                        "internal compiler error: {e} (report it at {ISSUES_URL})"
                    ))
                }
            };
        }
    };
    // A build keeps what its exports reach, and imports what its code calls.
    mir_module.keep_reached();

    if let Err(message) = size_stack(db, &mut mir_module) {
        ui::failure("compilation failed:", &message);
        return Err(format!("compilation failed: {message}\n"));
    }
    if for_tests {
        mir::raise_hook::add(db, &mut mir_module);
    }

    let wasm_module = wasm_codegen::generate_wasm(db, &mir_module);
    match validated(wasm_module.finish()) {
        Ok(wasm) => Ok((wasm, mir_module)),
        Err(message) => {
            ui::error(&message);
            Err(message)
        }
    }
}

/// Like [`build_core`] but never writes to stderr or stdout; on failure
/// it returns the rendered diagnostics.
pub fn build_core_quiet(
    db: &RootDatabase,
    workspace: &std::path::Path,
    _verbose: bool,
) -> Result<(Vec<u8>, mir::MirModule), String> {
    let per_file = collect_diagnostics(db, false);
    let reporter = DiagnosticReporter::new(db, workspace);
    let mut rendered: Vec<u8> = Vec::new();
    let total_errors = reporter.report_files(&per_file, &mut rendered).errors;
    if total_errors > 0 {
        let mut text = String::from_utf8_lossy(&rendered).into_owned();
        text.push_str(&format!(
            "\ncompilation failed: {total_errors} error(s) found, cannot compile.\n"
        ));
        return Err(text);
    }

    // Same library gate as `build`.
    let lib_files = crate::diagnostics::collect_library_errors(db);
    if !lib_files.is_empty() {
        let mut lib_rendered: Vec<u8> = Vec::new();
        let lib_errors = reporter.report_files(&lib_files, &mut lib_rendered).errors;
        let mut text = String::from_utf8_lossy(&lib_rendered).into_owned();
        text.push_str(&format!(
            "\ncompilation failed: {lib_errors} error(s) in library files, cannot compile.\n"
        ));
        return Err(text);
    }

    let sem_indices: Vec<_> = crate::file_order::ordered_files_with_libraries(db)
        .into_iter()
        .map(|file| semantic_index(db, file))
        .collect();
    let mut mir_module =
        mir::lower::lower_module::lower_modules(db, &sem_indices).map_err(|e| {
            if let mir::lower::lower_type::LowerTypeError::MemoryTooLarge { .. } = e {
                return format!("compilation failed: {e}\n");
            }
            // Same ICE rendering as `build_core`, returned rather than printed.
            render_codegen_error(db, workspace, &e, crate::cli::OutputFormat::Full)
                .map(|report| format!("{report}\ninternal compiler error: cannot compile.\n"))
                .unwrap_or_else(|| {
                    format!("internal compiler error: {e} (report it at {ISSUES_URL})")
                })
        })?;
    mir_module.keep_reached();
    size_stack(db, &mut mir_module)
        .map_err(|message| format!("compilation failed: {message}\n"))?;
    let wasm_module = wasm_codegen::generate_wasm(db, &mir_module);
    Ok((validated(wasm_module.finish())?, mir_module))
}

/// The module code generation emitted, refused when it does not validate:
/// a host would refuse it when it loads, and the fault is the compiler's.
fn validated(wasm: Vec<u8>) -> Result<Vec<u8>, String> {
    match wasm_codegen::validate(&wasm) {
        Ok(()) => Ok(wasm),
        Err(e) => Err(format!(
            "internal compiler error: the emitted module is invalid: {e} (report it at {ISSUES_URL})"
        )),
    }
}

/// The folder the builds of `workspace` land in, in the cache, made if it is
/// not there yet: a build writes nothing in the workspace.
pub fn make_build_dir(workspace: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let cache = db::cache::root()
        .ok_or_else(|| format!("no cache directory: set {}", db::cache::CACHE_DIR_ENV))?;
    db::cache::make_build_dir(&cache, workspace).map_err(|e| {
        format!(
            "unable to write in the cache at '{}': {e}",
            db::cache::builds_dir(&cache).display()
        )
    })
}

/// Where `rk compile` writes the component of a project in the build folder
/// `build`: at its top, named after the project. Every command writes it
/// fresh; nothing reads it back expecting another to have filled it in.
pub fn component_path(build: &std::path::Path, project: &str) -> std::path::PathBuf {
    build.join(component_file(project))
}

/// Where `rk test` writes the component it ran in the build folder `build`,
/// which no other command builds: `test/`.
pub fn test_component_path(build: &std::path::Path, project: &str) -> std::path::PathBuf {
    build.join("test").join(component_file(project))
}

/// The file a component of `project` is: its name, as a file name.
fn component_file(project: &str) -> String {
    let name: String = project
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' | '.' => c,
            _ => '_',
        })
        .collect();
    let name = match name.trim_matches('.') {
        "" => "plc",
        name => name,
    };
    format!("{name}.wasm")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::init_db;

    /// A diagnostic-clean workspace whose lowering still fails must present
    /// as an INTERNAL COMPILER ERROR, without a fabricated error count.
    #[test]
    fn a_lowering_failure_presents_as_an_ice_not_a_user_diagnostic() {
        // The failure is injected: every construct that used to pass `rk check`
        // and die in lowering has since been given its HIR refusal.
        let ws = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            ws.path().join("config.toml"),
            "[project]\nname = \"T\"\nversion = \"0.0\"\n",
        )
        .unwrap();
        std::fs::write(
            ws.path().join("main.st"),
            "FUNCTION f : INT\nVAR x : INT; END_VAR\n    f := x;\nEND_FUNCTION\n",
        )
        .unwrap();
        // Tests must not inherit the developer's library environment.
        unsafe { std::env::set_var(db::stdlib::PATH_ENV, "") };
        let db = init_db(ws.path(), false, true).expect("init db");

        // A located error, as lowering produces: the report must carry the
        // source excerpt and caret, not just a bare string.
        let (file, _) = crate::diagnostics::collect_diagnostics(&db, false)
            .into_iter()
            .next()
            .expect("one file");
        let span = auto_lsp::tree_sitter::Range {
            start_byte: 17,
            end_byte: 18,
            start_point: auto_lsp::tree_sitter::Point { row: 2, column: 9 },
            end_point: auto_lsp::tree_sitter::Point { row: 2, column: 10 },
        };
        let err = mir::lower::lower_type::LowerTypeError::UnsupportedType(
            "synthetic lowering failure".to_string(),
        )
        .with_location(file, span);

        let report = render_codegen_error(&db, ws.path(), &err, crate::cli::OutputFormat::Full)
            .expect("a located error renders");
        assert!(
            report.contains("internal compiler error"),
            "named as an ICE: {report}"
        );
        assert!(
            report.contains(ISSUES_URL),
            "tells the user where to report it: {report}"
        );
        assert!(
            report.contains("passed `rk check`"),
            "states the violated contract: {report}"
        );
    }
}
