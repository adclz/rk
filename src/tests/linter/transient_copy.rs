// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::RootDatabase;
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::{test_single_lint, with_db};

/// A variable declared `{transient}` copied whole into one that is not: an
/// assignment, a place of a chain, a block's input, and a block's output
/// bound out, reported in the order the body reads. A copy into another
/// transient variable, a value computed from it and a FUNCTION's input,
/// gone when it returns, are no copy kept; the lint follows no value
/// through a call, so what a FUNCTION gives back is not reported either.
#[rstest]
fn a_transient_value_copied_into_a_variable_that_is_not(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Link
VAR_INPUT target : UDINT; END_VAR
VAR_OUTPUT {transient} handle : UDINT; END_VAR
END_FUNCTION_BLOCK

FUNCTION Use : UDINT
VAR_INPUT h : UDINT; END_VAR
    Use := h + 1;
END_FUNCTION

PROGRAM P
VAR
    {transient} stream : UDINT;
    {transient} also : UDINT;
    kept, other, total : UDINT;
    link : Link;
END_VAR
    kept := stream;
    also := stream;
    other := kept := stream;
    total := stream + 1;
    total := Use(h := stream);
    link(target := stream, handle => kept);
    link(target := 0, handle => also);
END_PROGRAM
"#;
    assert_snapshot!(test_single_lint(&mut with_db, &[source], "transient-copy"), @r"
    [L0133] Warning: transient value copied into a variable that is not
        ,-[ file:///test0.st:19:5 ]
        |
     19 |     kept := stream;
        |     ^^|^
        |       `--- 'kept' keeps the value of 'stream', which is transient
        |
        | Help: declare 'kept' `{transient}` too
        |
        | Note 1: a new instance of the component starts a transient value over, and keeps a copy of it as it was
        |
        | Note 2: lint rule: transient-copy
    ----'
    [L0133] Warning: transient value copied into a variable that is not
        ,-[ file:///test0.st:21:14 ]
        |
     21 |     other := kept := stream;
        |              ^^|^
        |                `--- 'kept' keeps the value of 'stream', which is transient
        |
        | Help: declare 'kept' `{transient}` too
        |
        | Note 1: a new instance of the component starts a transient value over, and keeps a copy of it as it was
        |
        | Note 2: lint rule: transient-copy
    ----'
    [L0133] Warning: transient value copied into a variable that is not
        ,-[ file:///test0.st:24:20 ]
        |
     24 |     link(target := stream, handle => kept);
        |                    ^^^|^^
        |                       `---- 'target' keeps the value of 'stream', which is transient
        |
        | Help: declare 'target' `{transient}` too
        |
        | Note 1: a new instance of the component starts a transient value over, and keeps a copy of it as it was
        |
        | Note 2: lint rule: transient-copy
    ----'
    [L0133] Warning: transient value copied into a variable that is not
        ,-[ file:///test0.st:24:38 ]
        |
     24 |     link(target := stream, handle => kept);
        |                                      ^^|^
        |                                        `--- 'kept' keeps the value of 'handle', which is transient
        |
        | Help: declare 'kept' `{transient}` too
        |
        | Note 1: a new instance of the component starts a transient value over, and keeps a copy of it as it was
        |
        | Note 2: lint rule: transient-copy
    ----'
    ");
}
