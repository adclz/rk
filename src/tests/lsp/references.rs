// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use auto_lsp::lsp_types::Url;
use db::RootDatabase;
use db::WorkspaceDataBase;
use ide_proto::{handlers::ReferencesHandler, walk::descendant_at};
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::{add_source, add_sources, render_references, with_db};

#[rstest]
fn pou_references(mut with_db: RootDatabase) {
    let source = r#"FUNCTION_BLOCK MyFB
END_FUNCTION_BLOCK

FUNCTION fn1
VAR
    x : MyFB;
END_VAR
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("MyFB").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "MyFB"), @r"
    Info: 2 reference(s) to 'MyFB'
       ,-[ file:///test0.st:1:16 ]
       |
     1 | FUNCTION_BLOCK MyFB
       |                ^^|^
       |                  `--- 2 reference(s) to 'MyFB'
       |
     6 |     x : MyFB;
       |         ^^|^
       |           `--- reference
    ---'
    ");
}

#[rstest]
fn variable_references(mut with_db: RootDatabase) {
    let source = r#"FUNCTION fn1
VAR
    x : INT;
END_VAR
    x := 1;
    x := x + 2;
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("x : INT").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "x"), @r"
    Info: 4 reference(s) to 'x'
       ,-[ file:///test0.st:3:5 ]
       |
     3 |     x : INT;
       |     |
       |     `-- 4 reference(s) to 'x'
       |
     5 |     x := 1;
       |     |
       |     `-- reference
     6 |     x := x + 2;
       |     |    |
       |     `------- reference
       |          |
       |          `-- reference
    ---'
    ");
}

#[rstest]
fn variable_references_from_usage(mut with_db: RootDatabase) {
    let source = r#"FUNCTION fn1
VAR
    x : INT;
END_VAR
    x := 1;
    x := x + 2;
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("x := 1").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "x"), @r"
    Info: 4 reference(s) to 'x'
       ,-[ file:///test0.st:3:5 ]
       |
     3 |     x : INT;
       |     |
       |     `-- 4 reference(s) to 'x'
       |
     5 |     x := 1;
       |     |
       |     `-- reference
     6 |     x := x + 2;
       |     |    |
       |     `------- reference
       |          |
       |          `-- reference
    ---'
    ");
}

#[rstest]
fn cross_file_pou_references(mut with_db: RootDatabase) {
    let source1 = r#"FUNCTION_BLOCK SharedFB
END_FUNCTION_BLOCK
"#;

    let source2 = r#"FUNCTION user1
VAR
    a : SharedFB;
END_VAR
END_FUNCTION
"#;

    let source3 = r#"FUNCTION user2
VAR
    b : SharedFB;
END_VAR
END_FUNCTION
"#;

    add_sources(&mut with_db, &[source1, source2, source3]);
    let file1 = with_db
        .get_file(&Url::parse("file:///test0.st").unwrap())
        .unwrap();

    let offset = source1.find("SharedFB").unwrap();
    let node = descendant_at(&with_db, file1, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "SharedFB"), @r"
    Info: 3 reference(s) to 'SharedFB'
       ,-[ file:///test0.st:1:16 ]
       |
     1 | FUNCTION_BLOCK SharedFB
       |                ^^^^|^^^
       |                    `----- 3 reference(s) to 'SharedFB'
       |
       |-[ file:///test1.st:3:9 ]
       |
     3 |     a : SharedFB;
       |         ^^^^|^^^
       |             `----- reference
       |
       |-[ file:///test2.st:3:9 ]
       |
     3 |     b : SharedFB;
       |         ^^^^|^^^
       |             `----- reference
    ---'
    ");
}

#[rstest]
fn no_cross_scope_variable_leak(mut with_db: RootDatabase) {
    let source = r#"FUNCTION fn1
VAR
    x : INT;
END_VAR
    x := 1;
END_FUNCTION

FUNCTION fn2
VAR
    x : INT;
END_VAR
    x := 2;
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("x : INT").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "x"), @r"
    Info: 2 reference(s) to 'x'
       ,-[ file:///test0.st:3:5 ]
       |
     3 |     x : INT;
       |     |
       |     `-- 2 reference(s) to 'x'
       |
     5 |     x := 1;
       |     |
       |     `-- reference
    ---'
    ");
}

#[rstest]
fn namespace_references(mut with_db: RootDatabase) {
    let source1 = r#"NAMESPACE MyNs
    FUNCTION fn1 : INT
    END_FUNCTION
END_NAMESPACE
"#;

    let source2 = r#"NAMESPACE MyNs
    FUNCTION fn2 : INT
    END_FUNCTION
END_NAMESPACE
"#;

    add_sources(&mut with_db, &[source1, source2]);
    let file1 = with_db
        .get_file(&Url::parse("file:///test0.st").unwrap())
        .unwrap();

    let offset = source1.find("MyNs").unwrap();
    let node = descendant_at(&with_db, file1, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "MyNs"), @r"
    Info: 2 reference(s) to 'MyNs'
       ,-[ file:///test0.st:1:11 ]
       |
     1 | NAMESPACE MyNs
       |           ^^|^
       |             `--- 2 reference(s) to 'MyNs'
       |
       |-[ file:///test1.st:1:11 ]
       |
     1 | NAMESPACE MyNs
       |           ^^|^
       |             `--- reference
    ---'
    ");
}

#[rstest]
fn namespace_references_with_using(mut with_db: RootDatabase) {
    let source1 = r#"NAMESPACE MyNs
    FUNCTION fn1 : INT
    END_FUNCTION
END_NAMESPACE
"#;

    let source2 = r#"USING MyNs;
FUNCTION fn2 : INT
END_FUNCTION
"#;

    add_sources(&mut with_db, &[source1, source2]);
    let file1 = with_db
        .get_file(&Url::parse("file:///test0.st").unwrap())
        .unwrap();

    let offset = source1.find("MyNs").unwrap();
    let node = descendant_at(&with_db, file1, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "MyNs"), @r"
    Info: 2 reference(s) to 'MyNs'
       ,-[ file:///test0.st:1:11 ]
       |
     1 | NAMESPACE MyNs
       |           ^^|^
       |             `--- 2 reference(s) to 'MyNs'
       |
       |-[ file:///test1.st:1:7 ]
       |
     1 | USING MyNs;
       |       ^^|^
       |         `--- reference
    ---'
    ");
}

#[rstest]
fn struct_field_references(mut with_db: RootDatabase) {
    let source = r#"TYPE
    Engine: STRUCT
        oil: INT;
        fuel: BOOL;
    END_STRUCT
END_TYPE

FUNCTION_BLOCK fb
    VAR
        my_var: Engine;
    END_VAR

    my_var.fuel := my_var.fuel;

    my_var.fuel := 0;

END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("fuel: BOOL").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "fuel"), @r"
    Info: 4 reference(s) to 'fuel'
        ,-[ file:///test0.st:4:9 ]
        |
      4 |         fuel: BOOL;
        |         ^^|^
        |           `--- 4 reference(s) to 'fuel'
        |
     13 |     my_var.fuel := my_var.fuel;
        |            ^^|^           ^^|^
        |              `------------------ reference
        |                             |
        |                             `--- reference
        |
     15 |     my_var.fuel := 0;
        |            ^^|^
        |              `--- reference
    ----'
    ");
}

#[rstest]
fn nested_struct_field_references(mut with_db: RootDatabase) {
    let source = r#"TYPE
    SubEngine: STRUCT
        oil: INT;
        fuel: BOOL;
    END_STRUCT
    Engine: STRUCT
        engine: SubEngine;
    END_STRUCT
END_TYPE

FUNCTION_BLOCK fb
    VAR
        my_var: Engine;
    END_VAR

    my_var.engine.fuel := my_var.engine.fuel;

    my_var.engine.fuel := 0;

END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("fuel: BOOL").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "fuel"), @r"
    Info: 4 reference(s) to 'fuel'
        ,-[ file:///test0.st:4:9 ]
        |
      4 |         fuel: BOOL;
        |         ^^|^
        |           `--- 4 reference(s) to 'fuel'
        |
     16 |     my_var.engine.fuel := my_var.engine.fuel;
        |                   ^^|^                  ^^|^
        |                     `------------------------- reference
        |                                           |
        |                                           `--- reference
        |
     18 |     my_var.engine.fuel := 0;
        |                   ^^|^
        |                     `--- reference
    ----'
    ");

    let offset = source.find("engine: SubEngine").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "engine"), @r"
    Info: 4 reference(s) to 'engine'
        ,-[ file:///test0.st:7:9 ]
        |
      7 |         engine: SubEngine;
        |         ^^^|^^
        |            `---- 4 reference(s) to 'engine'
        |
     16 |     my_var.engine.fuel := my_var.engine.fuel;
        |            ^^^|^^                ^^^|^^
        |               `-------------------------- reference
        |                                     |
        |                                     `---- reference
        |
     18 |     my_var.engine.fuel := 0;
        |            ^^^|^^
        |               `---- reference
    ----'
    ");
}

#[rstest]
fn using_references_from_using(mut with_db: RootDatabase) {
    let source1 = r#"NAMESPACE MyNs
    FUNCTION fn1 : INT
    END_FUNCTION
END_NAMESPACE
"#;

    let source2 = r#"USING MyNs;
FUNCTION fn2 : INT
END_FUNCTION
"#;

    add_sources(&mut with_db, &[source1, source2]);
    let file2 = with_db
        .get_file(&Url::parse("file:///test1.st").unwrap())
        .unwrap();

    let offset = source2.find("MyNs").unwrap();
    let node = descendant_at(&with_db, file2, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "MyNs"), @r"
    Info: 2 reference(s) to 'MyNs'
       ,-[ file:///test0.st:1:11 ]
       |
     1 | NAMESPACE MyNs
       |           ^^|^
       |             `--- 2 reference(s) to 'MyNs'
       |
       |-[ file:///test1.st:1:7 ]
       |
     1 | USING MyNs;
       |       ^^|^
       |         `--- reference
    ---'
    ");
}

/// A USING written relative to its namespace is a reference to the
/// namespace it resolves to.
#[rstest]
fn relative_using_is_a_namespace_reference(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE Lib
    USING Impl;
    NAMESPACE Impl
        FUNCTION hidden : INT
            hidden := 1;
        END_FUNCTION
    END_NAMESPACE
END_NAMESPACE
"#;

    let file = add_source(&mut with_db, source);

    let decl_offset = source.find("NAMESPACE Impl").unwrap() + "NAMESPACE ".len();
    let node = descendant_at(&with_db, file, decl_offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    // A USING's span is its path, not the keyword.
    let using_offset = source.find("USING Impl").unwrap() + "USING ".len();
    let starts: Vec<usize> = refs.iter().map(|r| r.span.start_byte).collect();
    assert!(
        starts.contains(&using_offset),
        "the relative USING counts as a reference: {starts:?}"
    );
    assert!(
        starts.contains(&decl_offset),
        "and so does the declaration: {starts:?}"
    );
}

/// A field's references hold the initializers that name it.
#[rstest]
fn field_references_in_initializers(mut with_db: RootDatabase) {
    let source = r#"TYPE Engine : STRUCT fuel : INT; END_STRUCT; END_TYPE

FUNCTION_BLOCK Fb
VAR
    x : Engine := (fuel := 1);
    rows : ARRAY[0..1] OF Engine := [(fuel := 2)];
END_VAR
    x.fuel := 3;
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find("fuel := 2").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();
    assert_snapshot!(render_references(&with_db, &refs, "fuel"), @r"
    Info: 4 reference(s) to 'fuel'
       ,-[ file:///test0.st:1:22 ]
       |
     1 | TYPE Engine : STRUCT fuel : INT; END_STRUCT; END_TYPE
       |                      ^^|^
       |                        `--- 4 reference(s) to 'fuel'
       |
     5 |     x : Engine := (fuel := 1);
       |                    ^^|^
       |                      `--- reference
     6 |     rows : ARRAY[0..1] OF Engine := [(fuel := 2)];
       |                                       ^^|^
       |                                         `--- reference
       |
     8 |     x.fuel := 3;
       |       ^^|^
       |         `--- reference
    ---'
    ");
}

/// A namespace's constant is found wherever it is named, in every file:
/// bare, qualified, through USING, in a bound and in another constant's
/// value.
#[rstest]
fn constant_references(mut with_db: RootDatabase) {
    let constants = r#"NAMESPACE Limits
    VAR_CONSTANT
        HIGH : INT := 6;
        TWICE : INT := HIGH * 2;
    END_VAR
END_NAMESPACE
"#;
    let uses = r#"FUNCTION Uses : INT
VAR
    cells : ARRAY[0..Limits.HIGH] OF INT;
END_VAR
    Uses := Limits.HIGH;
END_FUNCTION

FUNCTION Imported : INT
USING Limits;
    Imported := HIGH;
END_FUNCTION
"#;
    add_sources(&mut with_db, &[constants, uses]);
    let file = with_db
        .get_file(&Url::parse("file:///test0.st").unwrap())
        .unwrap();

    let offset = constants.find("HIGH").unwrap();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "HIGH"), @r"
    Info: 5 reference(s) to 'HIGH'
        ,-[ file:///test0.st:3:9 ]
        |
      3 |         HIGH : INT := 6;
        |         ^^|^
        |           `--- 5 reference(s) to 'HIGH'
      4 |         TWICE : INT := HIGH * 2;
        |                        ^^|^
        |                          `--- reference
        |
        |-[ file:///test1.st:3:29 ]
        |
      3 |     cells : ARRAY[0..Limits.HIGH] OF INT;
        |                             ^^|^
        |                               `--- reference
        |
      5 |     Uses := Limits.HIGH;
        |                    ^^|^
        |                      `--- reference
        |
     10 |     Imported := HIGH;
        |                 ^^|^
        |                   `--- reference
    ----'
    ");
}

/// A positional argument written as a name is that name: the references from
/// `level` in `Twice(level)` are the variable's, the argument and the binding
/// `value := level` among them. It used to find none, the argument naming
/// the input it binds.
#[rstest]
fn references_from_a_positional_argument(mut with_db: RootDatabase) {
    let source = r#"FUNCTION Twice : DINT
VAR_INPUT value : DINT; END_VAR
    Twice := value * 2;
END_FUNCTION

FUNCTION Caller : DINT
VAR level : DINT; END_VAR
    Caller := Twice(level) + Twice(value := level);
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find("Twice(level)").unwrap() + "Twice(".len();
    let node = descendant_at(&with_db, file, offset).unwrap();
    let refs = node.locations(&with_db).unwrap();

    assert_snapshot!(render_references(&with_db, &refs, "level"), @r"
    Info: 3 reference(s) to 'level'
       ,-[ file:///test0.st:7:5 ]
       |
     7 | VAR level : DINT; END_VAR
       |     ^^|^^
       |       `---- 3 reference(s) to 'level'
     8 |     Caller := Twice(level) + Twice(value := level);
       |                     ^^|^^                   ^^|^^
       |                       `---------------------------- reference
       |                                               |
       |                                               `---- reference
    ---'
    ");
}

/// A STRUCT's element is referenced where a partial access ends a path on
/// it, `bowl.flags.%X1`, from its declaration and from that use: the access
/// types the end of the path as its slice, and the use was left out.
#[rstest]
fn an_element_under_a_partial_access_is_a_reference(mut with_db: RootDatabase) {
    use crate::tests::lsp::SLICED;
    let file = add_source(&mut with_db, SLICED);
    let [declared, used] = ["flags : Bits", "flags.%X1"].map(|at| {
        let offset = SLICED.find(at).expect(at);
        let node = descendant_at(&with_db, file, offset).expect("a node");
        let refs = node.locations(&with_db).expect("references");
        render_references(&with_db, &refs, "flags")
    });
    assert_eq!(declared, used);
    assert_snapshot!(used, @r"
    Info: 2 reference(s) to 'flags'
        ,-[ file:///test0.st:3:20 ]
        |
      3 | TYPE Bowl : STRUCT flags : Bits; level : INT; END_STRUCT; END_TYPE
        |                    ^^|^^
        |                      `---- 2 reference(s) to 'flags'
        |
     16 |     bowl.flags.%X1 := TRUE;
        |          ^^|^^
        |            `---- reference
    ----'
    ");
}
