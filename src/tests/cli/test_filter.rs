// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! `rk test NAME`: which tests a name selects.

use crate::tests::codegen::{compile_tests, with_db};
use rstest::rstest;

/// A test's name is an identifier, so the filter matches it in any case:
/// `rk test T_SUB` runs `t_sub`. It found nothing. On the component, the
/// test keeps its place among all of them, which is what `run-test` takes:
/// `t_sub` is the second, and fails with its own message.
#[rstest]
fn a_test_name_is_matched_in_any_case(mut with_db: db::RootDatabase) {
    let source = r#"
        {test}
        FUNCTION t_add
        END_FUNCTION

        {test}
        FUNCTION t_sub
            __RAISE('t_sub ran');
        END_FUNCTION
    "#;
    let build = compile_tests(&mut with_db, source);
    let records: Vec<(String, Option<String>)> =
        rk::test_host::run_each(&build.component, &[], Some("T_SUB"), None, |_| {})
            .expect("the tests run")
            .into_iter()
            .map(|record| (record.name, record.reason))
            .collect();
    assert_eq!(
        records,
        [("t_sub".to_string(), Some("t_sub ran".to_string()))]
    );
}

/// A name selects the test of that whole name: `t_add`, but neither
/// `t_add_more` nor `Ns.t_add`. A namespace's name selects every test
/// inside it, nested ones too, and a test FUNCTION's name without its
/// overload's signature every overload. A part of a name selects nothing.
#[rstest]
fn a_name_selects_a_test_or_a_namespace(mut with_db: db::RootDatabase) {
    let source = r#"
        {test}
        FUNCTION t_add
        END_FUNCTION

        {test}
        FUNCTION t_add_more
        END_FUNCTION

        NAMESPACE Ns
            {test}
            FUNCTION t_add
            END_FUNCTION

            NAMESPACE Inner
                {test}
                FUNCTION t_deep
                END_FUNCTION
            END_NAMESPACE
        END_NAMESPACE

        {test}
        FUNCTION check : INT
            check := 1;
        END_FUNCTION

        {test}
        FUNCTION check : REAL
            check := 1.0;
        END_FUNCTION
    "#;
    let build = compile_tests(&mut with_db, source);
    let ran = |name: &str| -> Vec<String> {
        let mut names: Vec<String> =
            rk::test_host::run_each(&build.component, &[], Some(name), None, |_| {})
                .expect("the tests run")
                .into_iter()
                .map(|record| record.name)
                .collect();
        names.sort();
        names
    };
    assert_eq!(ran("T_ADD"), ["t_add"]);
    assert_eq!(ran("ns.T_ADD"), ["Ns.t_add"]);
    assert_eq!(ran("NS"), ["Ns.Inner.t_deep", "Ns.t_add"]);
    assert_eq!(ran("Ns.Inner"), ["Ns.Inner.t_deep"]);
    assert_eq!(ran("CHECK$:int"), ["check$:INT"]);
    assert_eq!(ran("check"), ["check$:INT", "check$:REAL"]);
    for part in ["t_ad", "Ns.t", "Inner", "N"] {
        assert_eq!(ran(part), [] as [String; 0], "{part}");
    }
}

/// A name that is both a test's and a namespace's runs the test alone, so a
/// test's name always runs that test: the name an editor's lens passes.
/// The namespace's tests are run by their own names.
#[rstest]
fn a_test_comes_before_a_namespace_of_its_name(mut with_db: db::RootDatabase) {
    let source = r#"
        {test}
        FUNCTION Line
        END_FUNCTION

        NAMESPACE Line
            {test}
            FUNCTION t_inner
            END_FUNCTION
        END_NAMESPACE
    "#;
    let build = compile_tests(&mut with_db, source);
    let ran = |name: &str| -> Vec<String> {
        rk::test_host::run_each(&build.component, &[], Some(name), None, |_| {})
            .expect("the tests run")
            .into_iter()
            .map(|record| record.name)
            .collect()
    };
    assert_eq!(ran("line"), ["Line"]);
    assert_eq!(ran("Line.T_INNER"), ["Line.t_inner"]);
}
