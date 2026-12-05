// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The same sources build the same module from any folder and from any
//! checkout. A source `rk check` accepts is built a second time with the
//! workspace and the library in other folders, whose paths hold a space and
//! a non-ASCII character, and with every line ending CRLF, as a Windows
//! checkout writes them. The two modules must be the same bytes.
//!
//! When they differ, each change is tried alone, so that the finding says
//! which one makes the difference, and where in the module it starts.

use auto_lsp::lsp_types::NumberOrString;
use db::config_file::AddressesConfig;
use mir::lower::lower_type::LowerTypeError;

use crate::session::{self, Place};
use crate::{Finding, pipeline};

/// Where an input is built first.
const HERE: Place = Place {
    workspace: Some("/ws"),
    library: "/lib",
};

/// Where it is built again.
const THERE: Place = Place {
    workspace: Some("/fuzz ü/a b/ws"),
    library: "/deps ü/c d/lib",
};

/// The workspace and the library as one checkout holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Checkout {
    /// In [`THERE`]'s folders, and otherwise in [`HERE`]'s.
    moved: bool,
    /// Every line ending CRLF, in the input and in the library.
    crlf: bool,
}

/// The checkout an input is built from first.
const FIRST: Checkout = Checkout {
    moved: false,
    crlf: false,
};

/// Why a checkout gave no module.
#[derive(Debug)]
enum Unbuilt {
    /// The parser gave up, or `rk check` reports an error, the first one.
    Refused(String),
    /// Accepted, and lowering failed.
    Lowering(LowerTypeError),
}

/// Build `source` as [`FIRST`] holds it, then from the other folders with
/// CRLF line endings: the modules must be the same bytes.
pub fn check(source: &str) -> Result<(), Finding> {
    // Picked from the input once: a CRLF copy would pick another.
    let addresses = session::addresses_of(source);
    compare(|checkout| build(source, addresses, checkout))
}

/// [`check`] over the modules `build` gives for each checkout.
fn compare(build: impl Fn(Checkout) -> Result<Vec<u8>, Unbuilt>) -> Result<(), Finding> {
    let first = match build(FIRST) {
        Ok(module) => module,
        // Nothing to compare: `rk compile` stops there too.
        Err(Unbuilt::Refused(_)) => return Ok(()),
        Err(Unbuilt::Lowering(e)) => return Err(pipeline::lowering(&e)),
    };
    let both = Checkout {
        moved: true,
        crlf: true,
    };
    let Some(together) = difference(&first, &build(both)) else {
        return Ok(());
    };
    // A build that differs from itself would seem to differ with any change.
    if let Some(again) = difference(&first, &build(FIRST)) {
        return Err(finding(&[("the same checkout built again", again)]));
    }
    let moved = Checkout {
        crlf: false,
        ..both
    };
    let crlf = Checkout {
        moved: false,
        ..both
    };
    let causes: Vec<(&str, String)> = [
        ("the workspace and the library in other folders", moved),
        ("CRLF line endings", crlf),
    ]
    .into_iter()
    .filter_map(|(change, checkout)| Some((change, difference(&first, &build(checkout))?)))
    .collect();
    match causes.is_empty() {
        true => Err(finding(&[(
            "other folders and CRLF line endings together",
            together,
        )])),
        false => Err(finding(&causes)),
    }
}

/// A finding naming each change and what it makes of the module, one a
/// line, then the two checkouts.
fn finding(causes: &[(&str, String)]) -> Finding {
    let mut detail: Vec<String> = causes
        .iter()
        .map(|(change, difference)| format!("the module changes with {change}: {difference}"))
        .collect();
    detail.push(format!(
        "first built with the workspace in `{}` and the library in `{}`, the line endings \
         as they are; then in `{}` and `{}`, every line ending CRLF",
        HERE.workspace.unwrap_or_default(),
        HERE.library,
        THERE.workspace.unwrap_or_default(),
        THERE.library,
    ));
    Finding::new("reproducible", detail.join("\n"))
}

/// The module `rk compile` builds from `source` and the library as
/// `checkout` holds them, both read with `addresses`.
fn build(source: &str, addresses: AddressesConfig, checkout: Checkout) -> Result<Vec<u8>, Unbuilt> {
    let (source, library) = match checkout.crlf {
        true => (crlf(source), crlf(session::LIBRARY)),
        false => (source.to_string(), session::LIBRARY.to_string()),
    };
    let place = match checkout.moved {
        true => THERE,
        false => HERE,
    };
    let Some((db, file)) = session::load_at(&source, &library, addresses, place) else {
        return Err(Unbuilt::Refused("the parser gave up".to_string()));
    };
    let diagnostics = session::diagnostics(&db, file);
    if let Some(error) = diagnostics.iter().find(|d| session::is_error(d)) {
        let code = match &error.diagnostic.code {
            Some(NumberOrString::String(code)) => format!("[{code}] "),
            Some(NumberOrString::Number(code)) => format!("[{code}] "),
            None => String::new(),
        };
        return Err(Unbuilt::Refused(format!(
            "{code}{}",
            error.diagnostic.message
        )));
    }
    let mir = session::lower(&db, file).map_err(Unbuilt::Lowering)?;
    Ok(wasm_codegen::generate_wasm(&db, &mir).finish())
}

/// `text` with every line ending CRLF, as a Windows checkout writes it.
fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut previous = None;
    for c in text.chars() {
        if c == '\n' && previous != Some('\r') {
            out.push('\r');
        }
        out.push(c);
        previous = Some(c);
    }
    out
}

/// What `second` makes of the module `first` is, or `None` when it gives
/// the same bytes.
fn difference(first: &[u8], second: &Result<Vec<u8>, Unbuilt>) -> Option<String> {
    match second {
        Ok(second) if second == first => None,
        Ok(second) => Some(first_difference(first, second)),
        Err(Unbuilt::Refused(why)) => Some(format!("it is refused: {why}")),
        Err(Unbuilt::Lowering(e)) => Some(format!("it fails to lower: {e}")),
    }
}

/// Where `second` first differs from `first`, by the section of `first`
/// that holds the byte.
fn first_difference(first: &[u8], second: &[u8]) -> String {
    let at = first
        .iter()
        .zip(second)
        .position(|(a, b)| a != b)
        .unwrap_or(first.len().min(second.len()));
    let section = section_at(first, at).unwrap_or_else(|| "the end of the module".to_string());
    format!(
        "{section} differs first, at byte {at} ({} bytes, then {})",
        first.len(),
        second.len()
    )
}

/// The names of the sections by their id, as the core specification gives
/// them.
const SECTIONS: [&str; 14] = [
    "custom",
    "type",
    "import",
    "function",
    "table",
    "memory",
    "global",
    "export",
    "start",
    "element",
    "code",
    "data",
    "data count",
    "tag",
];

/// The section of `module` that holds the byte at `at`, its id and size
/// included: a custom section by its name.
fn section_at(module: &[u8], at: usize) -> Option<String> {
    for payload in wasmparser::Parser::new(0).parse_all(module) {
        let payload = payload.ok()?;
        let Some((id, range)) = payload.as_section() else {
            continue;
        };
        // A section's id and size come just before its contents.
        if at < range.end {
            return Some(match &payload {
                wasmparser::Payload::CustomSection(custom) => {
                    format!("the custom section `{}`", custom.name())
                }
                _ => match SECTIONS.get(usize::from(id)) {
                    Some(name) => format!("the {name} section"),
                    None => format!("the section {id}"),
                },
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLANT: &str = "
FUNCTION_BLOCK Pump
VAR_INPUT run : BOOL; END_VAR
VAR count : DINT; END_VAR
    IF run THEN
        count := Lib.Math.Clamp0(count + 1);
    END_IF
END_FUNCTION_BLOCK

PROGRAM Main
VAR p : Pump; END_VAR
    p(run := TRUE);
END_PROGRAM

{test}
FUNCTION test_half : BOOL
    test_half := Lib.Half(4) = 2;
END_FUNCTION
";

    fn module(checkout: Checkout) -> Vec<u8> {
        build(PLANT, AddressesConfig::default(), checkout).expect("it builds")
    }

    #[test]
    fn a_program_builds_the_same_from_both_checkouts() {
        assert_eq!(check(PLANT), Ok(()));
    }

    /// Both places name the input from the workspace folder, so that the
    /// move is seen in the line table and the test manifest. Where the URL
    /// is no path, on Windows, both name it by its last segment.
    #[cfg(unix)]
    #[test]
    fn both_places_name_the_input_from_their_workspace_folder() {
        for checkout in [
            FIRST,
            Checkout {
                moved: true,
                crlf: true,
            },
        ] {
            let info = debug_format::DebugInfo::from_wasm(&module(checkout));
            assert_eq!(info.source_files(), ["fuzz.st"], "{checkout:?}");
        }
    }

    #[test]
    fn every_oracle_but_this_one_reads_the_library_at_its_url() {
        assert_eq!(Place::ALONE.library_url().as_str(), session::LIBRARY_URL);
        assert_eq!(Place::ALONE.url().as_str(), session::URL);
    }

    #[test]
    fn every_line_ends_crlf_once() {
        assert_eq!(crlf("a\nb\r\nc\n"), "a\r\nb\r\nc\r\n");
        assert_eq!(crlf("no line"), "no line");
    }

    #[test]
    fn a_difference_is_named_by_its_section() {
        let first = module(FIRST);
        let lines = wasmparser::Parser::new(0)
            .parse_all(&first)
            .find_map(|payload| match payload {
                Ok(wasmparser::Payload::CustomSection(c)) if c.name() == "debug-lines" => {
                    Some(c.range())
                }
                _ => None,
            })
            .expect("a line table");
        let mut second = first.clone();
        second[lines.start + 2] ^= 1;
        assert_eq!(
            first_difference(&first, &second),
            format!(
                "the custom section `debug-lines` differs first, at byte {} ({} bytes, then {})",
                lines.start + 2,
                first.len(),
                first.len()
            )
        );
        let code = section_at(&first, first.len() - 1);
        assert!(code.is_some(), "the last byte is in a section");
        assert_eq!(section_at(&first, first.len()), None);
    }

    /// The finding names the change that makes the difference, tried
    /// alone.
    #[test]
    fn a_finding_names_the_change_that_makes_the_difference() {
        let first = module(FIRST);
        let changed = |when: fn(Checkout) -> bool| {
            let first = first.clone();
            move |checkout: Checkout| {
                let mut module = first.clone();
                if when(checkout) {
                    module[first.len() - 1] ^= 1;
                }
                Ok::<_, Unbuilt>(module)
            }
        };
        let causes = |result: Result<(), Finding>| -> Vec<String> {
            let finding = result.expect_err("a finding");
            assert_eq!(finding.oracle, "reproducible");
            finding
                .detail
                .lines()
                .filter_map(|line| line.strip_prefix("the module changes with "))
                .map(|line| line.split(':').next().unwrap_or_default().to_string())
                .collect()
        };
        assert_eq!(compare(changed(|_| false)), Ok(()));
        assert_eq!(causes(compare(changed(|c| c.crlf))), ["CRLF line endings"]);
        assert_eq!(
            causes(compare(changed(|c| c.moved))),
            ["the workspace and the library in other folders"]
        );
        assert_eq!(
            causes(compare(changed(|c| c.moved && c.crlf))),
            ["other folders and CRLF line endings together"]
        );
        assert_eq!(
            causes(compare(changed(|c| c.moved || c.crlf))),
            [
                "the workspace and the library in other folders",
                "CRLF line endings"
            ]
        );
        // A build that differs from itself is not put down to a change.
        let calls = std::cell::Cell::new(0);
        let unstable = |_: Checkout| {
            calls.set(calls.get() + 1);
            let mut module = first.clone();
            module[0] = calls.get();
            Ok::<_, Unbuilt>(module)
        };
        assert_eq!(causes(compare(unstable)), ["the same checkout built again"]);
    }

    /// A second checkout `rk check` refuses, or that fails to lower, is a
    /// difference; a first one refused is nothing to compare.
    #[test]
    fn a_second_checkout_refused_is_a_difference() {
        let first = module(FIRST);
        let refused = |checkout: Checkout| match checkout.crlf {
            true => Err(Unbuilt::Refused("[E0001] syntax error".to_string())),
            false => Ok(first.clone()),
        };
        let finding = compare(refused).expect_err("a finding");
        assert!(
            finding.detail.starts_with(
                "the module changes with CRLF line endings: it is refused: [E0001] syntax error"
            ),
            "{finding}"
        );
        assert_eq!(
            compare(|_| Err(Unbuilt::Refused("[E0001] syntax error".to_string()))),
            Ok(())
        );
    }
}
