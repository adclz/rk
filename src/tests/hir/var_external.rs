// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! VAR_EXTERNAL: a declaration that aliases a CONFIGURATION's VAR_GLOBAL by
//! name. Existence is E0206; the type agreement the alias demands is E0207.
//! A name written alone reads the global too, where nothing else takes it
//! (`global_of_bare_name`).

use db::{RootDatabase, WorkspaceDataBase};
use hir::{
    HasName, HirNodeInfo,
    hir_def::{
        expressions::expression::{PathExprKind, VarAccess},
        pous::variable::{VariableDecl, VariableKind},
        scope::ScopeId,
        semantic_index::semantic_index,
    },
    hir_ty::{
        index_graphs::external_var_lookup,
        resolver::{NamesBeforeGlobals, global_of_bare_name},
    },
};
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::{add_source, test_diagnostics, with_db};

/// A PROGRAM with VAR_EXTERNAL referencing a VAR_GLOBAL declared in the instantiating config.
#[rstest]
fn valid_var_external_from_config(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
    VAR_EXTERNAL
        counter : INT;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        counter : INT;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM RETAIN inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @"");
}

/// VAR_EXTERNAL referencing a name absent from the config's VAR_GLOBAL should report E0206.
#[rstest]
fn invalid_var_external_not_in_config(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
    VAR_EXTERNAL
        missing : INT;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        counter : INT;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM RETAIN inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0206] Error: VAR_EXTERNAL without a VAR_GLOBAL
       ,-[ file:///test0.st:4:9 ]
       |
     4 |         missing : INT;
       |         ^^^|^^^
       |            `----- no VAR_GLOBAL is named 'missing'
    ---'
    ");
}

/// VAR_EXTERNAL in a program that is not instantiated by any config should report E0206.
#[rstest]
fn invalid_var_external_no_config(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM StandaloneProgram
    VAR_EXTERNAL
        orphan : INT;
    END_VAR
END_PROGRAM
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0206] Error: VAR_EXTERNAL without a VAR_GLOBAL
       ,-[ file:///test0.st:4:9 ]
       |
     4 |         orphan : INT;
       |         ^^^|^^
       |            `---- no VAR_GLOBAL is named 'orphan'
    ---'
    ");
}

#[rstest]
fn invalid_var_external_wrong_base_type(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
    VAR_EXTERNAL
        g : REAL;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        g : INT;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0207] Error: VAR_EXTERNAL type mismatch
       ,-[ file:///test0.st:4:13 ]
       |
     4 |         g : REAL;
       |             ^^|^
       |               `--- 'g' is declared 'REAL' and its VAR_GLOBAL is 'INT'
       |
       | Note: a VAR_EXTERNAL repeats the type of its VAR_GLOBAL exactly
    ---'
    ");
}

#[rstest]
fn invalid_var_external_erases_subrange(mut with_db: RootDatabase) {
    let source = r#"
TYPE Small : INT (0..10); END_TYPE

PROGRAM MyProg
    VAR_EXTERNAL
        g : INT;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        g : Small;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0207] Error: VAR_EXTERNAL type mismatch
       ,-[ file:///test0.st:6:13 ]
       |
     6 |         g : INT;
       |             ^|^
       |              `--- 'g' is declared 'INT' and its VAR_GLOBAL is 'Small (0..10)'
       |
       | Note: a VAR_EXTERNAL repeats the type of its VAR_GLOBAL exactly
    ---'
    ");
}

#[rstest]
fn valid_var_external_repeats_the_subrange(mut with_db: RootDatabase) {
    let source = r#"
TYPE Small : INT (0..10); END_TYPE

PROGRAM MyProg
    VAR_EXTERNAL
        g : Small;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        g : Small;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

// The rule is about STORAGE, so it covers every type, and inline composites
// compare structurally: two `ARRAY[0..2] OF INT` specs are distinct nodes
// but the same type.
#[rstest]
fn valid_var_external_composite_types(mut with_db: RootDatabase) {
    let source = r#"
TYPE Rec : STRUCT a : INT; END_STRUCT END_TYPE

PROGRAM MyProg
    VAR_EXTERNAL
        arr : ARRAY[0..2] OF INT;
        r : Rec;
        s : STRING;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        arr : ARRAY[0..2] OF INT;
        r : Rec;
        s : STRING;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}

#[rstest]
fn invalid_var_external_array_dims_differ(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
    VAR_EXTERNAL
        arr : ARRAY[0..3] OF INT;
    END_VAR
END_PROGRAM

CONFIGURATION MyCfg
    VAR_GLOBAL
        arr : ARRAY[0..2] OF INT;
    END_VAR
    RESOURCE Res ON CPU
        TASK t1(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0207] Error: VAR_EXTERNAL type mismatch
       ,-[ file:///test0.st:4:15 ]
       |
     4 |         arr : ARRAY[0..3] OF INT;
       |               ^^^^^^^^^|^^^^^^^^
       |                        `---------- 'arr' is declared 'ARRAY [0..3] OF INT' and its VAR_GLOBAL is 'ARRAY [0..2] OF INT'
       |
       | Note: a VAR_EXTERNAL repeats the type of its VAR_GLOBAL exactly
    ---'
    ");
}

/// An external aliases its global's storage, so a STRING's capacity must
/// agree too: a `STRING` external over a `STRING[4]` global writes 80 bytes.
#[rstest]
fn an_external_string_repeats_its_capacity(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION Cfg
VAR_GLOBAL g4 : STRING[4]; ga : ARRAY[0..1] OF STRING[4]; g : STRING; END_VAR
END_CONFIGURATION
FUNCTION f : INT
VAR_EXTERNAL g4 : STRING; ga : ARRAY[0..1] OF STRING; g : STRING[80]; END_VAR
    f := 0;
END_FUNCTION
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0207] Error: VAR_EXTERNAL type mismatch
       ,-[ file:///test0.st:6:19 ]
       |
     6 | VAR_EXTERNAL g4 : STRING; ga : ARRAY[0..1] OF STRING; g : STRING[80]; END_VAR
       |                   ^^^|^^
       |                      `---- 'g4' is declared 'STRING[80]' and its VAR_GLOBAL is 'STRING[4]'
       |
       | Note: a VAR_EXTERNAL repeats the type of its VAR_GLOBAL exactly
    ---'
    [E0207] Error: VAR_EXTERNAL type mismatch
       ,-[ file:///test0.st:6:32 ]
       |
     6 | VAR_EXTERNAL g4 : STRING; ga : ARRAY[0..1] OF STRING; g : STRING[80]; END_VAR
       |                                ^^^^^^^^^^|^^^^^^^^^^
       |                                          `------------ 'ga' is declared 'ARRAY [0..1] OF STRING' and its VAR_GLOBAL is 'ARRAY [0..1] OF STRING[4]'
       |
       | Note: a VAR_EXTERNAL repeats the type of its VAR_GLOBAL exactly
    ---'
    ");
}

/// A STRUCT written in place is a type of its own, which a VAR_EXTERNAL cannot repeat.
#[rstest]
fn invalid_external_of_a_struct_in_place(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION Cfg
VAR_GLOBAL shared : STRUCT a : INT; END_STRUCT; END_VAR
END_CONFIGURATION

FUNCTION_BLOCK Reader
VAR_EXTERNAL shared : STRUCT a : INT; END_STRUCT; END_VAR
END_FUNCTION_BLOCK
"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0207] Error: VAR_EXTERNAL type mismatch
       ,-[ file:///test0.st:7:23 ]
       |
     7 | VAR_EXTERNAL shared : STRUCT a : INT; END_STRUCT; END_VAR
       |                       ^^^^^^^^^^^^^|^^^^^^^^^^^^
       |                                    `-------------- 'shared' is declared 'STRUCT' and its VAR_GLOBAL is 'STRUCT'
       |
       | Help: declare it once in a TYPE, and use that name in both places
       |
       | Note 1: a VAR_EXTERNAL repeats the type of its VAR_GLOBAL exactly
       |
       | Note 2: a STRUCT written in place is a type of its own, for each name of a list too
    ---'
    ");
}

/// What a name written alone reads, asked of a scope with no code at hand
/// (what the debug symbols take for a watch typed by hand), is what the
/// resolver gives each name a body writes alone: the configuration's global
/// through a VAR_EXTERNAL or by the name, or what comes before it, a
/// member, a VAR_TEMP, a METHOD's own variable, a METHOD, a result, a
/// FUNCTION, an import or a namespace's constant. An import two USINGs make
/// ambiguous gives way to the global. Each global's name is written alone
/// somewhere. Asked for many scopes at once, with the names gathered first
/// ([`NamesBeforeGlobals`]), each global in each scope reads the same.
#[rstest]
fn a_name_alone_reads_what_the_resolver_resolves(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE Lib
    FUNCTION gain : INT
        gain := 2;
    END_FUNCTION
    FUNCTION amb : INT
        amb := 3;
    END_FUNCTION
END_NAMESPACE

NAMESPACE Other
    FUNCTION amb : INT
        amb := 4;
    END_FUNCTION
END_NAMESPACE

VAR_CONSTANT
    width : INT := 8;
END_VAR

FUNCTION height : INT
    height := 1;
END_FUNCTION

FUNCTION_BLOCK Base
VAR_EXTERNAL total : INT; END_VAR
METHOD Bump
VAR_EXTERNAL limit : INT; END_VAR
VAR step : INT; END_VAR
    total := limit + step;
END_METHOD
END_FUNCTION_BLOCK

FUNCTION_BLOCK Derived EXTENDS Base
USING Lib;
VAR count : INT; END_VAR
VAR_TEMP spare : INT; END_VAR
METHOD Peak : INT
    Peak := count + total + step;
END_METHOD
    spare := width + height() + gain() + Peak() + count + limit;
END_FUNCTION_BLOCK

FUNCTION_BLOCK Mixer
USING Lib;
USING Other;
VAR n : INT; END_VAR
    n := amb;
END_FUNCTION_BLOCK

PROGRAM Main
VAR d : Derived; m : Mixer; n : INT; END_VAR
    d();
    m();
    n := limit + total + peak;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL total : INT; count : INT; limit : INT; step : INT; spare : INT;
    peak : INT; width : INT; height : INT; gain : INT; amb : INT; END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : Main;
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);
    let db: &dyn WorkspaceDataBase = &with_db;
    let sema = semantic_index(db, file);
    let mut scopes: Vec<(String, ScopeId)> = Vec::new();
    let pous = sema
        .global_pous
        .iter()
        .chain(sema.namespaces.iter().flat_map(|ns| ns.pous(db).iter()));
    for pou in pous {
        let scope = pou.get_scope_id(db);
        let name = pou.get_name_with_case(db).text(db).to_string();
        for method in scope.method_declarations(db).into_iter().flatten() {
            let label = format!("{name}.{}", method.get_name_with_case(db).text(db));
            scopes.push((label, method.get_scope_id(db)));
        }
        scopes.push((name, scope));
    }
    for program in sema.programs.iter() {
        let name = program.name_with_case(db).text(db).to_string();
        scopes.push((name, program.get_scope_id(db)));
    }
    // The configuration's global a variable is, or stands for.
    fn global_of<'db>(
        db: &'db dyn WorkspaceDataBase,
        var: VariableDecl<'db>,
    ) -> Option<VariableDecl<'db>> {
        match var.kind(db) {
            VariableKind::Global => Some(var),
            VariableKind::External => external_var_lookup(db, var.name(db)),
            _ => None,
        }
    }

    let mut read = Vec::new();
    for (label, scope) in &scopes {
        let (label, scope) = (label.as_str(), *scope);
        let body = scope.inference(db);
        for (path, _) in body.typed_path_exprs() {
            let PathExprKind::VarAccess(VarAccess::Simple(name)) = path.expr(db) else {
                continue;
            };
            let resolved = body
                .variable_for_path_expr(path)
                .and_then(|var| global_of(db, var));
            let asked = global_of_bare_name(db, scope, name.with_case);
            assert_eq!(asked, resolved, "'{}' in {label}", name.as_str(db));
            read.push(format!(
                "{label}: {} -> {}",
                name.as_str(db),
                asked.map_or("-".to_string(), |g| g
                    .name_with_case(db)
                    .text(db)
                    .to_string())
            ));
        }
    }
    read.sort();
    read.dedup();

    let names = NamesBeforeGlobals::new(db);
    let globals: Vec<VariableDecl> = sema
        .configs
        .iter()
        .flat_map(|config| config.variables(db).iter().copied())
        .collect();
    assert_eq!(globals.len(), 10);
    for (label, scope) in &scopes {
        for global in &globals {
            let alone = global_of_bare_name(db, *scope, global.name_with_case(db));
            assert_eq!(
                names.read_by_name(db, *scope, *global),
                alone == Some(*global),
                "'{}' in {label}",
                global.name_with_case(db).text(db)
            );
        }
    }
    assert_snapshot!(read.join("\n"), @r"
    Base.Bump: limit -> limit
    Base.Bump: step -> -
    Base.Bump: total -> total
    Derived.Peak: Peak -> -
    Derived.Peak: count -> -
    Derived.Peak: step -> step
    Derived.Peak: total -> total
    Derived: Peak -> -
    Derived: count -> -
    Derived: gain -> -
    Derived: height -> -
    Derived: limit -> limit
    Derived: spare -> -
    Derived: width -> -
    Main: d -> -
    Main: limit -> limit
    Main: m -> -
    Main: n -> -
    Main: peak -> peak
    Main: total -> total
    Mixer: amb -> amb
    Mixer: n -> -
    amb: amb -> -
    gain: gain -> -
    height: height -> -
    ");
}
