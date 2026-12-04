// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Does the program compute what it should?
//!
//! A source whose first line is `(* rk-fuzz expects, after N scans:`
//! names, one per line, the value each variable holds after `__init` and N
//! scans (`Run.v0 = -5`, `Run.v1 = TRUE`). [`crate::generate`] writes such
//! programs; a person can too, to pin a result. This oracle compiles the
//! source, runs it the way a host does, reads every variable back through
//! the debug symbols (what the monitor shows) and compares. Any other
//! source passes untouched.

use debug_format::VarValue;

use crate::{Finding, session, wasm};

const HEADER: &str = "(* rk-fuzz expects, after ";

struct Expectation {
    scans: u64,
    values: Vec<(String, String)>,
}

impl Expectation {
    fn parse(source: &str) -> Option<Self> {
        let rest = source.strip_prefix(HEADER)?;
        let (scans, rest) = rest.split_once(" scans:")?;
        let (body, _) = rest.split_once("*)")?;
        let values = body
            .lines()
            .filter_map(|line| {
                let (path, value) = line.split_once(" = ")?;
                Some((path.trim().to_string(), value.trim().to_string()))
            })
            .collect();
        Some(Self {
            scans: scans.trim().parse().ok()?,
            values,
        })
    }
}

pub fn check(source: &str) -> Result<(), Finding> {
    let Some(expected) = Expectation::parse(source) else {
        return Ok(());
    };
    let Some((db, file)) = session::load(source) else {
        return Err(Finding::new(
            "semantics-rejected",
            "the program does not parse",
        ));
    };
    // The program is well-typed by construction: a refusal is a bug in
    // the checker, or in the generator, and either wants a look.
    if !session::compiles(&db, file) {
        let errors: Vec<String> = session::diagnostics(&db, file)
            .iter()
            .filter(|d| session::is_error(d))
            .map(|d| format!("{:?} {}", d.diagnostic.code, d.diagnostic.message))
            .collect();
        return Err(Finding::new(
            "semantics-rejected",
            format!("`rk check` refuses a well-typed program: {errors:?}"),
        ));
    }
    let mir = session::lower(&db, file).map_err(|e| crate::pipeline::lowering(&e))?;
    let module = wasm_codegen::generate_wasm(&db, &mir).finish();
    compare(&module, &expected)
}

/// Run `module` and read every expected path back through its debug
/// symbols.
fn compare(module: &[u8], expected: &Expectation) -> Result<(), Finding> {
    let sections = wasm::decode_sections(module)?;
    let memory = match wasm::memory_after(module, &sections, expected.scans)? {
        Ok(memory) => memory,
        Err(unit) => {
            return Err(Finding::new(
                "semantics-trapped",
                format!("the program cannot stop, and stopped: {unit}"),
            ));
        }
    };
    for (path, value) in &expected.values {
        match sections.value(path, &memory).as_ref().and_then(shown) {
            None => {
                return Err(Finding::new(
                    "semantics-symbol",
                    format!("the debug symbols do not resolve `{path}`"),
                ));
            }
            Some(got) if got != *value => {
                return Err(Finding::new(
                    "semantics",
                    format!(
                        "after {} scans, `{path}` is {got}, not {value}",
                        expected.scans
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    // The tables beyond the expected values: every pointer, descriptor and
    // frame the module describes.
    crate::debug::audit(sections.info(), &memory)?;
    Ok(())
}

/// A value as the header writes it.
fn shown(value: &VarValue) -> Option<String> {
    Some(match value {
        VarValue::Bool(b) => (if *b { "TRUE" } else { "FALSE" }).to_string(),
        VarValue::I8(v) => v.to_string(),
        VarValue::I16(v) => v.to_string(),
        VarValue::I32(v) => v.to_string(),
        VarValue::I64(v) => v.to_string(),
        VarValue::U8(v) => v.to_string(),
        VarValue::U16(v) => v.to_string(),
        VarValue::U32(v) => v.to_string(),
        VarValue::U64(v) => v.to_string(),
        // Rust's shortest round-trip form: the same text for the same bits,
        // NaNs aside, which all read `NaN`.
        VarValue::F32(v) => format!("{v:?}"),
        VarValue::F64(v) => format!("{v:?}"),
        VarValue::String(s) => format!("'{s}'"),
        // A named value by its number: two names may share one.
        VarValue::Enum { raw, .. } => raw.to_string(),
        _ => return None,
    })
}
