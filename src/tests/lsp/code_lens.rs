// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::RootDatabase;
use db::WorkspaceDataBase;
use ide_proto::handlers::code_lens::code_lenses;
use rstest::rstest;

use crate::tests::utils::{add_sources, with_db};

fn collect_code_lenses(db: &RootDatabase) -> Vec<auto_lsp::lsp_types::CodeLens> {
    db.get_files()
        .iter()
        .flat_map(|file| code_lenses(db, *file))
        .collect()
}

#[rstest]
fn mixed_test_and_non_test(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION helper : INT
END_FUNCTION

{test}
FUNCTION test_one : INT
END_FUNCTION

PROGRAM test_two
END_PROGRAM

PROGRAM normal
END_PROGRAM
"#;

    add_sources(&mut with_db, &[source]);
    let lenses = collect_code_lenses(&with_db);

    assert_eq!(
        lenses.len(),
        1,
        "a PROGRAM is never a test (E1503), so only the FUNCTION gets a lens"
    );

    let names: Vec<_> = lenses
        .iter()
        .map(|l| {
            l.command.as_ref().unwrap().arguments.as_ref().unwrap()[1]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();

    assert!(names.contains(&"test_one".to_string()));
    assert!(!names.contains(&"test_two".to_string()));
}

/// The "Run test" lens sits on the `{test}` pragma, so the editor draws it
/// directly above the mark it runs. A declaration's own span opens at its
/// FIRST pragma, so an `{allow ...}` written above `{test}` used to carry the
/// lens up with it, onto a pragma that has nothing to do with the test.
#[rstest]
fn the_test_lens_sits_on_the_test_pragma(mut with_db: RootDatabase) {
    let source = r#"{allow 'constant-condition'}
{test}
FUNCTION test_marked : BOOL
    test_marked := TRUE;
END_FUNCTION
"#;
    add_sources(&mut with_db, &[source]);
    let lenses = collect_code_lenses(&with_db);
    assert_eq!(lenses.len(), 1);

    let line = lenses[0].range.start.line as usize;
    assert_eq!(
        source.split('\n').nth(line),
        Some("{test}"),
        "the lens anchors to the test pragma, not to the pragma block's first line"
    );
}

/// With `{test}` first, the lens is on it too: the anchor is the marker, not
/// a position in the block.
#[rstest]
fn the_test_lens_ignores_a_pragma_written_after_it(mut with_db: RootDatabase) {
    let source = r#"{test}
{allow 'constant-condition'}
FUNCTION test_marked : BOOL
    test_marked := TRUE;
END_FUNCTION
"#;
    add_sources(&mut with_db, &[source]);
    let lenses = collect_code_lenses(&with_db);
    assert_eq!(lenses.len(), 1);
    let line = lenses[0].range.start.line as usize;
    assert_eq!(source.split('\n').nth(line), Some("{test}"));
}

/// A test FUNCTION_BLOCK is run as a test FUNCTION is: its lens sits on its
/// `{test}` and runs it by its qualified path. A namespace of one name was
/// written with two dots, `Plant..test_pump`, which ran no test.
#[rstest]
fn a_test_block_gets_the_run_lens(mut with_db: RootDatabase) {
    let source = r#"NAMESPACE Plant
{test}
FUNCTION test_pump
END_FUNCTION

{test}
FUNCTION_BLOCK test_valve
VAR_OUTPUT DONE : BOOL; END_VAR
    DONE := TRUE;
END_FUNCTION_BLOCK
END_NAMESPACE
"#;
    add_sources(&mut with_db, &[source]);
    let lenses: Vec<_> = collect_code_lenses(&with_db)
        .into_iter()
        .map(|lens| {
            let command = lens.command.expect("a command");
            let test = command.arguments.expect("arguments")[1]
                .as_str()
                .map(str::to_string);
            let line = source.split('\n').nth(lens.range.start.line as usize);
            (command.command, test, line)
        })
        .collect();
    assert_eq!(
        lenses,
        [
            (
                "rk.runTest".to_string(),
                Some("Plant.test_pump".to_string()),
                Some("{test}")
            ),
            (
                "rk.runTest".to_string(),
                Some("Plant.test_valve".to_string()),
                Some("{test}")
            ),
        ]
    );
}

/// The lens runs what `rk test` runs: a `{test}` E1503 refuses, on a
/// PROGRAM, on an `{extern}` FUNCTION, on an ABSTRACT or `{extern}`
/// FUNCTION_BLOCK or on a METHOD, has none. A PROGRAM's drew one, which ran
/// nothing.
#[rstest]
fn no_lens_on_a_test_e1503_refuses(mut with_db: RootDatabase) {
    let source = r#"{test}
PROGRAM test_program
END_PROGRAM

{test}
FUNCTION_BLOCK ABSTRACT test_abstract
VAR_OUTPUT DONE : BOOL; END_VAR
END_FUNCTION_BLOCK

{test}
{extern 'host' 'probe'}
FUNCTION test_probe : INT
END_FUNCTION

{test}
{extern async 'acme:drive/axis' 'home'}
FUNCTION_BLOCK test_import
VAR_OUTPUT DONE : BOOL; END_VAR
END_FUNCTION_BLOCK

FUNCTION_BLOCK owner
{test}
METHOD test_method
END_METHOD
END_FUNCTION_BLOCK

{test}
FUNCTION test_run
END_FUNCTION
"#;
    add_sources(&mut with_db, &[source]);
    let lenses: Vec<_> = collect_code_lenses(&with_db)
        .into_iter()
        .map(|lens| {
            let arguments = lens
                .command
                .expect("a command")
                .arguments
                .expect("arguments");
            arguments[1].as_str().map(str::to_string)
        })
        .collect();
    assert_eq!(lenses, [Some("test_run".to_string())]);
}
