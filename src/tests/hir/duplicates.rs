// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::RootDatabase;
use db::WorkspaceDataBase;
use hir::check::diagnostics_for_file;
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::add_sources;
use crate::tests::utils::test_diagnostics;
use crate::tests::utils::with_db;

#[rstest]
fn duplicate_variables(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1
    VAR
        test: INT;
        test: REAL;
    END_VAR

END_FUNCTION_BLOCK"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0101] Error: duplicate variable
       ,-[ file:///test0.st:5:9 ]
       |
     4 |         test: INT;
       |         ^^|^
       |           `--- variable 'test' is already declared here
     5 |         test: REAL;
       |         ^^|^
       |           `--- duplicate variable 'test'
    ---'
    ");
}

#[rstest]
fn duplicate_inline_variables(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1
    VAR
        test, test: INT;
    END_VAR

END_FUNCTION_BLOCK"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0101] Error: duplicate variable
       ,-[ file:///test0.st:4:15 ]
       |
     4 |         test, test: INT;
       |         ^^|^  ^^|^
       |           `--------- variable 'test' is already declared here
       |                 |
       |                 `--- duplicate variable 'test'
    ---'
    ");
}

#[rstest]
fn duplicate_struct_fields(mut with_db: RootDatabase) {
    let source = r#"
TYPE
    T1 : STRUCT
        test: INT;
        test: REAL;
    END_STRUCT;
END_TYPE"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0104] Error: duplicate struct field
       ,-[ file:///test0.st:5:9 ]
       |
     4 |         test: INT;
       |         ^^|^
       |           `--- field 'test' is already declared here
     5 |         test: REAL;
       |         ^^|^
       |           `--- duplicate field 'test'
    ---'
    ");
}

#[rstest]
fn duplicate_pous(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1

END_FUNCTION_BLOCK

FUNCTION_BLOCK fb1

END_FUNCTION_BLOCK
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0102] Error: duplicate name
       ,-[ file:///test0.st:6:16 ]
       |
     2 | FUNCTION_BLOCK fb1
       |                ^|^
       |                 `--- FUNCTION_BLOCK 'fb1' is already declared here
       |
     6 | FUNCTION_BLOCK fb1
       |                ^|^
       |                 `--- FUNCTION_BLOCK 'fb1' is declared twice
    ---'
    ");
}

// Two FUNCTIONs may share a name when they differ by the overload discriminant
// (currently the parameter count) — this is an overload set, not a duplicate.
#[rstest]
fn overload_functions_by_arity_accepted(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION foo : INT
VAR_INPUT a : INT; END_VAR
    foo := a;
END_FUNCTION

FUNCTION foo : INT
VAR_INPUT a : INT; b : INT; END_VAR
    foo := a + b;
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

// Same name AND same parameter count is still a duplicate — the arity
// discriminant can't tell them apart.
#[rstest]
fn overload_functions_same_arity_is_duplicate(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION foo : INT
VAR_INPUT a : INT; END_VAR
    foo := a;
END_FUNCTION

FUNCTION foo : INT
VAR_INPUT b : INT; END_VAR
    foo := b;
END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:7:10 ]
       |
     2 | FUNCTION foo : INT
       |          ^|^
       |           `--- 'foo(a := INT) : INT' is declared here
       |
     7 | FUNCTION foo : INT
       |          ^|^
       |           `--- 'foo(b := INT) : INT' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note: overloads are told apart by the types they take and give
    ---'
    ");
}

/// A duplicate overload whose declarations name different types says the
/// rule that makes them one, once: another name of a TYPE, at any depth or
/// as the value, and a subrange TYPE. Beside a handle's TYPE the rule says
/// the exception, and says it alone.
#[rstest]
fn duplicate_overload_names_the_rule_that_makes_two_types_one(mut with_db: RootDatabase) {
    let source = r#"
TYPE {transient} SOCKET : UDINT; END_TYPE
TYPE PEER : SOCKET; END_TYPE
TYPE SPEED : INT; END_TYPE
TYPE PERCENT : INT (0..100); END_TYPE

FUNCTION Mixed : INT VAR_INPUT s : SOCKET; n : INT; END_VAR Mixed := 1; END_FUNCTION
FUNCTION Mixed : INT VAR_INPUT s : PEER; n : SPEED; END_VAR Mixed := 2; END_FUNCTION

FUNCTION Ranged : INT VAR_INPUT x : INT; END_VAR Ranged := 1; END_FUNCTION
FUNCTION Ranged : INT VAR_INPUT x : PERCENT; END_VAR Ranged := 2; END_FUNCTION

FUNCTION Pointed : INT VAR_INPUT r : REF_TO INT; END_VAR Pointed := 1; END_FUNCTION
FUNCTION Pointed : INT VAR_INPUT r : REF_TO SPEED; END_VAR Pointed := 2; END_FUNCTION

FUNCTION Valued : INT VAR_INPUT x : BOOL; END_VAR Valued := 1; END_FUNCTION
FUNCTION Valued : SPEED VAR_INPUT x : BOOL; END_VAR Valued := 2; END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0117] Error: duplicate overload
       ,-[ file:///test0.st:8:10 ]
       |
     7 | FUNCTION Mixed : INT VAR_INPUT s : SOCKET; n : INT; END_VAR Mixed := 1; END_FUNCTION
       |          ^^|^^
       |            `---- 'Mixed(s := SOCKET, n := INT) : INT' is declared here
     8 | FUNCTION Mixed : INT VAR_INPUT s : PEER; n : SPEED; END_VAR Mixed := 2; END_FUNCTION
       |          ^^|^^
       |            `---- 'Mixed(s := PEER, n := SPEED) : INT' repeats an overload
       |
       | Help: change what one of them takes or gives, or rename it
       |
       | Note 1: overloads are told apart by the types they take and give
       |
       | Note 2: a TYPE declared of another type is that type, unless it is marked `{transient}`
    ---'
    [E0117] Error: duplicate overload
        ,-[ file:///test0.st:11:10 ]
        |
     10 | FUNCTION Ranged : INT VAR_INPUT x : INT; END_VAR Ranged := 1; END_FUNCTION
        |          ^^^|^^
        |             `---- 'Ranged(x := INT) : INT' is declared here
     11 | FUNCTION Ranged : INT VAR_INPUT x : PERCENT; END_VAR Ranged := 2; END_FUNCTION
        |          ^^^|^^
        |             `---- 'Ranged(x := PERCENT) : INT' repeats an overload
        |
        | Help: change what one of them takes or gives, or rename it
        |
        | Note 1: overloads are told apart by the types they take and give
        |
        | Note 2: a TYPE declared of another type is that type
    ----'
    [E0117] Error: duplicate overload
        ,-[ file:///test0.st:14:10 ]
        |
     13 | FUNCTION Pointed : INT VAR_INPUT r : REF_TO INT; END_VAR Pointed := 1; END_FUNCTION
        |          ^^^|^^^
        |             `----- 'Pointed(r := REF_TO INT) : INT' is declared here
     14 | FUNCTION Pointed : INT VAR_INPUT r : REF_TO SPEED; END_VAR Pointed := 2; END_FUNCTION
        |          ^^^|^^^
        |             `----- 'Pointed(r := REF_TO SPEED) : INT' repeats an overload
        |
        | Help: change what one of them takes or gives, or rename it
        |
        | Note 1: overloads are told apart by the types they take and give
        |
        | Note 2: a TYPE declared of another type is that type
    ----'
    [E0117] Error: duplicate overload
        ,-[ file:///test0.st:17:10 ]
        |
     16 | FUNCTION Valued : INT VAR_INPUT x : BOOL; END_VAR Valued := 1; END_FUNCTION
        |          ^^^|^^
        |             `---- 'Valued(x := BOOL) : INT' is declared here
     17 | FUNCTION Valued : SPEED VAR_INPUT x : BOOL; END_VAR Valued := 2; END_FUNCTION
        |          ^^^|^^
        |             `---- 'Valued(x := BOOL) : SPEED' repeats an overload
        |
        | Help: change what one of them takes or gives, or rename it
        |
        | Note 1: overloads are told apart by the types they take and give
        |
        | Note 2: a TYPE declared of another type is that type
    ----'
    ");
}

#[rstest]
fn duplicate_enum_variants(mut with_db: RootDatabase) {
    let source = r#"
TYPE
    E1 : (A, B, A);
END_TYPE
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0105] Error: duplicate enum variant
       ,-[ file:///test0.st:3:11 ]
       |
     3 |     E1 : (A, B, A);
       |           |     |
       |           `-------- duplicate enum variant 'A'
       |                 |
       |                 `-- enum variant 'A' is already declared here
    ---'
    ");
}

#[rstest]
fn duplicate_pous_in_namespace(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE ns1
    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK

    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK
END_NAMESPACE
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0102] Error: duplicate name
       ,-[ file:///test0.st:7:20 ]
       |
     3 |     FUNCTION_BLOCK fb1
       |                    ^|^
       |                     `--- FUNCTION_BLOCK 'fb1' is already declared here
       |
     7 |     FUNCTION_BLOCK fb1
       |                    ^|^
       |                     `--- FUNCTION_BLOCK 'fb1' is declared twice
    ---'
    ");
}

#[rstest]
fn cross_file_global_duplicates(mut with_db: RootDatabase) {
    let source1 = r#"
    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK
"#;

    let source2 = r#"
    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK
"#;

    let source3 = r#"
    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK
"#;
    add_sources(&mut with_db, &[source1, source2, source3]);

    let diagnostics = with_db
        .get_files()
        .iter()
        .map(|file| diagnostics_for_file(&with_db, *file))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 3);
}

#[rstest]
fn cross_file_namespace_duplicates(mut with_db: RootDatabase) {
    let source1 = r#"
NAMESPACE ns1
    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK
END_NAMESPACE"#;

    let source2 = r#"
NAMESPACE ns1
    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK
END_NAMESPACE"#;

    add_sources(&mut with_db, &[source1, source2]);

    let diagnostics = with_db
        .get_files()
        .iter()
        .map(|file| diagnostics_for_file(&with_db, *file))
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 2);
}

#[rstest]
fn duplicate_methods_in_interface(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE it1
    METHOD m1 END_METHOD
    METHOD m1 END_METHOD
END_INTERFACE
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0109] Error: duplicate method prototype
       ,-[ file:///test0.st:4:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
     4 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- duplicate method 'm1'
    ---'
    ");
}

#[rstest]
fn duplicate_methods_in_class(mut with_db: RootDatabase) {
    let source = r#"
CLASS it1
    METHOD m1 END_METHOD
    METHOD m1 END_METHOD
END_CLASS
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0108] Error: duplicate method declaration
       ,-[ file:///test0.st:4:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
     4 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- duplicate method 'm1'
    ---'
    ");
}

#[rstest]
fn duplicate_methods_in_fb(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK it1
    METHOD m1 END_METHOD
    METHOD m1 END_METHOD
END_FUNCTION_BLOCK
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0108] Error: duplicate method declaration
       ,-[ file:///test0.st:4:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
     4 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- duplicate method 'm1'
    ---'
    ");
}

#[rstest]
fn duplicate_methods_in_inherited_methods(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE I1
    METHOD m1 END_METHOD
END_INTERFACE

INTERFACE I2
    METHOD m1 END_METHOD
END_INTERFACE

CLASS it1 IMPLEMENTS I1, I2
    METHOD OVERRIDE m1 END_METHOD
END_CLASS
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0110] Error: duplicate inherited method
        ,-[ file:///test0.st:10:7 ]
        |
      3 |     METHOD m1 END_METHOD
        |            ^|
        |             `-- method 'm1' is declared here
        |
      7 |     METHOD m1 END_METHOD
        |            ^|
        |             `-- method 'm1' is already declared here
        |
     10 | CLASS it1 IMPLEMENTS I1, I2
        |       ^|^
        |        `--- duplicate method 'm1'
        |
        | Note: interfaces 'I1' and 'I2' both declare a method 'm1'
    ----'
    ");
}

#[rstest]
fn a_duplicate_inherited_method_is_reported_in_the_file_of_what_inherits_it(
    mut with_db: RootDatabase,
) {
    let first = r#"
// The file of the first INTERFACE is
// longer than the ones of the POUs.
//
//
//
//
INTERFACE I1
    METHOD m1 END_METHOD
END_INTERFACE
"#;
    let second = r#"
INTERFACE I2
    METHOD m1 END_METHOD
END_INTERFACE
"#;
    let class = r#"
CLASS c IMPLEMENTS I1, I2
    METHOD OVERRIDE m1 END_METHOD
END_CLASS
"#;
    let block = r#"

FUNCTION_BLOCK b IMPLEMENTS I1, I2
    METHOD OVERRIDE m1 END_METHOD
END_FUNCTION_BLOCK
"#;
    let interface = r#"


INTERFACE I3 EXTENDS I1, I2
END_INTERFACE
"#;
    let derived = r#"



CLASS d EXTENDS c
END_CLASS
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[first, second, class, block, interface, derived]), @r"
    [E0110] Error: duplicate inherited method
       ,-[ file:///test2.st:2:7 ]
       |
     2 | CLASS c IMPLEMENTS I1, I2
       |       |
       |       `-- duplicate method 'm1'
       |
       |-[ file:///test0.st:9:12 ]
       |
     9 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is declared here
       |
       |-[ file:///test1.st:3:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
       |
       | Note: interfaces 'I1' and 'I2' both declare a method 'm1'
    ---'
    [E0110] Error: duplicate inherited method
       ,-[ file:///test3.st:3:16 ]
       |
     3 | FUNCTION_BLOCK b IMPLEMENTS I1, I2
       |                |
       |                `-- duplicate method 'm1'
       |
       |-[ file:///test0.st:9:12 ]
       |
     9 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is declared here
       |
       |-[ file:///test1.st:3:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
       |
       | Note: interfaces 'I1' and 'I2' both declare a method 'm1'
    ---'
    [E0110] Error: duplicate inherited method
       ,-[ file:///test4.st:4:11 ]
       |
     4 | INTERFACE I3 EXTENDS I1, I2
       |           ^|
       |            `-- duplicate method 'm1'
       |
       |-[ file:///test0.st:9:12 ]
       |
     9 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is declared here
       |
       |-[ file:///test1.st:3:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
       |
       | Note: interfaces 'I1' and 'I2' both declare a method 'm1'
    ---'
    [E0110] Error: duplicate inherited method
       ,-[ file:///test5.st:5:7 ]
       |
     5 | CLASS d EXTENDS c
       |       |
       |       `-- duplicate method 'm1'
       |
       |-[ file:///test0.st:9:12 ]
       |
     9 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is declared here
       |
       |-[ file:///test1.st:3:12 ]
       |
     3 |     METHOD m1 END_METHOD
       |            ^|
       |             `-- method 'm1' is already declared here
       |
       | Note: interfaces 'I1' and 'I2' both declare a method 'm1'
    ---'
    ");
}

#[rstest]
fn duplicate_init_expr(mut with_db: RootDatabase) {
    let source = r#"
        TYPE Engine:
            STRUCT
                power : INT;
                oil : REAL;
            END_STRUCT
        END_TYPE

        FUNCTION fn
            VAR
                Base : Engine := (power := 100, power := 100);
            END_VAR

        END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0106] Error: duplicate field in an initializer
        ,-[ file:///test0.st:11:49 ]
        |
     11 |                 Base : Engine := (power := 100, power := 100);
        |                                   ^^^^^^|^^^^^  ^^^^^^|^^^^^
        |                                         `--------------------- field 'power' is already initialized here
        |                                                       |
        |                                                       `------- duplicate field 'power' in initializer expression
    ----'
    ");
}

#[rstest]
fn duplicate_usings(mut with_db: RootDatabase) {
    let source = r#"
        NAMESPACE ns1
        END_NAMESPACE

        FUNCTION fn
            USING ns1;
            USING ns1;
            
        END_FUNCTION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0111] Error: duplicate USING
       ,-[ file:///test0.st:7:19 ]
       |
     6 |             USING ns1;
       |                   ^|^
       |                    `--- namespace 'ns1' is already imported here
     7 |             USING ns1;
       |                   ^|^
       |                    `--- duplicate USING of namespace 'ns1'
    ---'
    ");
}

#[rstest]
fn duplicate_prorams(mut with_db: RootDatabase) {
    let source = r#"
        PROGRAM prog1
        END_PROGRAM

        PROGRAM prog1
        END_PROGRAM
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0112] Error: duplicate PROGRAM
       ,-[ file:///test0.st:5:17 ]
       |
     2 |         PROGRAM prog1
       |                 ^^|^^
       |                   `---- program 'prog1' is already declared here
       |
     5 |         PROGRAM prog1
       |                 ^^|^^
       |                   `---- duplicate program 'prog1'
    ---'
    ");
}

/// Same-named CONFIGURATION blocks are FRAGMENTS of one configuration and
/// merge — the GVL model, so VAR_GLOBALs can be split across files. No
/// duplicate error; what may not collide across fragments is policed
/// individually (E0101 globals, E0115 resources).
#[rstest]
fn same_named_configuration_fragments_merge(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION cfg

END_CONFIGURATION 

CONFIGURATION cfg

END_CONFIGURATION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// ── Configuration internal duplicates ─────────────────────────────────────

#[rstest]
fn duplicate_tasks_in_config(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION MyCfg
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        TASK t1(INTERVAL := T#10ms, PRIORITY := 2);
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0114] Error: duplicate TASK
       ,-[ file:///test0.st:5:14 ]
       |
     4 |         TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
       |              ^|
       |               `-- task 't1' is already declared here
     5 |         TASK t1(INTERVAL := T#10ms, PRIORITY := 2);
       |              ^|
       |               `-- duplicate task 't1'
    ---'
    ");
}

#[rstest]
fn duplicate_prog_instances_in_config(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
END_PROGRAM

CONFIGURATION MyCfg
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0113] Error: duplicate PROGRAM instance
       ,-[ file:///test0.st:9:17 ]
       |
     8 |         PROGRAM inst1 WITH t1 : MyProg;
       |                 ^^|^^
       |                   `---- program instance 'inst1' is already declared here
     9 |         PROGRAM inst1 WITH t1 : MyProg;
       |                 ^^|^^
       |                   `---- duplicate program instance 'inst1'
    ---'
    ");
}

#[rstest]
fn duplicate_resources_in_config(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
END_PROGRAM

CONFIGURATION MyCfg
    RESOURCE res1 ON CPU_TYPE
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
    RESOURCE res1 ON CPU_TYPE
        TASK t2(INTERVAL := T#10ms, PRIORITY := 2);
        PROGRAM inst2 WITH t2 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0115] Error: duplicate RESOURCE
        ,-[ file:///test0.st:10:14 ]
        |
      6 |     RESOURCE res1 ON CPU_TYPE
        |              ^^|^
        |                `--- resource 'res1' is already declared here
        |
     10 |     RESOURCE res1 ON CPU_TYPE
        |              ^^|^
        |                `--- duplicate resource 'res1'
    ----'
    ");
}

#[rstest]
fn duplicate_tasks_in_resource(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION MyCfg
    RESOURCE res1 ON CPU_TYPE
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        TASK t1(INTERVAL := T#10ms, PRIORITY := 2);
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0114] Error: duplicate TASK
       ,-[ file:///test0.st:5:14 ]
       |
     4 |         TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
       |              ^|
       |               `-- task 't1' is already declared here
     5 |         TASK t1(INTERVAL := T#10ms, PRIORITY := 2);
       |              ^|
       |               `-- duplicate task 't1'
    ---'
    ");
}

#[rstest]
fn duplicate_prog_instances_in_resource(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
END_PROGRAM

CONFIGURATION MyCfg
    RESOURCE res1 ON CPU_TYPE
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0113] Error: duplicate PROGRAM instance
       ,-[ file:///test0.st:9:17 ]
       |
     8 |         PROGRAM inst1 WITH t1 : MyProg;
       |                 ^^|^^
       |                   `---- program instance 'inst1' is already declared here
     9 |         PROGRAM inst1 WITH t1 : MyProg;
       |                 ^^|^^
       |                   `---- duplicate program instance 'inst1'
    ---'
    ");
}

// A PROGRAM is a POU: an FB of its name would share its body's symbol. Both
// declarations report.
#[rstest]
fn program_named_like_a_function_block(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Main
VAR x : INT; END_VAR
END_FUNCTION_BLOCK

PROGRAM Main
VAR n : INT; END_VAR
END_PROGRAM
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0102] Error: duplicate name
       ,-[ file:///test0.st:2:16 ]
       |
     2 | FUNCTION_BLOCK Main
       |                ^^|^
       |                  `--- FUNCTION_BLOCK 'Main' has the name of a PROGRAM
       |
     6 | PROGRAM Main
       |         ^^|^
       |           `--- PROGRAM 'Main' is also declared here
    ---'
    [E0102] Error: duplicate name
       ,-[ file:///test0.st:6:9 ]
       |
     2 | FUNCTION_BLOCK Main
       |                ^^|^
       |                  `--- FUNCTION_BLOCK 'Main' is also declared here
       |
     6 | PROGRAM Main
       |         ^^|^
       |           `--- PROGRAM 'Main' has the name of a FUNCTION_BLOCK
    ---'
    ");
}

// The configuration naming `Main` resolved to the FUNCTION. It reaches the
// PROGRAM, so the pair is the only error.
#[rstest]
fn program_named_like_a_function(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM Main
VAR n : INT; END_VAR
    n := n + 1;
END_PROGRAM

FUNCTION Main : INT
    Main := 5;
END_FUNCTION

CONFIGURATION Plant
    RESOURCE R ON CPU
        TASK Fast(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH Fast : Main;
    END_RESOURCE
END_CONFIGURATION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0102] Error: duplicate name
       ,-[ file:///test0.st:2:9 ]
       |
     2 | PROGRAM Main
       |         ^^|^
       |           `--- PROGRAM 'Main' has the name of a FUNCTION
       |
     7 | FUNCTION Main : INT
       |          ^^|^
       |            `--- FUNCTION 'Main' is also declared here
    ---'
    [E0102] Error: duplicate name
       ,-[ file:///test0.st:7:10 ]
       |
     2 | PROGRAM Main
       |         ^^|^
       |           `--- PROGRAM 'Main' is also declared here
       |
     7 | FUNCTION Main : INT
       |          ^^|^
       |            `--- FUNCTION 'Main' has the name of a PROGRAM
    ---'
    ");
}

// Both root a path in the debug symbols: `Run` was two entries.
#[rstest]
fn program_instance_named_like_a_global(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM P
VAR x : INT; END_VAR
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL
    Run : INT;
END_VAR
    RESOURCE R ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : P;
    END_RESOURCE
END_CONFIGURATION
"#;

    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0113] Error: duplicate PROGRAM instance
        ,-[ file:///test0.st:8:5 ]
        |
      8 |     Run : INT;
        |     ^|^
        |      `--- VAR_GLOBAL 'Run' has the name of a program instance
        |
     12 |         PROGRAM Run WITH T : P;
        |                 ^|^
        |                  `--- program instance 'Run' is declared here
    ----'
    [E0113] Error: duplicate PROGRAM instance
        ,-[ file:///test0.st:12:17 ]
        |
      8 |     Run : INT;
        |     ^|^
        |      `--- VAR_GLOBAL 'Run' is declared here
        |
     12 |         PROGRAM Run WITH T : P;
        |                 ^|^
        |                  `--- program instance 'Run' has the name of a VAR_GLOBAL
    ----'
    ");
}

/// A prototype reached through two interfaces that both extend its own is
/// one method, not two: a diamond is no duplicate.
#[rstest]
fn an_interface_diamond_is_no_duplicate(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE IBase
    METHOD m : INT END_METHOD
END_INTERFACE

INTERFACE ILeft EXTENDS IBase
END_INTERFACE

INTERFACE IRight EXTENDS IBase
END_INTERFACE

CLASS Both IMPLEMENTS ILeft, IRight
    METHOD PUBLIC m : INT
        m := 1;
    END_METHOD
END_CLASS
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}
