// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! FUNCTION overload resolution — a call binds to the same-name overload whose
//! signature (ordered parameter types, see `function_signature`) matches the
//! call's argument types. Overloads that are exact-on-every-arg win; when an
//! argument fits several by widening and none is exact, the call is ambiguous
//! (E0809) rather than guessed. Identical signatures are rejected as duplicates
//! (see `duplicates.rs`).

use db::RootDatabase;
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::test_diagnostics;
use crate::tests::utils::test_diagnostics_with_library;
use crate::tests::utils::with_db;

// A 2-arg call binds to the 2-arg overload even though the 1-arg overload is
// declared first (and would be the naive first-match). The return types differ
// (INT vs STRING), so the assignment only type-checks if the *right* overload
// was selected.
#[rstest]
fn call_binds_to_arity_matching_overload(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION foo : INT
VAR_INPUT a : INT; END_VAR
    foo := a;
END_FUNCTION

FUNCTION foo : STRING
VAR_INPUT a : INT; b : INT; END_VAR
    foo := 'x';
END_FUNCTION

FUNCTION test : INT
VAR
    i : INT;
    s : STRING;
END_VAR
    i := foo(1);        // -> foo/1 : INT
    s := foo(1, 2);     // -> foo/2 : STRING
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

// Selecting the wrong overload would surface as a type error: if `foo(1, 2)`
// bound to the 1-arg INT overload, assigning its result to a STRING fails.
#[rstest]
fn wrong_overload_would_type_error(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION foo : INT
VAR_INPUT a : INT; END_VAR
    foo := a;
END_FUNCTION

FUNCTION foo : STRING
VAR_INPUT a : INT; b : INT; END_VAR
    foo := 'x';
END_FUNCTION

FUNCTION test : INT
VAR i : INT; END_VAR
    i := foo(1, 2);     // foo/2 returns STRING -> STRING := INT is a type error
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:14:10 ]
        |
     13 | VAR i : INT; END_VAR
        |     |
        |     `-- 'i' is declared here
     14 |     i := foo(1, 2);     // foo/2 returns STRING -> STRING := INT is a type error
        |          ^^^^|^^^^
        |              `------ expected 'INT', got 'STRING'
    ----'
    ");
}

// Same arity, different parameter TYPE is a legal overload set (not a
// duplicate), and a call binds by argument type. Distinct return types (INT vs
// BOOL) make a wrong pick a type error, so a clean run proves correct selection.
#[rstest]
fn overload_by_parameter_type(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION describe : INT
VAR_INPUT x : INT; END_VAR
    describe := 1;
END_FUNCTION

FUNCTION describe : BOOL
VAR_INPUT x : REAL; END_VAR
    describe := TRUE;
END_FUNCTION

FUNCTION test : INT
VAR i : INT; r : REAL; n : INT; b : BOOL; END_VAR
    n := describe(i);   // -> describe(INT) : INT
    b := describe(r);   // -> describe(REAL) : BOOL
    test := n;
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

// When an argument fits several overloads and none is an exact match, the
// compiler refuses to guess and reports E0809. `pick(1)` — the untyped literal
// widens to both DINT and LINT.
#[rstest]
fn ambiguous_overload_is_rejected(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION pick : INT
VAR_INPUT x : DINT; END_VAR
    pick := 1;
END_FUNCTION

FUNCTION pick : INT
VAR_INPUT x : LINT; END_VAR
    pick := 2;
END_FUNCTION

FUNCTION test : INT
    test := pick(1);
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:13:13 ]
        |
      2 | FUNCTION pick : INT
        |          ^^|^
        |            `--- a candidate is declared here
        |
      7 | FUNCTION pick : INT
        |          ^^|^
        |            `--- a candidate is declared here
        |
     13 |     test := pick(1);
        |             ^^|^
        |               `--- call to 'pick' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pick one with a typed literal, such as `DINT#5`, or a variable of that type
        |
        | Note: an argument widens to each overload
    ----'
    ");
}

// An argument count with no matching overload keeps the first-match, so the
// ordinary arity error still surfaces (no silent success).
#[rstest]
fn no_matching_arity_reports_error(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION foo : INT
VAR_INPUT a : INT; END_VAR
    foo := a;
END_FUNCTION

FUNCTION foo : INT
VAR_INPUT a : INT; b : INT; END_VAR
    foo := a + b;
END_FUNCTION

FUNCTION test : INT
VAR x : INT; END_VAR
    test := foo(x, x, x);   // no 3-arg overload
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0801] Error: wrong number of arguments
        ,-[ file:///test0.st:14:13 ]
        |
     14 |     test := foo(x, x, x);   // no 3-arg overload
        |             ^|^
        |              `--- no overload of 'foo' takes 3 parameters
    ----'
    ");
}

/// An argument TYPE no overload accepts is E0810, naming what was passed and
/// what each overload takes. The first overload used to stand in and report
/// its own parameter mismatch: "expected 'CHAR', got 'DATE'" for a date
/// assertion, a type nobody wrote.
#[rstest]
fn no_matching_type_names_the_overloads(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION take : INT
VAR_INPUT v : INT; END_VAR
    take := v;
END_FUNCTION

FUNCTION take : INT
VAR_INPUT v : REAL; END_VAR
    take := 2;
END_FUNCTION

FUNCTION caller : INT
    caller := take('text');
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0810] Error: no matching overload
        ,-[ file:///test0.st:13:15 ]
        |
      2 | FUNCTION take : INT
        |          ^^|^
        |            `--- overload accepting (INT)
        |
      7 | FUNCTION take : INT
        |          ^^|^
        |            `--- overload accepting (REAL)
        |
     13 |     caller := take('text');
        |               ^^|^
        |                 `--- no overload of 'take' accepts (STRING)
    ----'
    ");
}

/// A set where only some overloads take the argument count: the types are
/// what failed, so it is E0810 listing every overload, not the arity error.
#[rstest]
fn no_matching_type_in_a_mixed_arity_set(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION take : INT
VAR_INPUT v : INT; END_VAR
    take := v;
END_FUNCTION

FUNCTION take : INT
VAR_INPUT a : INT; b : INT; END_VAR
    take := a + b;
END_FUNCTION

FUNCTION caller : INT
    caller := take(TRUE);
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0810] Error: no matching overload
        ,-[ file:///test0.st:13:15 ]
        |
      2 | FUNCTION take : INT
        |          ^^|^
        |            `--- overload accepting (INT)
        |
      7 | FUNCTION take : INT
        |          ^^|^
        |            `--- overload accepting (INT, INT)
        |
     13 |     caller := take(TRUE);
        |               ^^|^
        |                 `--- no overload of 'take' accepts (BOOL)
    ----'
    ");
}

/// An argument whose type comes from an ADJUSTMENT — array indexing, struct
/// field access, dereference — must be classified by its adjusted type.
///
/// HIR records `arr[0]` as the ARRAY type with the element type in the
/// adjustment, so overload resolution reading the RAW type saw an array,
/// matched no elementary parameter, and silently selected an unrelated
/// overload: `ASSERT_EQ(arr[0], 5)` picked the CHAR one and failed with
/// "expected 'CHAR', got 'INT'".
#[rstest]
fn overload_selected_from_adjusted_argument_type(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION take : INT
VAR_INPUT v : INT; END_VAR
    take := 1;
END_FUNCTION

FUNCTION take : INT
VAR_INPUT v : REAL; END_VAR
    take := 2;
END_FUNCTION

FUNCTION caller : INT
VAR
    arr : ARRAY[0..3] OF INT;
    reals : ARRAY[0..3] OF REAL;
    s : STRUCT a : INT; b : REAL; END_STRUCT;
END_VAR
    caller := take(arr[0]) + take(reals[0]) + take(s.a) + take(s.b);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

/// Dominance: an overload at least as good on every argument and strictly
/// better on one wins. `(REAL, REAL)` beats `(LREAL, LREAL)` for a
/// `(REAL, INT)` call — exact beats widened on the first argument, tie on the
/// second. The result types differ (REAL vs LREAL), so the clean assignment
/// to a REAL proves WHICH overload was picked, not merely that one was.
#[rstest]
fn dominant_overload_wins(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION scale : REAL
VAR_INPUT a : REAL; b : REAL; END_VAR
    scale := a;
END_FUNCTION

FUNCTION scale : LREAL
VAR_INPUT a : LREAL; b : LREAL; END_VAR
    scale := a;
END_FUNCTION

FUNCTION caller : REAL
VAR x : REAL; n : INT; END_VAR
    caller := scale(x, n);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

/// A literal argument counts as exact against its DEFAULT type: `2.0` is a
/// REAL exactly and an LREAL only by widening, so `(REAL, REAL)` dominates
/// even with an INT literal alongside.
#[rstest]
fn literal_defaults_drive_dominance(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION scale : REAL
VAR_INPUT a : REAL; b : REAL; END_VAR
    scale := a;
END_FUNCTION

FUNCTION scale : LREAL
VAR_INPUT a : LREAL; b : LREAL; END_VAR
    scale := a;
END_FUNCTION

FUNCTION caller : REAL
    caller := scale(2.0, 10);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

/// Incomparable candidates stay ambiguous: each is better on a different
/// argument, and dominance never picks by majority.
#[rstest]
fn incomparable_overloads_stay_ambiguous(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION mix : INT
VAR_INPUT a : INT; b : LREAL; END_VAR
    mix := 1;
END_FUNCTION

FUNCTION mix : INT
VAR_INPUT a : DINT; b : REAL; END_VAR
    mix := 2;
END_FUNCTION

FUNCTION caller : INT
VAR i : INT; r : REAL; END_VAR
    caller := mix(i, r);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:14:15 ]
        |
      2 | FUNCTION mix : INT
        |          ^|^
        |           `--- a candidate is declared here
        |
      7 | FUNCTION mix : INT
        |          ^|^
        |           `--- a candidate is declared here
        |
     14 |     caller := mix(i, r);
        |               ^|^
        |                `--- call to 'mix' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pick one with a typed literal, such as `DINT#5`, or a variable of that type
        |
        | Note: an argument widens to each overload
    ----'
    ");
}

/// Two candidates widened everywhere tie exactly; nothing dominates, so the
/// call is ambiguous and asks for a cast.
#[rstest]
fn equally_widened_overloads_stay_ambiguous(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION up : DINT
VAR_INPUT a : DINT; END_VAR
    up := 1;
END_FUNCTION

FUNCTION up : LREAL
VAR_INPUT a : LREAL; END_VAR
    up := 2;
END_FUNCTION

FUNCTION caller : INT
VAR s : SINT; END_VAR
    caller := up(s);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:14:15 ]
        |
      2 | FUNCTION up : DINT
        |          ^|
        |           `-- a candidate is declared here
        |
      7 | FUNCTION up : LREAL
        |          ^|
        |           `-- a candidate is declared here
        |
     14 |     caller := up(s);
        |               ^|
        |                `-- call to 'up' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pick one with a typed literal, such as `DINT#5`, or a variable of that type
        |
        | Note: an argument widens to each overload
    ----'
    ");
}

// -- RETURN-directed overloads: same params, different returns ---------------

// The pair is legal (E0117 compares params AND return), and the consuming
// site's type picks: each assignment resolves its own overload.
#[rstest]
fn valid_return_overloads_pick_by_target(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION fn1 : INT
        VAR t : TIME; lt : LTIME; END_VAR
            t := G();
            lt := G();
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// An initializer's declared type directs the pick too.
#[rstest]
fn valid_return_overload_in_initializer(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION fn1 : INT
        VAR t : TIME := G(); END_VAR
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// Assigning to the function's own name targets its return slot.
#[rstest]
fn valid_return_overload_into_return_slot(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION fn1 : TIME
            fn1 := G();
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// A site with no expected type cannot pick: an operator operand is consumed
// by the OPERATOR, not the assignment. Bind the call first, or cast.
#[rstest]
fn invalid_return_overload_without_context(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION fn1 : INT
        VAR t : TIME; END_VAR
            t := G() + T#1ms;
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:10:18 ]
        |
      2 |         FUNCTION G : TIME
        |                  |
        |                  `-- a candidate is declared here
        |
      5 |         FUNCTION G : LTIME
        |                  |
        |                  `-- a candidate is declared here
        |
     10 |             t := G() + T#1ms;
        |                  |
        |                  `-- call to 'G' is ambiguous: 2 overloads accept these arguments
        |
        | Help: assign the call to a variable of that type
        |
        | Note: the overloads differ only in their return type, and nothing here expects one
    ----'
    ");
}

// A zero-argument call over fully-defaulted DISTINCT-param overloads used to
// pick the last candidate silently (the all-exact slot is vacuously true for
// the empty argument tuple); it is ambiguous and says so now.
#[rstest]
fn invalid_zero_arg_defaulted_overloads_ambiguous(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION H : INT
        VAR_INPUT a : INT := 1; END_VAR
            H := 1;
        END_FUNCTION
        FUNCTION H : INT
        VAR_INPUT b : REAL := 1.0; END_VAR
            H := 2;
        END_FUNCTION
        FUNCTION fn1 : INT
            fn1 := H();
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:11:20 ]
        |
      2 |         FUNCTION H : INT
        |                  |
        |                  `-- a candidate is declared here
        |
      6 |         FUNCTION H : INT
        |                  |
        |                  `-- a candidate is declared here
        |
     11 |             fn1 := H();
        |                    |
        |                    `-- call to 'H' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pass one of those inputs to pick an overload
        |
        | Note: the overloads differ only in inputs this call leaves to their defaults
    ----'
    ");
}

// The WHILE-condition shape: one ambiguous call, ONE diagnostic.
#[rstest]
fn invalid_return_overload_in_while_condition(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION fn1 : INT
        VAR t : TIME; END_VAR
            WHILE G() - t < T#60ms DO
            END_WHILE;
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:10:19 ]
        |
      2 |         FUNCTION G : TIME
        |                  |
        |                  `-- a candidate is declared here
        |
      5 |         FUNCTION G : LTIME
        |                  |
        |                  `-- a candidate is declared here
        |
     10 |             WHILE G() - t < T#60ms DO
        |                   |
        |                   `-- call to 'G' is ambiguous: 2 overloads accept these arguments
        |
        | Help: assign the call to a variable of that type
        |
        | Note: the overloads differ only in their return type, and nothing here expects one
    ----'
    ");
}

// A discarded statement call has no target: ambiguous, named candidates.
#[rstest]
fn invalid_return_overload_as_statement(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION fn1 : INT
            G();
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
       ,-[ file:///test0.st:9:13 ]
       |
     2 |         FUNCTION G : TIME
       |                  |
       |                  `-- a candidate is declared here
       |
     5 |         FUNCTION G : LTIME
       |                  |
       |                  `-- a candidate is declared here
       |
     9 |             G();
       |             |
       |             `-- call to 'G' is ambiguous: 2 overloads accept these arguments
       |
       | Help: assign the call to a variable of that type
       |
       | Note: the overloads differ only in their return type, and nothing here expects one
    ---'
    ");
}

// An argument of an overloaded call: the inner pick would need the outer's
// choice and vice versa. The inner call errors rather than guessing.
#[rstest]
fn invalid_return_overload_as_overloaded_argument(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION G : TIME
            G := T#1ms;
        END_FUNCTION
        FUNCTION G : LTIME
            G := LTIME#2ms;
        END_FUNCTION
        FUNCTION f : INT
        VAR_INPUT x : TIME; END_VAR
            f := 1;
        END_FUNCTION
        FUNCTION f : INT
        VAR_INPUT x : LTIME; END_VAR
            f := 2;
        END_FUNCTION
        FUNCTION fn1 : INT
            fn1 := f(x := G());
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:17:27 ]
        |
      2 |         FUNCTION G : TIME
        |                  |
        |                  `-- a candidate is declared here
        |
      5 |         FUNCTION G : LTIME
        |                  |
        |                  `-- a candidate is declared here
        |
     17 |             fn1 := f(x := G());
        |                           |
        |                           `-- call to 'G' is ambiguous: 2 overloads accept these arguments
        |
        | Help: assign the call to a variable of that type
        |
        | Note: the overloads differ only in their return type, and nothing here expects one
    ----'
    ");
}

// A call supplying every declared parameter beats a candidate padded out with
// defaults: `add(10)` is add/1, not an ambiguity with add/2's default.
#[rstest]
fn valid_full_arity_beats_defaulted(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION add : INT
        VAR_INPUT a : INT; END_VAR
            add := a + 1;
        END_FUNCTION
        FUNCTION add : INT
        VAR_INPUT a : INT; b : INT := 5; END_VAR
            add := a + b;
        END_FUNCTION
        FUNCTION fn1 : INT
            fn1 := add(10);
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// Two candidates each padding ONE default: neither is the no-padding
// candidate, so the arity preference has nothing to prefer — ambiguous by
// the same rule as the zero-argument set, never first-match.
#[rstest]
fn invalid_equal_default_padding_stays_ambiguous(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION add : INT
        VAR_INPUT a : INT; b : INT := 1; END_VAR
            add := 1;
        END_FUNCTION
        FUNCTION add : INT
        VAR_INPUT a : INT; c : REAL := 1.0; END_VAR
            add := 2;
        END_FUNCTION
        FUNCTION fn1 : INT
            fn1 := add(10);
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:11:20 ]
        |
      2 |         FUNCTION add : INT
        |                  ^|^
        |                   `--- a candidate is declared here
        |
      6 |         FUNCTION add : INT
        |                  ^|^
        |                   `--- a candidate is declared here
        |
     11 |             fn1 := add(10);
        |                    ^|^
        |                     `--- call to 'add' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pass one of those inputs to pick an overload
        |
        | Note: the overloads differ only in inputs this call leaves to their defaults
    ----'
    ");
}

// A literal with NO exact candidate: `5` is INT by default, so REAL and
// LREAL are both promotions and neither dominates — E0809, the same answer
// a variable gets. A literal's default type is a compiler notion; this pins
// that it does not grow special promotion rules of its own.
#[rstest]
fn invalid_literal_with_only_promoted_candidates(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION conv : INT
        VAR_INPUT a : REAL; END_VAR
            conv := 1;
        END_FUNCTION
        FUNCTION conv : INT
        VAR_INPUT a : LREAL; END_VAR
            conv := 2;
        END_FUNCTION
        FUNCTION fn1 : INT
            fn1 := conv(5);
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:11:20 ]
        |
      2 |         FUNCTION conv : INT
        |                  ^^|^
        |                    `--- a candidate is declared here
        |
      6 |         FUNCTION conv : INT
        |                  ^^|^
        |                    `--- a candidate is declared here
        |
     11 |             fn1 := conv(5);
        |                    ^^|^
        |                      `--- call to 'conv' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pick one with a typed literal, such as `DINT#5`, or a variable of that type
        |
        | Note: an argument widens to each overload
    ----'
    ");
}

// THREE candidates where one dominates the other two, which are incomparable
// with EACH OTHER: the undominated set is a full filter, not a pairwise
// reduction, so the dominator wins regardless of declaration order. The
// (INT, INT) candidate is exact on both arguments; the mixed pair each widen
// one argument and would deadlock a reduction that met them first.
#[rstest]
fn valid_dominator_beats_incomparable_pair(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION mix : INT
        VAR_INPUT a : DINT; b : INT; END_VAR
            mix := 1;
        END_FUNCTION
        FUNCTION mix : INT
        VAR_INPUT a : INT; b : DINT; END_VAR
            mix := 2;
        END_FUNCTION
        FUNCTION mix : INT
        VAR_INPUT a : INT; b : INT; END_VAR
            mix := 3;
        END_FUNCTION
        FUNCTION fn1 : INT
        VAR i : INT; j : INT; END_VAR
            fn1 := mix(i, j);
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// THREE-way incomparable: each candidate is better on a different argument.
// The diagnostic counts and names all three.
#[rstest]
fn invalid_three_way_incomparable_names_all(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION mix : INT
        VAR_INPUT a : INT; b : LREAL; c : LREAL; END_VAR
            mix := 1;
        END_FUNCTION
        FUNCTION mix : INT
        VAR_INPUT a : LREAL; b : INT; c : LREAL; END_VAR
            mix := 2;
        END_FUNCTION
        FUNCTION mix : INT
        VAR_INPUT a : LREAL; b : LREAL; c : INT; END_VAR
            mix := 3;
        END_FUNCTION
        FUNCTION fn1 : INT
        VAR i : INT; j : INT; k : INT; END_VAR
            fn1 := mix(i, j, k);
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:16:20 ]
        |
      2 |         FUNCTION mix : INT
        |                  ^|^
        |                   `--- a candidate is declared here
        |
      6 |         FUNCTION mix : INT
        |                  ^|^
        |                   `--- a candidate is declared here
        |
     10 |         FUNCTION mix : INT
        |                  ^|^
        |                   `--- a candidate is declared here
        |
     16 |             fn1 := mix(i, j, k);
        |                    ^|^
        |                     `--- call to 'mix' is ambiguous: 3 overloads accept these arguments
        |
        | Help: pick one with a typed literal, such as `DINT#5`, or a variable of that type
        |
        | Note: an argument widens to each overload
    ----'
    ");
}

/// The `ASSERT_EQ` shape: one overload per elementary type, called with a
/// bare literal. The literal's DEFAULT type is the exact match, so `'a'`
/// picks STRING and `0` picks INT - untyped does not mean ambiguous.
#[rstest]
fn a_bare_literal_picks_its_default_overload(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION eq : INT
VAR_INPUT v : CHAR; END_VAR
    eq := 1;
END_FUNCTION

FUNCTION eq : INT
VAR_INPUT v : STRING; END_VAR
    eq := 2;
END_FUNCTION

FUNCTION eq : INT
VAR_INPUT v : SINT; END_VAR
    eq := 3;
END_FUNCTION

FUNCTION eq : INT
VAR_INPUT v : INT; END_VAR
    eq := 4;
END_FUNCTION

FUNCTION caller : INT
    caller := eq('a') + eq('word') + eq(0);
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

/// With the default gone from the set, the literal takes the type that is
/// left - the same adoption the inference table performs, so the overload
/// chosen and the coercion that follows agree.
#[rstest]
fn a_bare_literal_adopts_the_only_type_offered(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION eq : INT
VAR_INPUT v : CHAR; END_VAR
    eq := 1;
END_FUNCTION

FUNCTION eq : INT
VAR_INPUT v : BOOL; END_VAR
    eq := 2;
END_FUNCTION

FUNCTION caller : INT
    caller := eq('a');
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

/// And a value no candidate can hold is still no match: the literal is
/// measured against each parameter, not waved through.
#[rstest]
fn no_matching_overload_for_an_oversized_bare_literal(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION eq : INT
VAR_INPUT v : CHAR; END_VAR
    eq := 1;
END_FUNCTION

FUNCTION eq : INT
VAR_INPUT v : BOOL; END_VAR
    eq := 2;
END_FUNCTION

FUNCTION caller : INT
    caller := eq('word');
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0810] Error: no matching overload
        ,-[ file:///test0.st:13:15 ]
        |
      2 | FUNCTION eq : INT
        |          ^|
        |           `-- overload accepting (CHAR)
        |
      7 | FUNCTION eq : INT
        |          ^|
        |           `-- overload accepting (BOOL)
        |
     13 |     caller := eq('word');
        |               ^|
        |                `-- no overload of 'eq' accepts (STRING)
    ----'
    ");
}

/// Two overloads declaring the same inline type have one signature: the
/// types are compared as the coercion compares them, by structure.
#[rstest]
fn identical_inline_parameters_are_one_signature(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Dup : INT VAR_INPUT r : REF_TO INT; END_VAR Dup := 1; END_FUNCTION
FUNCTION Dup : INT VAR_INPUT r : REF_TO INT; END_VAR Dup := 2; END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:3:10 ]
       |
     2 | FUNCTION Dup : INT VAR_INPUT r : REF_TO INT; END_VAR Dup := 1; END_FUNCTION
       |          ^|^
       |           `--- 'Dup(r := REF_TO INT) : INT' is declared here
     3 | FUNCTION Dup : INT VAR_INPUT r : REF_TO INT; END_VAR Dup := 2; END_FUNCTION
       |          ^|^
       |           `--- 'Dup(r := REF_TO INT) : INT' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note: overloads are told apart by the types they take and give
    ---'
    ");
}

/// An argument that fails to resolve is reported once: the overloads are
/// not tried, so the other arguments are not checked against the first one.
#[rstest]
fn an_unresolved_argument_selects_nothing(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Which : INT VAR_INPUT a : INT; b : INT; END_VAR Which := 1; END_FUNCTION
FUNCTION Which : INT VAR_INPUT a : REAL; b : REAL; END_VAR Which := 2; END_FUNCTION

FUNCTION caller : INT
VAR r : REAL; END_VAR
    caller := Which(nope, r);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0201] Error: unknown name
       ,-[ file:///test0.st:7:21 ]
       |
     7 |     caller := Which(nope, r);
       |                     ^^|^
       |                       `--- no item 'nope' found in scope
    ---'
    ");
}

/// What fits two overloads equally is still ambiguous: an instance of both
/// interfaces, and NULL for two references. No cast helps either, and the
/// note says what does: naming the parameter, when the overloads name it
/// differently, or a variable of the reference type.
#[rstest]
fn an_implementer_of_both_or_null_stays_ambiguous(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE IA METHOD A : INT END_METHOD END_INTERFACE
INTERFACE IB METHOD B : INT END_METHOD END_INTERFACE
FUNCTION_BLOCK Both IMPLEMENTS IA, IB
    METHOD PUBLIC A : INT A := 1; END_METHOD
    METHOD PUBLIC B : INT B := 2; END_METHOD
END_FUNCTION_BLOCK
TYPE RI : REF_TO INT; RR : REF_TO REAL; END_TYPE

FUNCTION Dev : INT VAR_IN_OUT d : IA; END_VAR Dev := 1; END_FUNCTION
FUNCTION Dev : INT VAR_IN_OUT d : IB; END_VAR Dev := 2; END_FUNCTION
FUNCTION Dev2 : INT VAR_IN_OUT da : IA; END_VAR Dev2 := 1; END_FUNCTION
FUNCTION Dev2 : INT VAR_IN_OUT db : IB; END_VAR Dev2 := 2; END_FUNCTION
FUNCTION Nul : INT VAR_INPUT r : RI; END_VAR Nul := 1; END_FUNCTION
FUNCTION Nul : INT VAR_INPUT r : RR; END_VAR Nul := 2; END_FUNCTION

FUNCTION_BLOCK Caller
VAR b : Both; x : INT; END_VAR
    x := Dev(b);
    x := Dev2(b);
    x := Nul(NULL);
END_FUNCTION_BLOCK
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:19:10 ]
        |
     10 | FUNCTION Dev : INT VAR_IN_OUT d : IA; END_VAR Dev := 1; END_FUNCTION
        |          ^|^
        |           `--- a candidate is declared here
     11 | FUNCTION Dev : INT VAR_IN_OUT d : IB; END_VAR Dev := 2; END_FUNCTION
        |          ^|^
        |           `--- a candidate is declared here
        |
     19 |     x := Dev(b);
        |          ^|^
        |           `--- call to 'Dev' is ambiguous: 2 overloads accept these arguments
        |
        | Note 1: 'Both' implements the interface each overload takes
        |
        | Note 2: they name that parameter alike, so no call can pick one of them with this argument
    ----'
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:20:10 ]
        |
     12 | FUNCTION Dev2 : INT VAR_IN_OUT da : IA; END_VAR Dev2 := 1; END_FUNCTION
        |          ^^|^
        |            `--- a candidate is declared here
     13 | FUNCTION Dev2 : INT VAR_IN_OUT db : IB; END_VAR Dev2 := 2; END_FUNCTION
        |          ^^|^
        |            `--- a candidate is declared here
        |
     20 |     x := Dev2(b);
        |          ^^|^
        |            `--- call to 'Dev2' is ambiguous: 2 overloads accept these arguments
        |
        | Note 1: 'Both' implements the interface each overload takes
        |
        | Note 2: they name that parameter differently: naming it picks one, as 'da := ...' or 'db := ...'
    ----'
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:21:10 ]
        |
     14 | FUNCTION Nul : INT VAR_INPUT r : RI; END_VAR Nul := 1; END_FUNCTION
        |          ^|^
        |           `--- a candidate is declared here
     15 | FUNCTION Nul : INT VAR_INPUT r : RR; END_VAR Nul := 2; END_FUNCTION
        |          ^|^
        |           `--- a candidate is declared here
        |
     21 |     x := Nul(NULL);
        |          ^|^
        |           `--- call to 'Nul' is ambiguous: 2 overloads accept these arguments
        |
        | Help: pass a variable of the reference type
        |
        | Note: NULL is a reference of any type
    ----'
    ");
}

/// A literal between a type it adopts (SINT, which holds 5) and one its
/// default type widens to (DINT) ranks them alike: neither is its default,
/// so the call is ambiguous rather than picking the narrower or the wider.
#[rstest]
fn a_literal_between_an_adoption_and_a_widening_is_ambiguous(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Lit : INT VAR_INPUT v : SINT; END_VAR Lit := 1; END_FUNCTION
FUNCTION Lit : INT VAR_INPUT v : DINT; END_VAR Lit := 2; END_FUNCTION

FUNCTION caller : INT
    caller := Lit(5);
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
       ,-[ file:///test0.st:6:15 ]
       |
     2 | FUNCTION Lit : INT VAR_INPUT v : SINT; END_VAR Lit := 1; END_FUNCTION
       |          ^|^
       |           `--- a candidate is declared here
     3 | FUNCTION Lit : INT VAR_INPUT v : DINT; END_VAR Lit := 2; END_FUNCTION
       |          ^|^
       |           `--- a candidate is declared here
       |
     6 |     caller := Lit(5);
       |               ^|^
       |                `--- call to 'Lit' is ambiguous: 2 overloads accept these arguments
       |
       | Help: pick one with a typed literal, such as `DINT#5`, or a variable of that type
       |
       | Note: an argument widens to each overload
    ---'
    ");
}

/// What the overload set is keyed on is the input and in-out TYPES as the
/// coercion sees them, their count and the return: a STRING capacity, a
/// subrange's bounds, the parameter's section or its name alone do not make
/// another overload, and a second declaration so is a duplicate. A METHOD
/// has no overloads at all.
#[rstest]
fn what_does_not_make_an_overload(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Cap : INT VAR_INPUT s : STRING[8]; END_VAR Cap := 1; END_FUNCTION
FUNCTION Cap : INT VAR_INPUT s : STRING[80]; END_VAR Cap := 2; END_FUNCTION

FUNCTION Sub : INT VAR_INPUT x : INT (0..10); END_VAR Sub := 1; END_FUNCTION
FUNCTION Sub : INT VAR_INPUT x : INT; END_VAR Sub := 2; END_FUNCTION

FUNCTION Kind : INT VAR_INPUT x : INT; END_VAR Kind := 1; END_FUNCTION
FUNCTION Kind : INT VAR_IN_OUT x : INT; END_VAR Kind := 2; END_FUNCTION

FUNCTION Named : INT VAR_INPUT a : INT; b : REAL; END_VAR Named := 1; END_FUNCTION
FUNCTION Named : INT VAR_INPUT b : INT; a : REAL; END_VAR Named := 2; END_FUNCTION

FUNCTION_BLOCK Fb
    METHOD PUBLIC M : INT VAR_INPUT x : INT; END_VAR M := 1; END_METHOD
    METHOD PUBLIC M : INT VAR_INPUT x : REAL; END_VAR M := 2; END_METHOD
END_FUNCTION_BLOCK
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:3:10 ]
       |
     2 | FUNCTION Cap : INT VAR_INPUT s : STRING[8]; END_VAR Cap := 1; END_FUNCTION
       |          ^|^
       |           `--- 'Cap(s := STRING) : INT' is declared here
     3 | FUNCTION Cap : INT VAR_INPUT s : STRING[80]; END_VAR Cap := 2; END_FUNCTION
       |          ^|^
       |           `--- 'Cap(s := STRING) : INT' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note: overloads are told apart by the types they take and give
    ---'
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:6:10 ]
       |
     5 | FUNCTION Sub : INT VAR_INPUT x : INT (0..10); END_VAR Sub := 1; END_FUNCTION
       |          ^|^
       |           `--- 'Sub(x := INT (0..10)) : INT' is declared here
     6 | FUNCTION Sub : INT VAR_INPUT x : INT; END_VAR Sub := 2; END_FUNCTION
       |          ^|^
       |           `--- 'Sub(x := INT) : INT' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note 1: overloads are told apart by the types they take and give
       |
       | Note 2: a subrange is the integer type it narrows
    ---'
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:9:10 ]
       |
     8 | FUNCTION Kind : INT VAR_INPUT x : INT; END_VAR Kind := 1; END_FUNCTION
       |          ^^|^
       |            `--- 'Kind(x := INT) : INT' is declared here
     9 | FUNCTION Kind : INT VAR_IN_OUT x : INT; END_VAR Kind := 2; END_FUNCTION
       |          ^^|^
       |            `--- 'Kind(x := INT) : INT' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note: overloads are told apart by the types they take and give
    ---'
    [E0117] Error: duplicate overload
        ,-[ file:///test0.st:12:10 ]
        |
     11 | FUNCTION Named : INT VAR_INPUT a : INT; b : REAL; END_VAR Named := 1; END_FUNCTION
        |          ^^|^^
        |            `---- 'Named(a := INT, b := REAL) : INT' is declared here
     12 | FUNCTION Named : INT VAR_INPUT b : INT; a : REAL; END_VAR Named := 2; END_FUNCTION
        |          ^^|^^
        |            `---- 'Named(b := INT, a := REAL) : INT' repeats an overload
        |
        | Help: change what one of them takes or gives, or rename it
        |
        | Note: overloads are told apart by the types they take and give
    ----'
    [E0108] Error: duplicate method declaration
        ,-[ file:///test0.st:16:19 ]
        |
     15 |     METHOD PUBLIC M : INT VAR_INPUT x : INT; END_VAR M := 1; END_METHOD
        |                   |
        |                   `-- method 'M' is already declared here
     16 |     METHOD PUBLIC M : INT VAR_INPUT x : REAL; END_VAR M := 2; END_METHOD
        |                   |
        |                   `-- duplicate method 'M'
    ----'
    ");
}

// -- Overloads that differ in their outputs ---------------------------------

/// The pair every output test below starts from: the same input, outputs of
/// two widths.
const SPLIT: &str = r#"
FUNCTION split
VAR_INPUT IN : DINT; END_VAR
VAR_OUTPUT HI, LO : INT; END_VAR
    HI := 1;
    LO := 2;
END_FUNCTION

FUNCTION split
VAR_INPUT IN : DINT; END_VAR
VAR_OUTPUT HI, LO : DINT; END_VAR
    HI := IN / 1000;
    LO := IN MOD 1000;
END_FUNCTION
"#;

/// The variables a call writes the outputs into pick the overload, by `=>`
/// or by position, one output being enough.
#[rstest]
fn valid_outputs_pick_the_overload(mut with_db: RootDatabase) {
    let caller = r#"
FUNCTION caller : DINT
VAR n : DINT; a, b : INT; c, d : DINT; END_VAR
    split(IN := n, HI => a, LO => b);  // INT
    split(IN := n, HI => c, LO => d);  // DINT
    split(IN := n, LO => d);           // DINT
    split(n, a, b);                    // INT
    caller := a + b + c + d;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[SPLIT, caller]), @r"");
}

/// A call that writes none of the outputs the overloads differ in cannot
/// pick one, as a call whose return nothing takes cannot.
#[rstest]
fn invalid_unbound_outputs_stay_ambiguous(mut with_db: RootDatabase) {
    let caller = r#"
FUNCTION caller : DINT
VAR n : DINT; END_VAR
    split(IN := n);
    caller := n;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[SPLIT, caller]), @r"
    [E0809] Error: ambiguous overloaded call
       ,-[ file:///test1.st:4:5 ]
       |
     4 |     split(IN := n);
       |     ^^|^^
       |       `---- call to 'split' is ambiguous: 2 overloads accept these arguments
       |
       |-[ file:///test0.st:2:10 ]
       |
     2 | FUNCTION split
       |          ^^|^^
       |            `---- a candidate is declared here
       |
     9 | FUNCTION split
       |          ^^|^^
       |            `---- a candidate is declared here
       |
       | Help: bind 'HI' to a variable of the type you want
       |
       | Note: the overloads differ in outputs this call does not bind
    ---'
    ");
}

/// An output a call does not write is named, when the overloads differ in
/// how many outputs they have.
#[rstest]
fn invalid_a_missing_output_is_named(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION read
VAR_OUTPUT HI : INT; END_VAR
    HI := 1;
END_FUNCTION

FUNCTION read
VAR_OUTPUT HI, LO : INT; END_VAR
    HI := 2;
    LO := 3;
END_FUNCTION

FUNCTION caller : INT
VAR x, y : INT; END_VAR
    read(HI => x, LO => y);
    read(HI => x);
    caller := x + y;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0809] Error: ambiguous overloaded call
        ,-[ file:///test0.st:16:5 ]
        |
      2 | FUNCTION read
        |          ^^|^
        |            `--- a candidate is declared here
        |
      7 | FUNCTION read
        |          ^^|^
        |            `--- a candidate is declared here
        |
     16 |     read(HI => x);
        |     ^^|^
        |       `--- call to 'read' is ambiguous: 2 overloads accept these arguments
        |
        | Help: bind 'LO' to a variable of the type you want
        |
        | Note: the overloads differ in outputs this call does not bind
    ----'
    ");
}

/// An output that widens into its variable from each overload picks none of
/// them, as an argument that widens to each does not.
#[rstest]
fn invalid_an_output_widening_from_each_stays_ambiguous(mut with_db: RootDatabase) {
    let caller = r#"
FUNCTION caller : DINT
VAR n : DINT; wide : LINT; END_VAR
    split(IN := n, HI => wide);
    caller := n;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[SPLIT, caller]), @r"
    [E0809] Error: ambiguous overloaded call
       ,-[ file:///test1.st:4:5 ]
       |
     4 |     split(IN := n, HI => wide);
       |     ^^|^^
       |       `---- call to 'split' is ambiguous: 2 overloads accept these arguments
       |
       |-[ file:///test0.st:2:10 ]
       |
     2 | FUNCTION split
       |          ^^|^^
       |            `---- a candidate is declared here
       |
     9 | FUNCTION split
       |          ^^|^^
       |            `---- a candidate is declared here
       |
       | Help: bind it to a variable of the type you want
       |
       | Note: an output widens into its variable from each overload
    ---'
    ");
}

/// A variable no output converts into: E0810 lists what the call writes the
/// outputs into, and what each overload's outputs are.
#[rstest]
fn no_overload_writes_into_the_variable(mut with_db: RootDatabase) {
    let caller = r#"
FUNCTION caller : DINT
VAR n : DINT; text : STRING; END_VAR
    split(IN := n, HI => text);
    caller := n;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[SPLIT, caller]), @r"
    [E0810] Error: no matching overload
       ,-[ file:///test1.st:4:5 ]
       |
     4 |     split(IN := n, HI => text);
       |     ^^|^^
       |       `---- no overload of 'split' accepts (DINT, HI => STRING)
       |
       |-[ file:///test0.st:2:10 ]
       |
     2 | FUNCTION split
       |          ^^|^^
       |            `---- overload accepting (DINT, HI => INT, LO => INT)
       |
     9 | FUNCTION split
       |          ^^|^^
       |            `---- overload accepting (DINT, HI => DINT, LO => DINT)
    ---'
    ");
}

/// A variable that is not found was reported there: the set picks nothing
/// on it, and reports nothing more.
#[rstest]
fn an_unresolved_output_selects_nothing(mut with_db: RootDatabase) {
    let caller = r#"
FUNCTION caller : DINT
VAR n : DINT; END_VAR
    split(IN := n, HI => nowhere);
    caller := n;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[SPLIT, caller]), @r"
    [E0201] Error: unknown name
       ,-[ file:///test1.st:4:26 ]
       |
     4 |     split(IN := n, HI => nowhere);
       |                          ^^^|^^^
       |                             `----- no item 'nowhere' found in scope
    ---'
    ");
}

/// The outputs count by their types, in order, as the inputs do: other
/// names, or an alias of the same type, make no overload.
#[rstest]
fn outputs_that_do_not_make_an_overload(mut with_db: RootDatabase) {
    let source = r#"
TYPE Count : INT; END_TYPE

FUNCTION Renamed VAR_OUTPUT a : INT; END_VAR a := 1; END_FUNCTION
FUNCTION Renamed VAR_OUTPUT b : INT; END_VAR b := 2; END_FUNCTION

FUNCTION Aliased VAR_OUTPUT q : INT; END_VAR q := 1; END_FUNCTION
FUNCTION Aliased VAR_OUTPUT q : Count; END_VAR q := 2; END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:5:10 ]
       |
     4 | FUNCTION Renamed VAR_OUTPUT a : INT; END_VAR a := 1; END_FUNCTION
       |          ^^^|^^^
       |             `----- 'Renamed(a => INT)' is declared here
     5 | FUNCTION Renamed VAR_OUTPUT b : INT; END_VAR b := 2; END_FUNCTION
       |          ^^^|^^^
       |             `----- 'Renamed(b => INT)' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note: overloads are told apart by the types they take and give
    ---'
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:8:10 ]
       |
     7 | FUNCTION Aliased VAR_OUTPUT q : INT; END_VAR q := 1; END_FUNCTION
       |          ^^^|^^^
       |             `----- 'Aliased(q => INT)' is declared here
     8 | FUNCTION Aliased VAR_OUTPUT q : Count; END_VAR q := 2; END_FUNCTION
       |          ^^^|^^^
       |             `----- 'Aliased(q => Count)' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note 1: overloads are told apart by the types they take and give
       |
       | Note 2: a TYPE declared of another type is that type
    ---'
    ");
}

/// The arguments decide first, as if the outputs were not there: an INT
/// argument picks the INT overload, whose output then widens into the DINT,
/// as `MOVE(IN := i, OUT => d)` always has.
#[rstest]
fn valid_the_arguments_decide_before_the_outputs(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION same
VAR_INPUT IN : INT; END_VAR
VAR_OUTPUT Q : INT; END_VAR
    Q := IN;
END_FUNCTION

FUNCTION same
VAR_INPUT IN : DINT; END_VAR
VAR_OUTPUT Q : DINT; END_VAR
    Q := IN;
END_FUNCTION

FUNCTION caller : DINT
VAR i : INT; d : DINT; END_VAR
    same(IN := i, Q => d);
    same(IN := 5, Q => d);
    caller := d;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

/// An output bound by position is written as the call writes it, among the
/// arguments, and each overload's label still lists its outputs.
#[rstest]
fn no_overload_writes_into_the_positional_variable(mut with_db: RootDatabase) {
    let caller = r#"
FUNCTION caller : DINT
VAR n : DINT; text : STRING; END_VAR
    split(n, text);
    caller := n;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[SPLIT, caller]), @r"
    [E0810] Error: no matching overload
       ,-[ file:///test1.st:4:5 ]
       |
     4 |     split(n, text);
       |     ^^|^^
       |       `---- no overload of 'split' accepts (DINT, STRING)
       |
       |-[ file:///test0.st:2:10 ]
       |
     2 | FUNCTION split
       |          ^^|^^
       |            `---- overload accepting (DINT, HI => INT, LO => INT)
       |
     9 | FUNCTION split
       |          ^^|^^
       |            `---- overload accepting (DINT, HI => DINT, LO => DINT)
    ---'
    ");
}

/// When no overload binds the arguments, one stands in so that the binding error
/// surfaces, and that error is all the call reports. An argument or a result
/// checked against the stand-in named a type nobody wrote, as `a := G(a, a, a)`
/// reported "expected 'INT', got 'LREAL'".
#[rstest]
fn an_overload_standing_in_reports_the_binding_alone(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE X
    FUNCTION G : INT
    VAR_INPUT x : INT; y : INT; END_VAR
        G := x + y;
    END_FUNCTION

    FUNCTION G : LREAL
    VAR_INPUT x : LREAL; y : LREAL; END_VAR
        G := x + y;
    END_FUNCTION
END_NAMESPACE

USING X;

PROGRAM P
VAR a : INT; s : STRING; END_VAR
    a := G(a, a, a);
    a := G(nope := a);
    a := G(x := a, x := a);
    a := G(a);
    a := G(s);
END_PROGRAM
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0801] Error: wrong number of arguments
        ,-[ file:///test0.st:18:10 ]
        |
     18 |     a := G(a, a, a);
        |          |
        |          `-- no overload of 'G' takes 3 parameters
    ----'
    [E0803] Error: unknown input parameter
        ,-[ file:///test0.st:19:12 ]
        |
     19 |     a := G(nope := a);
        |            ^^|^
        |              `--- unknown input parameter 'nope'
    ----'
    [E0103] Error: duplicate parameter
        ,-[ file:///test0.st:20:20 ]
        |
     20 |     a := G(x := a, x := a);
        |            ^^^|^^  ^^^|^^
        |               `------------ already passed here
        |                       |
        |                       `---- duplicate parameter 'x'
    ----'
    [E0802] Error: missing required parameter
        ,-[ file:///test0.st:21:10 ]
        |
      9 |     VAR_INPUT x : LREAL; y : LREAL; END_VAR
        |                          |
        |                          `-- parameter 'y' is declared here
        |
     21 |     a := G(a);
        |          |
        |          `-- call to 'G' is missing 1 required parameter: 'y'
        |
        | Note: a FUNCTION or METHOD call supplies every VAR_INPUT without a default
    ----'
    [E0802] Error: missing required parameter
        ,-[ file:///test0.st:22:10 ]
        |
      9 |     VAR_INPUT x : LREAL; y : LREAL; END_VAR
        |                          |
        |                          `-- parameter 'y' is declared here
        |
     22 |     a := G(s);
        |          |
        |          `-- call to 'G' is missing 1 required parameter: 'y'
        |
        | Note: a FUNCTION or METHOD call supplies every VAR_INPUT without a default
    ----'
    ");
}

/// A set over every elementary type runs to scores of overloads, and E0810 listed
/// each one, with its line: a few say what the set takes, and the count says the
/// rest are there.
#[rstest]
fn no_matching_type_lists_a_few_of_many_overloads(mut with_db: RootDatabase) {
    let mut source = String::new();
    for ty in [
        "SINT", "INT", "DINT", "LINT", "USINT", "UINT", "UDINT", "ULINT", "REAL", "LREAL",
    ] {
        source += &format!("FUNCTION take : BOOL\nVAR_INPUT v : {ty}; END_VAR\nEND_FUNCTION\n\n");
    }
    source += "FUNCTION test : BOOL\n    test := take(TRUE);\nEND_FUNCTION\n";

    assert_snapshot!(test_diagnostics(&mut with_db, &[&source]), @r"
    [E0810] Error: no matching overload
        ,-[ file:///test0.st:42:13 ]
        |
      1 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (SINT)
        |
      5 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (INT)
        |
      9 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (DINT)
        |
     13 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (LINT)
        |
     17 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (USINT)
        |
     21 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (UINT)
        |
     25 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (UDINT)
        |
     29 | FUNCTION take : BOOL
        |          ^^|^
        |            `--- overload accepting (ULINT)
        |
     42 |     test := take(TRUE);
        |             ^^|^
        |               `--- no overload of 'take' accepts (BOOL)
        |
        | Note: 8 of its 10 overloads are listed
    ----'
    ");
}

/// What `MUX` refuses: every input of one type an overload reaches, a selector of
/// an integer type a LINT holds, at least one input, four `STRING`s at most and
/// no input by name.
#[rstest]
fn what_mux_refuses(mut with_db: RootDatabase) {
    let source = r#"
USING Std.Selection;

PROGRAM P
VAR
    k : INT; n : INT; u : UINT; x : BOOL; bb : BYTE; ul : ULINT; s : STRING[255];
END_VAR
    n := MUX(k);
    n := MUX();
    n := MUX(k, n, x);
    n := MUX(k, n, u);
    n := MUX(k, bb, n);
    n := MUX(ul, n, n);
    n := MUX(bb, n, n);
    n := MUX(k, IN0 := n, IN1 := n);
    s := MUX(k, s, s, s, s, s);
END_PROGRAM
"#;
    let report = test_diagnostics_with_library(
        &mut with_db,
        &[include_str!("../../../stdlib/Selection.st")],
        &[source],
    );
    let codes: Vec<&str> = report
        .lines()
        .filter(|l| l.starts_with('['))
        .map(|l| &l[1..6])
        .collect();
    assert_eq!(
        codes,
        [
            "E0813", "E0813", "E0802", "E0810", "E0809", "E0810", "E0810", "E0810", "E0810",
            "E0810"
        ],
        "{report}"
    );
    // The call short of inputs is told about the inputs, not a STRING overload's.
    assert!(
        report.contains("passes no argument to the variadic parameter 'IN'"),
        "{report}"
    );
}

/// What `Std.Comparison` refuses: `NE` takes two inputs, the others at least one,
/// and each input has to reach an overload's type.
#[rstest]
fn what_comparison_refuses(mut with_db: RootDatabase) {
    let source = r#"
USING Std.Comparison;

TYPE R : STRUCT x : INT; END_STRUCT; END_TYPE

PROGRAM P
VAR a : INT; b : BOOL; r : R; END_VAR
    b := NE(a, a, a);
    b := NE(a);
    b := GT();
    b := LT(r, r);
END_PROGRAM
"#;
    let report = test_diagnostics_with_library(
        &mut with_db,
        &[include_str!("../../../stdlib/Comparison.st")],
        &[source],
    );
    let codes: Vec<&str> = report
        .lines()
        .filter(|l| l.starts_with('['))
        .map(|l| &l[1..6])
        .collect();
    assert_eq!(codes, ["E0801", "E0802", "E0813", "E0810"], "{report}");
}

const TWO_OVERLOADS: &str = "
    FUNCTION MX : INT VAR_INPUT a : INT; b : INT; END_VAR MX := a; END_FUNCTION
    FUNCTION MX : REAL VAR_INPUT a : REAL; b : REAL; END_VAR MX := a; END_FUNCTION
";

/// A call with too many arguments is E0801 alone, and one with too few
/// E0802 alone, wherever its overloads are declared and however the call
/// names them: the arguments are not checked against an overload that
/// takes none of them.
#[rstest]
#[case::at_the_top_level("", "", "INT", "a, b, c : INT", "MX(a, b, c)", "E0801")]
#[case::in_a_namespace(
    "NAMESPACE Lib",
    "END_NAMESPACE USING Lib;",
    "INT",
    "a, b, c : INT",
    "MX(a, b, c)",
    "E0801"
)]
#[case::qualified(
    "NAMESPACE Lib",
    "END_NAMESPACE",
    "INT",
    "a, b, c : INT",
    "Lib.MX(a, b, c)",
    "E0801"
)]
#[case::too_few(
    "NAMESPACE Lib",
    "END_NAMESPACE USING Lib;",
    "INT",
    "a : INT",
    "MX(a)",
    "E0802"
)]
#[case::reals(
    "NAMESPACE Lib",
    "END_NAMESPACE USING Lib;",
    "REAL",
    "a, b, c : REAL",
    "MX(a, b, c)",
    "E0801"
)]
#[case::a_string(
    "NAMESPACE Lib",
    "END_NAMESPACE USING Lib;",
    "INT",
    "a : STRING",
    "MX(a, a, a)",
    "E0801"
)]
fn a_wrong_number_of_arguments_is_reported_once(
    mut with_db: RootDatabase,
    #[case] open: &str,
    #[case] close: &str,
    #[case] result: &str,
    #[case] vars: &str,
    #[case] call: &str,
    #[case] expected: &str,
) {
    let source = format!(
        "{open}{TWO_OVERLOADS}{close}
FUNCTION F : {result}
VAR {vars}; END_VAR
    F := {call};
END_FUNCTION
"
    );
    let report = test_diagnostics(&mut with_db, &[&source]);
    let codes: Vec<&str> = report
        .lines()
        .filter(|l| l.starts_with('['))
        .map(|l| &l[1..6])
        .collect();
    assert_eq!(codes, [expected], "{report}");
}

/// The same from inside the namespace, and for a FUNCTION that is not
/// overloaded.
#[rstest]
#[case::called_inside(&format!("NAMESPACE Lib{TWO_OVERLOADS}
FUNCTION F : INT
VAR a, b, c : INT; END_VAR
    F := MX(a, b, c);
END_FUNCTION
END_NAMESPACE"))]
#[case::not_overloaded(
    "NAMESPACE Lib
    FUNCTION ONE : INT VAR_INPUT a : INT; b : INT; END_VAR ONE := a; END_FUNCTION
END_NAMESPACE
USING Lib;
FUNCTION F : INT
VAR a, b, c : INT; END_VAR
    F := ONE(a, b, c);
END_FUNCTION"
)]
fn a_wrong_number_of_arguments_is_reported_once_anywhere(
    mut with_db: RootDatabase,
    #[case] source: &str,
) {
    let report = test_diagnostics(&mut with_db, &[source]);
    let codes: Vec<&str> = report
        .lines()
        .filter(|l| l.starts_with('['))
        .map(|l| &l[1..6])
        .collect();
    assert_eq!(codes, ["E0801"], "{report}");
}
