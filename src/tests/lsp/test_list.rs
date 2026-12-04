// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! `rk/tests`: the tests `rk test` runs, as the language server lists them
//! for an editor, which then reads no file to find them.

use auto_lsp::lsp_types::{Position, Range};
use db::RootDatabase;
use ide_proto::handlers::test_list::{TestItem, TestKind, tests_of_file, workspace_tests};
use rstest::rstest;

use crate::tests::utils::{
    add_library_sources, add_source, assert_workspace_is_clean, lower_workspace, test_diagnostics,
    with_db,
};

fn names_and_kinds(tests: &[TestItem]) -> Vec<(&str, TestKind)> {
    tests
        .iter()
        .map(|test| (test.name.as_str(), test.kind))
        .collect()
}

/// A file's tests, at its top level and in its namespaces, in the order the
/// file writes them: the namespaces' POUs are indexed after the top level's.
#[rstest]
fn a_file_lists_its_tests_in_source_order(mut with_db: RootDatabase) {
    let file = add_source(
        &mut with_db,
        r#"
FUNCTION helper : INT
END_FUNCTION

{test}
FUNCTION test_first
END_FUNCTION

NAMESPACE Plant
{test}
FUNCTION test_pump
END_FUNCTION

{test}
FUNCTION_BLOCK test_valve
VAR_OUTPUT DONE : BOOL; END_VAR
    DONE := TRUE;
END_FUNCTION_BLOCK
END_NAMESPACE

{test}
FUNCTION test_last
END_FUNCTION
"#,
    );
    assert_eq!(
        names_and_kinds(&tests_of_file(&with_db, file)),
        [
            ("test_first", TestKind::Function),
            ("Plant.test_pump", TestKind::Function),
            ("Plant.test_valve", TestKind::FunctionBlock),
            ("test_last", TestKind::Function),
        ]
    );
}

/// A test's range runs from its `{test}`, where the lens is, to the end of
/// its declaration, past a pragma written above it; its selection range is
/// its name.
#[rstest]
fn a_test_s_range_runs_from_its_test_pragma(mut with_db: RootDatabase) {
    let file = add_source(
        &mut with_db,
        "{allow 'constant-condition'}\n{test}\nFUNCTION test_marked : BOOL\n    test_marked := TRUE;\nEND_FUNCTION\n",
    );
    let tests = tests_of_file(&with_db, file);
    assert_eq!(tests.len(), 1);
    let at = |line, character| Position { line, character };
    assert_eq!(tests[0].range, Range::new(at(1, 0), at(4, 12)));
    assert_eq!(tests[0].selection_range, Range::new(at(2, 9), at(2, 20)));
    assert_eq!(tests[0].uri.as_str(), "file:///test0.st");
}

/// Only what `rk test` runs is listed: a `{test}` E1503 refuses, on a
/// PROGRAM, on an ABSTRACT or `{extern}` FUNCTION_BLOCK or on a METHOD, is
/// not a test.
#[rstest]
fn a_test_e1503_refuses_is_not_listed(mut with_db: RootDatabase) {
    let source = r#"{test}
PROGRAM test_program
END_PROGRAM

{test}
FUNCTION_BLOCK ABSTRACT test_abstract
VAR_OUTPUT DONE : BOOL; END_VAR
END_FUNCTION_BLOCK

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
    let report = test_diagnostics(&mut with_db, &[source]);
    assert_eq!(report.matches("[E1503]").count(), 4, "{report}");
    assert_eq!(
        names_and_kinds(&workspace_tests(&with_db)),
        [("test_run", TestKind::Function)]
    );
}

/// An `{extern}` FUNCTION is an import: `{test}` on it passes `rk check`,
/// but lowering makes no test of it, so neither the list nor the manifest
/// has it.
#[rstest]
fn an_extern_function_is_not_listed(mut with_db: RootDatabase) {
    add_source(
        &mut with_db,
        r#"
{test}
{extern 'host' 'probe'}
FUNCTION probe : INT
END_FUNCTION

{test}
FUNCTION test_run
END_FUNCTION
"#,
    );
    assert_workspace_is_clean(&with_db);
    assert_eq!(
        names_and_kinds(&workspace_tests(&with_db)),
        [("test_run", TestKind::Function)]
    );
    let manifest: Vec<String> = lower_workspace(&with_db)
        .test_manifest
        .tests
        .into_iter()
        .map(|test| test.path)
        .collect();
    assert_eq!(manifest, ["test_run"]);
}

/// The names are the ones `rk test` prints and finds a test by: the paths
/// of the manifest lowering writes, and the same tests. A library's are in
/// neither: `rk test` leaves them out of a program.
#[rstest]
fn the_tests_are_named_as_rk_test_names_them(mut with_db: RootDatabase) {
    add_library_sources(
        &mut with_db,
        &[r#"
{test}
FUNCTION test_in_the_library
END_FUNCTION
"#],
    );
    add_source(
        &mut with_db,
        r#"
{test}
FUNCTION check : INT
    check := 1;
END_FUNCTION

NAMESPACE Plant.Line
{test}
FUNCTION_BLOCK test_conveyor
VAR_OUTPUT DONE : BOOL; END_VAR
    DONE := TRUE;
END_FUNCTION_BLOCK
END_NAMESPACE
"#,
    );
    add_source(
        &mut with_db,
        r#"
NAMESPACE Plant
{test}
FUNCTION test_pump
END_FUNCTION
END_NAMESPACE
"#,
    );
    assert_workspace_is_clean(&with_db);

    let listed: Vec<String> = workspace_tests(&with_db)
        .into_iter()
        .map(|test| test.name)
        .collect();
    assert_eq!(
        listed,
        ["check", "Plant.Line.test_conveyor", "Plant.test_pump"]
    );
    let mut manifest: Vec<String> = lower_workspace(&with_db)
        .test_manifest
        .tests
        .into_iter()
        .map(|test| test.path)
        .collect();
    manifest.sort();
    let mut sorted = listed.clone();
    sorted.sort();
    assert_eq!(sorted, manifest);
}

/// A test FUNCTION with an overload, which E1519 refuses, is not listed.
/// The overload may be declared in another file: the test leaves the list
/// when that file comes.
#[rstest]
fn an_overloaded_test_is_not_listed(mut with_db: RootDatabase) {
    let file = add_source(
        &mut with_db,
        r#"
{test}
FUNCTION test_level
END_FUNCTION

{test}
FUNCTION test_run
END_FUNCTION
"#,
    );
    assert_eq!(
        names_and_kinds(&tests_of_file(&with_db, file)),
        [
            ("test_level", TestKind::Function),
            ("test_run", TestKind::Function)
        ]
    );
    add_source(
        &mut with_db,
        r#"
FUNCTION test_level : INT
VAR_INPUT x : INT; END_VAR
    test_level := x;
END_FUNCTION
"#,
    );
    assert_eq!(
        names_and_kinds(&tests_of_file(&with_db, file)),
        [("test_run", TestKind::Function)]
    );
}

/// The workspace's tests come file by file, in the order of the files'
/// URLs.
#[rstest]
fn the_workspace_lists_its_files_in_order(mut with_db: RootDatabase) {
    add_source(
        &mut with_db,
        "{test}\nFUNCTION test_b\nEND_FUNCTION\n{test}\nFUNCTION test_a\nEND_FUNCTION\n",
    );
    add_source(&mut with_db, "{test}\nFUNCTION test_c\nEND_FUNCTION\n");
    let tests = workspace_tests(&with_db);
    let listed: Vec<(&str, &str)> = tests
        .iter()
        .map(|test| (test.uri.as_str(), test.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("file:///test0.st", "test_b"),
            ("file:///test0.st", "test_a"),
            ("file:///test1.st", "test_c"),
        ]
    );
}
