// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::ControlFlow;

use auto_lsp::lsp_types::GotoDefinitionResponse;
use db::RootDatabase;
use hir::HirNodeInfo;
use hir::hir_def::hir_node::HirNode;
use hir::hir_def::semantic_index::semantic_index;
use ide_proto::handlers::DefinitionHandler;
use ide_proto::walk::{WalkHir, descendant_at};
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::add_source;
use crate::tests::utils::with_db;

fn format_definition_response(resp: &GotoDefinitionResponse) -> String {
    match resp {
        GotoDefinitionResponse::Scalar(loc) => {
            format!(
                "{}:{}:{}-{}:{}",
                loc.uri.path(),
                loc.range.start.line,
                loc.range.start.character,
                loc.range.end.line,
                loc.range.end.character
            )
        }
        GotoDefinitionResponse::Array(locs) => locs
            .iter()
            .map(|loc| {
                format!(
                    "{}:{}:{}-{}:{}",
                    loc.uri.path(),
                    loc.range.start.line,
                    loc.range.start.character,
                    loc.range.end.line,
                    loc.range.end.character
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        GotoDefinitionResponse::Link(_) => "Link(...)".to_string(),
    }
}

#[rstest]
pub fn definition_namespace_fragments_in_spec(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE System
    FUNCTION_BLOCK Controller
    END_FUNCTION_BLOCK
END_NAMESPACE

FUNCTION_BLOCK fb1
    VAR
        x : System.Controller;
    END_VAR
END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    let mut specs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::Spec(s) = node {
            specs.push(s);
        }
        ControlFlow::Continue(())
    });

    // Find the Spec for System.Controller (the one with a namespace)
    let ns_spec = specs
        .iter()
        .find(|s| {
            let kind = s.kind(&with_db);
            matches!(kind, hir::hir_def::expressions::spec::SpecKind::Target(t) if t.path.namespace.is_some())
        })
        .expect("should find a namespace-qualified Spec");

    // Definition on "System" fragment -> should go to namespace declaration
    let system_offset = source.find("System.Controller;").unwrap();
    let def_ns = ns_spec.definition(&with_db, system_offset).unwrap();
    assert_snapshot!(format_definition_response(&def_ns), @"/test0.st:1:10-1:16");

    // Definition on "Controller" target -> should go to the POU definition
    let ctrl_offset = source.find("System.Controller;").unwrap() + "System.".len();
    let def_target = ns_spec.definition(&with_db, ctrl_offset).unwrap();
    assert_snapshot!(format_definition_response(&def_target), @"/test0.st:2:19-2:29");
}

#[rstest]
pub fn definition_namespace_path_expr_in_body(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE System
    FUNCTION Sin : REAL
    VAR_INPUT
        x : REAL;
    END_VAR
    END_FUNCTION
END_NAMESPACE

FUNCTION fn1 : REAL
VAR
    x : REAL;
END_VAR
    x := System.Sin(x := x);
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    // Find the PathExpr nodes
    let mut path_exprs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::PathExpr(p) = node {
            path_exprs.push(p);
        }
        ControlFlow::Continue(())
    });

    // The PathExpr for "System" in the body should go to namespace definition
    let system_offset = source.find("System.Sin").unwrap();
    let system_path = path_exprs
        .iter()
        .find(|p| {
            let span = p.get_span(&with_db);
            system_offset >= span.start_byte && system_offset <= span.end_byte
        })
        .expect("should find PathExpr at System position");

    let def = system_path.definition(&with_db, system_offset).unwrap();
    assert_snapshot!(format_definition_response(&def), @"/test0.st:1:10-1:16");
}

#[rstest]
pub fn definition_namespace_path_expr_via_descendant_at(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE System
    FUNCTION Sin : REAL
    VAR_INPUT
        x : REAL;
    END_VAR
    END_FUNCTION
END_NAMESPACE

FUNCTION fn1 : REAL
VAR
    x : REAL;
END_VAR
    x := System.Sin(x := x);
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);

    // Use descendant_at (like the server does) to find the node at "System" offset
    let system_offset = source.find("System.Sin").unwrap();
    let node = descendant_at(&with_db, file, system_offset);
    let node = node.expect("should find a node at System offset");

    // Debug: what node type did we find?
    let node_type = match &node {
        HirNode::PathExpr(_) => "PathExpr",
        HirNode::PouDecl(_) => "PouDecl",
        HirNode::VariableDecl(_) => "VariableDecl",
        HirNode::Spec(_) => "Spec",
        HirNode::Expr(_) => "Expr",
        HirNode::VariableAccess(_) => "VariableAccess",
        HirNode::Namespace(_) => "Namespace",
        _ => "Other",
    };
    assert_snapshot!(node_type, @"PathExpr");

    let def = node.definition(&with_db, system_offset);
    assert!(
        def.is_some(),
        "definition should return Some for namespace PathExpr"
    );
    assert_snapshot!(format_definition_response(&def.unwrap()), @"/test0.st:1:10-1:16");
}

/// A positional argument written as a name is that name: on `level` in
/// `Twice(level)` the definition is the variable passed, as it is in
/// `Twice(level + 1)`, not the input of `Twice` the argument binds. A binding
/// names its input, `value` in `value := level`, and its value the variable;
/// an instance's call takes its arguments the same way.
#[rstest]
pub fn definition_on_a_positional_argument_is_what_it_names(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Twice : DINT
VAR_INPUT value : DINT; END_VAR
    Twice := value * 2;
END_FUNCTION

FUNCTION_BLOCK Acc
VAR_INPUT amount : DINT; END_VAR
END_FUNCTION_BLOCK

FUNCTION Caller : DINT
VAR level : DINT; a : Acc; END_VAR
    Caller := Twice(level) + Twice(value := level);
    a(level);
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let definition = |marker: &str, inside: usize| {
        let offset = source.find(marker).unwrap() + inside;
        let node = descendant_at(&with_db, file, offset).expect("a node");
        let def = node.definition(&with_db, offset).expect("a definition");
        format!("{marker} +{inside}: {}", format_definition_response(&def))
    };
    let answers = [
        definition("Twice(level)", "Twice(".len()),
        definition("value := level", 0),
        definition("value := level", "value := ".len()),
        definition("a(level)", "a(".len()),
    ];
    assert_snapshot!(answers.join("\n"), @r"
    Twice(level) +6: /test0.st:11:4-11:9
    value := level +0: /test0.st:2:10-2:15
    value := level +9: /test0.st:11:4-11:9
    a(level) +2: /test0.st:11:4-11:9
    ");
}

/// An index is an expression like any other: what it reads is reached from it.
#[rstest]
pub fn definition_in_the_index_of_a_read_by_position(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Pick : INT
VAR_INPUT
    k : LINT;
    values : INT...;
END_VAR
    Pick := ...values[k];
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);
    let offset = source.find("...values[k]").unwrap() + "...values[".len();
    let node = descendant_at(&with_db, file, offset).expect("a node at the index");
    let def = node.definition(&with_db, offset).expect("its definition");
    assert_snapshot!(format_definition_response(&def), @"/test0.st:3:4-3:5");
}

#[rstest]
pub fn definition_variable_ref_elementary_type(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1
    VAR
        x : INT;
    END_VAR
        x := 5;
END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);

    // Find the node at "x" in the body (x := 5)
    let body_x_offset = source.rfind("x").unwrap();
    let node = descendant_at(&with_db, file, body_x_offset).expect("should find node at x");

    let def = node.definition(&with_db, body_x_offset).unwrap();
    // Should go to the variable declaration, not the type
    assert_snapshot!(format_definition_response(&def), @"/test0.st:3:8-3:9");
}

#[rstest]
pub fn definition_variable_ref_target_type(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Engine
    VAR
        power : INT;
    END_VAR
END_FUNCTION_BLOCK

FUNCTION_BLOCK fb1
    VAR
        motor : Engine;
    END_VAR
        motor.power := 5;
END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);

    // Find the node at "motor" in the body (motor.power := 5)
    let motor_offset = source.rfind("motor").unwrap();
    let node = descendant_at(&with_db, file, motor_offset).expect("should find node at motor");

    let def = node.definition(&with_db, motor_offset).unwrap();
    // A variable goes to where it is declared, whatever its type: its type is
    // the type definition's.
    assert_snapshot!(format_definition_response(&def), @"/test0.st:9:8-9:13");
}

#[rstest]
pub fn definition_config_prog_type(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
END_PROGRAM

CONFIGURATION MyCfg
    RESOURCE Res ON CPU
        TASK t1(PRIORITY := 5);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    // Find the ProgConfig node
    let mut prog_configs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::ProgConfig(p) = node {
            prog_configs.push(p);
        }
        ControlFlow::Continue(())
    });

    assert_eq!(prog_configs.len(), 1);
    let prog = prog_configs[0];

    // Definition on the prog_type (MyProg) should go to the PROGRAM declaration
    let prog_type_offset = source.rfind("MyProg").unwrap();
    let def = prog.definition(&with_db, prog_type_offset).unwrap();
    // Should point to the PROGRAM MyProg declaration (line 1)
    assert_snapshot!(format_definition_response(&def), @"/test0.st:1:8-1:14");
}

#[rstest]
pub fn definition_config_with_task_ref(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM MyProg
END_PROGRAM

CONFIGURATION MyCfg
    RESOURCE Res ON CPU
        TASK t1(PRIORITY := 5);
        PROGRAM inst1 WITH t1 : MyProg;
    END_RESOURCE
END_CONFIGURATION
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    // Find the ProgConfig node
    let mut prog_configs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::ProgConfig(p) = node {
            prog_configs.push(p);
        }
        ControlFlow::Continue(())
    });

    assert_eq!(prog_configs.len(), 1);
    let prog = prog_configs[0];

    // Definition on "t1" in "WITH t1" should go to the TASK declaration
    let task_ref = prog.task(&with_db).unwrap();
    let task_offset = task_ref.get_span(&with_db).start_byte;
    let def = prog.definition(&with_db, task_offset).unwrap();
    // Should point to the task name "t1" in the TASK declaration (line 5)
    assert_snapshot!(format_definition_response(&def), @"/test0.st:6:13-6:15");
}

#[rstest]
pub fn definition_config_task_node(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION MyCfg
    RESOURCE Res ON CPU
        TASK t1(PRIORITY := 5);
    END_RESOURCE
END_CONFIGURATION
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    // Find the Task node
    let mut tasks = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::Task(t) = node {
            tasks.push(t);
        }
        ControlFlow::Continue(())
    });

    assert_eq!(tasks.len(), 1);
    let task = tasks[0];

    // Definition on the task name should go to itself
    let name_offset = task.name(&with_db).get_span(&with_db).start_byte;
    let def = task.definition(&with_db, name_offset).unwrap();
    assert_snapshot!(format_definition_response(&def), @"/test0.st:3:13-3:15");
}

/// A namespace path written RELATIVE to the enclosing namespace resolves the
/// way the checker resolves it: `Impl` inside `NAMESPACE Lib` is `Lib.Impl`.
/// The IDE used to look the written path up as if it were absolute, so
/// go-to-definition on `Impl` here found nothing while the call compiled.
#[rstest]
pub fn definition_relative_namespace_path_in_body(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE Lib
    NAMESPACE Impl
        FUNCTION hidden : INT
            hidden := 1;
        END_FUNCTION
    END_NAMESPACE

    FUNCTION api : INT
        api := Impl.hidden();
    END_FUNCTION
END_NAMESPACE
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    let mut path_exprs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::PathExpr(p) = node {
            path_exprs.push(p);
        }
        ControlFlow::Continue(())
    });

    let impl_offset = source.find("Impl.hidden()").unwrap();
    let impl_path = path_exprs
        .iter()
        .find(|p| {
            let span = p.get_span(&with_db);
            impl_offset >= span.start_byte && impl_offset <= span.end_byte
        })
        .expect("a PathExpr at Impl");

    let def = impl_path
        .definition(&with_db, impl_offset)
        .expect("Impl resolves to NAMESPACE Lib.Impl from inside Lib");
    assert_snapshot!(format_definition_response(&def), @"/test0.st:2:14-2:18");
}

/// The same relative rule in a type spec and in a USING: both are written
/// inside `Lib`, so `Impl` in each means `Lib.Impl`.
#[rstest]
pub fn definition_relative_namespace_path_in_spec_and_using(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE Lib
    USING Impl;
    NAMESPACE Impl
        TYPE T : INT; END_TYPE
    END_NAMESPACE
    FUNCTION api : INT
        VAR x : Impl.T; END_VAR
    END_FUNCTION
END_NAMESPACE
"#;

    let file = add_source(&mut with_db, source);
    let sema = semantic_index(&with_db, file);

    let spec_offset = source.find("Impl.T").unwrap();
    let mut using = None;
    let mut spec = None;
    let _ = sema.walk_hir(&with_db, &mut |node| {
        match node {
            HirNode::Using(u) => using = Some(u),
            HirNode::Spec(s) => {
                let span = s.get_span(&with_db);
                if spec_offset >= span.start_byte && spec_offset <= span.end_byte {
                    spec = Some(s);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });

    let def = using
        .expect("the USING")
        .definition(&with_db, 0)
        .expect("USING Impl inside Lib names Lib.Impl");
    assert_snapshot!(format_definition_response(&def), @"/test0.st:3:14-3:18");

    let def = spec
        .expect("the spec at Impl.T")
        .definition(&with_db, spec_offset)
        .expect("Impl in the spec names Lib.Impl");
    assert_snapshot!(format_definition_response(&def), @"/test0.st:3:14-3:18");
}

/// On its own name a declaration IS the definition. Forwarding to the type
/// answered nothing for an elementary one, which left the link an inlay hint
/// puts on a parameter resolving nowhere.
#[rstest]
pub fn definition_on_a_declaration_name(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb
    VAR_INPUT
        p : INT;
    END_VAR
END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);

    let offset = source.find("p : INT").expect("the declaration");
    let node = descendant_at(&with_db, file, offset).expect("a node at p");
    let def = node.definition(&with_db, offset).expect("a definition");

    assert_snapshot!(format_definition_response(&def), @"/test0.st:3:8-3:9");
}

/// Structured Text declares these where it defines them, so asking for a
/// declaration answers. It used to answer for variables and fields only, and
/// a PROGRAM's or a METHOD's own name had no definition arm either.
#[rstest]
#[case::a_function_block("fb\nMETHOD")]
#[case::a_method("m : INT")]
#[case::a_namespace("ns\nFUNCTION_BLOCK")]
#[case::a_program("prog\nVAR")]
#[case::a_variable("inst : ")]
pub fn declaration_answers_for_every_named_thing(mut with_db: RootDatabase, #[case] needle: &str) {
    let source = r#"
NAMESPACE ns
FUNCTION_BLOCK fb
METHOD m : INT
END_METHOD
END_FUNCTION_BLOCK
END_NAMESPACE

PROGRAM prog
VAR
    inst : ns.fb;
END_VAR
END_PROGRAM
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find(needle).expect("the name");
    let node = descendant_at(&with_db, file, offset).expect("a node");

    assert!(
        ide_proto::handlers::DeclarationHandler::declaration(&node, &with_db).is_some(),
        "no declaration for {node:?}"
    );
}

/// An interface method's implementations are the same-named methods of every
/// POU implementing it. Only the interface itself answered.
#[rstest]
pub fn an_interface_method_finds_its_implementations(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE Drivable
METHOD Halt : INT
END_METHOD
END_INTERFACE

FUNCTION_BLOCK fb IMPLEMENTS Drivable
METHOD Halt : INT
END_METHOD
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find("Halt : INT").expect("the prototype");
    let node = descendant_at(&with_db, file, offset).expect("a node");

    let found = ide_proto::handlers::ImplementationHandler::implementation(&node, &with_db)
        .expect("an implementation");
    let auto_lsp::lsp_types::request::GotoImplementationResponse::Link(links) = found else {
        panic!("expected links")
    };

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target_range.start.line, 7);
}

/// The same, for an implementation written in another case: `HALT`
/// implements `Halt`, and the compiler dispatches to it.
#[rstest]
pub fn an_interface_method_finds_its_implementations_in_any_case(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE Drivable
METHOD Halt : INT
END_METHOD
END_INTERFACE

FUNCTION_BLOCK fb IMPLEMENTS Drivable
METHOD HALT : INT
END_METHOD
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find("Halt : INT").expect("the prototype");
    let node = descendant_at(&with_db, file, offset).expect("a node");

    let found = ide_proto::handlers::ImplementationHandler::implementation(&node, &with_db)
        .expect("an implementation");
    let auto_lsp::lsp_types::request::GotoImplementationResponse::Link(links) = found else {
        panic!("expected links")
    };
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target_range.start.line, 7);
}

/// An override further down is an implementation too: a POU deriving from
/// the implementer answers with its own method. Only the POUs naming the
/// interface in their header answered.
#[rstest]
pub fn an_interface_method_finds_the_overrides_below_its_implementer(mut with_db: RootDatabase) {
    let source = r#"
INTERFACE Drivable
METHOD Halt : INT
END_METHOD
END_INTERFACE

FUNCTION_BLOCK fb IMPLEMENTS Drivable
METHOD PUBLIC Halt : INT
END_METHOD
END_FUNCTION_BLOCK

FUNCTION_BLOCK derived EXTENDS fb
METHOD PUBLIC OVERRIDE Halt : INT
END_METHOD
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find("Halt : INT").expect("the prototype");
    let node = descendant_at(&with_db, file, offset).expect("a node");

    let found = ide_proto::handlers::ImplementationHandler::implementation(&node, &with_db)
        .expect("an implementation");
    let auto_lsp::lsp_types::request::GotoImplementationResponse::Link(links) = found else {
        panic!("expected links")
    };
    let mut lines: Vec<u32> = links
        .iter()
        .map(|link| link.target_range.start.line)
        .collect();
    lines.sort();
    assert_eq!(lines, [7, 12]);
}

/// A qualified value names the VARIANT, so it goes to where that variant is
/// written. Only the type half of `Mode#Running` resolved; the half the
/// reader clicked answered nothing.
#[rstest]
#[case::the_type_half(1, "/test0.st:1:5-1:9")]
#[case::the_variant_half(6, "/test0.st:1:19-1:26")]
pub fn definition_on_a_qualified_enum_value(
    mut with_db: RootDatabase,
    #[case] into: usize,
    #[case] expected: &str,
) {
    let source = r#"
TYPE Mode : (Idle, Running); END_TYPE

FUNCTION_BLOCK fb
VAR
    m : Mode;
END_VAR
    m := Mode#Running;
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.rfind("Mode#Running").expect("the value") + into;
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    assert_eq!(format_definition_response(&def), expected);
}

/// The type half names the type even where a variable of that name, caseless,
/// is in scope: both halves went to `Other`, the variable's type.
#[rstest]
#[case::the_type_half(1, "/test0.st:1:5-1:9")]
#[case::the_variant_half(6, "/test0.st:1:19-1:26")]
pub fn definition_on_a_qualified_enum_value_beside_a_variable_of_its_name(
    mut with_db: RootDatabase,
    #[case] into: usize,
    #[case] expected: &str,
) {
    let source = r#"
TYPE Mode : (Idle, Running); END_TYPE
TYPE Other : (Running, Idle); END_TYPE

FUNCTION_BLOCK fb
VAR
    mode : Other;
    m : Mode;
END_VAR
    m := Mode#Running;
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.rfind("Mode#Running").expect("the value") + into;
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    assert_eq!(format_definition_response(&def), expected);
}

/// Each name a task's SINGLE writes goes where it is declared, the names of a
/// path one by one. A STRUCT variable goes to its own declaration, as it does
/// in a body.
#[rstest]
#[case::global("start, INTERVAL", 0, "start : BOOL")]
#[case::resource("Res.flags", 0, "Res ON CPU")]
#[case::global_in_a_path("flags.go", 0, "flags : Flags")]
#[case::element("flags.go", 6, "go : BOOL")]
#[case::instance("inst.done", 0, "inst WITH A")]
#[case::output("inst.done", 5, "done : BOOL")]
#[case::output_of_an_instance("timer.q", 6, "q : BOOL")]
#[case::variable_with_a_bit("status.%X3", 0, "status : WORD")]
pub fn definition_on_what_a_single_reads(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] into: usize,
    #[case] declared: &str,
) {
    use crate::tests::lsp::{TRIGGERED, triggered_at};
    let file = add_source(&mut with_db, TRIGGERED);

    let offset = triggered_at(at) + into;
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    let decl = TRIGGERED.find(declared).expect(declared);
    let line = TRIGGERED[..decl].matches('\n').count();
    let col = decl - TRIGGERED[..decl].rfind('\n').map_or(0, |n| n + 1);
    assert!(
        format_definition_response(&def).starts_with(&format!("/test0.st:{line}:{col}-")),
        "{}",
        format_definition_response(&def)
    );
}

/// A global named like a type, caseless, goes to the global wherever the
/// configuration names it: each went to the type.
#[rstest]
#[case::a_global_value("g : INT := limit")]
#[case::a_single_subscript("bits[limit]")]
#[case::a_var_config_value("x : INT := limit")]
pub fn definition_on_a_global_named_like_a_type(mut with_db: RootDatabase, #[case] at: &str) {
    let source = r#"
TYPE Limit : INT; END_TYPE

PROGRAM P
VAR_OUTPUT bits : ARRAY[0..4] OF BOOL; END_VAR
VAR x : INT; END_VAR
    bits[0] := NOT bits[0];
END_PROGRAM

CONFIGURATION Cfg
    VAR_GLOBAL CONSTANT limit : INT := 4; END_VAR
    VAR_GLOBAL g : INT := limit; END_VAR
    RESOURCE R ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        TASK U(SINGLE := P1.bits[limit], PRIORITY := 2);
        PROGRAM P1 WITH T : P;
        PROGRAM P2 WITH U : P;
    END_RESOURCE
    VAR_CONFIG R.P1.x : INT := limit; END_VAR
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find(at).expect(at) + at.rfind("limit").expect("the name");
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    assert_eq!(format_definition_response(&def), "/test0.st:10:24-10:29");
}

/// Each name in a program configuration goes where it is declared: a variable
/// of the program, a VAR_GLOBAL, the TASK a function block runs under, and a
/// member a VAR_CONFIG path names. A function block instance goes to its own
/// declaration, as it does in a body.
#[rstest]
#[case::input("x1 := %IX", "x1 : BOOL")]
#[case::input_fed_by_a_global("x2 := w", "x2 : UINT")]
#[case::source("w, y1", "w : UINT")]
#[case::output("y1 => total", "y1 : UINT")]
#[case::sink("total, fb1", "total : UINT")]
#[case::function_block("fb1 WITH", "fb1 : Counter")]
#[case::task("FAST);", "FAST(INTERVAL")]
#[case::var_config_member("out AT %QW0", "out AT %Q*")]
#[case::var_config_resource("Res.P1", "Res ON CPU")]
#[case::var_config_instance("P1.d.out", "P1 WITH T")]
pub fn definition_in_a_program_configuration(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] declared: &str,
) {
    use crate::tests::lsp::{CONNECTED, connected_at};
    let file = add_source(&mut with_db, CONNECTED);

    let offset = connected_at(at, true);
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    let decl = connected_at(declared, false);
    let line = CONNECTED[..decl].matches('\n').count();
    let col = decl - CONNECTED[..decl].rfind('\n').map_or(0, |n| n + 1);
    assert!(
        format_definition_response(&def).starts_with(&format!("/test0.st:{line}:{col}-")),
        "{}",
        format_definition_response(&def)
    );
}

/// A VAR_CONFIG path that goes on into a STRUCT: its field leads to its declaration,
/// and so does a variable of a named type, as it does in a body.
#[rstest]
#[case::the_variable("e.fuel", "e : Engine")]
#[case::the_field("fuel : INT := 2", "fuel : INT;")]
pub fn definition_in_a_var_config_path_into_a_struct(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] declared: &str,
) {
    let source = r#"TYPE Engine : STRUCT fuel : INT; END_STRUCT; END_TYPE

PROGRAM Main
VAR e : Engine; END_VAR
END_PROGRAM

CONFIGURATION Cfg
RESOURCE Res ON CPU
    TASK T(INTERVAL := T#10ms, PRIORITY := 1);
    PROGRAM P1 WITH T : Main;
END_RESOURCE
VAR_CONFIG
    Res.P1.e.fuel : INT := 2;
END_VAR
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find(at).unwrap();
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).unwrap();
    let response = node.definition(&with_db, offset).expect("a definition");
    let target = source.find(declared).unwrap();
    let line = source[..target].matches('\n').count();
    let column = target - source[..target].rfind('\n').map_or(0, |n| n + 1);
    assert!(
        format_definition_response(&response).contains(&format!(":{line}:{column}-")),
        "{}",
        format_definition_response(&response)
    );
}

/// Each place of a chain goes to its declaration, as an assignment's does,
/// and so does the value.
#[rstest]
#[case::the_first("first := middle", "first : INT")]
#[case::a_middle_one("middle := last", "middle : INT")]
#[case::the_last("last := value", "last : INT")]
#[case::the_value("value;", "value : INT")]
pub fn definition_on_a_place_of_a_chain(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] declared: &str,
) {
    let source = r#"
FUNCTION f : INT
VAR first : INT; middle : INT; last : INT; value : INT; END_VAR
    first := middle := last := value;
    f := first;
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find(at).expect(at);
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    let decl = source.find(declared).expect(declared);
    let line = source[..decl].matches('\n').count();
    let col = decl - source[..decl].rfind('\n').map_or(0, |n| n + 1);
    assert!(
        format_definition_response(&def).starts_with(&format!("/test0.st:{line}:{col}-")),
        "{}",
        format_definition_response(&def)
    );
}

/// The place of a compound assignment goes to its declaration, and so does
/// the value, and each place of a chain with an operator in it.
#[rstest]
#[case::the_place("total += step", "total : INT")]
#[case::the_value("step;", "step : INT")]
#[case::a_place_with_an_operator_in_a_chain("total += last", "total : INT")]
#[case::the_place_on_its_right("last := step", "last : INT")]
pub fn definition_in_a_compound_assignment(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] declared: &str,
) {
    let source = r#"
FUNCTION f : INT
VAR total : INT; step : INT; last : INT; END_VAR
    total += step;
    total += last := step;
    f := total;
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.find(at).expect(at);
    let node = descendant_at(&with_db, file, offset).expect("a node");
    let def = node.definition(&with_db, offset).expect("a definition");

    let decl = source.find(declared).expect(declared);
    let line = source[..decl].matches('\n').count();
    let col = decl - source[..decl].rfind('\n').map_or(0, |n| n + 1);
    assert!(
        format_definition_response(&def).starts_with(&format!("/test0.st:{line}:{col}-")),
        "{}",
        format_definition_response(&def)
    );
}

/// A field an array's initializer names leads to its declaration.
#[rstest]
pub fn definition_of_a_field_in_an_array_initializer(mut with_db: RootDatabase) {
    let source = r#"TYPE Engine : STRUCT oil : REAL; fuel : INT; END_STRUCT; END_TYPE
FUNCTION F
VAR
    rows : ARRAY[0..1] OF Engine := [(fuel := 1)];
END_VAR
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let offset = source.rfind("fuel").unwrap();
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).unwrap();
    let response = node.definition(&with_db, offset).unwrap();
    assert_snapshot!(format_definition_response(&response), @"/test0.st:0:33-0:37");
}

/// A namespace's constant named in another file, bare, qualified, through
/// USING and in a bound, goes to its declaration.
#[rstest]
pub fn definition_of_a_namespace_constant(mut with_db: RootDatabase) {
    use db::WorkspaceDataBase;
    let constants = r#"NAMESPACE Limits
    VAR_CONSTANT
        HIGH : INT := 6;
    END_VAR
END_NAMESPACE

VAR_CONSTANT
    ROWS : INT := 10;
END_VAR
"#;
    let uses = r#"FUNCTION Uses : INT
VAR
    cells : ARRAY[0..ROWS] OF INT;
END_VAR
    Uses := Limits.HIGH + ROWS;
END_FUNCTION

FUNCTION Imported : INT
USING Limits;
    Imported := HIGH;
END_FUNCTION
"#;
    crate::tests::utils::add_sources(&mut with_db, &[constants, uses]);
    let file = with_db
        .get_file(&auto_lsp::lsp_types::Url::parse("file:///test1.st").unwrap())
        .unwrap();

    let found: Vec<String> = [
        ("ROWS] OF", 0),
        ("Limits.HIGH", 7),
        ("ROWS;", 0),
        ("HIGH;", 0),
    ]
    .iter()
    .map(|(needle, delta)| {
        let offset = uses.find(needle).unwrap() + delta;
        let node = descendant_at(&with_db, file, offset).unwrap();
        let def = node.definition(&with_db, offset).unwrap();
        format!("{needle:?}+{delta} -> {}", format_definition_response(&def))
    })
    .collect();
    assert_snapshot!(found.join("\n"), @r#"
    "ROWS] OF"+0 -> /test0.st:7:4-7:8
    "Limits.HIGH"+7 -> /test0.st:2:8-2:12
    "ROWS;"+0 -> /test0.st:7:4-7:8
    "HIGH;"+0 -> /test0.st:2:8-2:12
    "#);
}

/// A field a partial access ends a path on goes where it is declared, by
/// `definition` and by `declaration`: `flags` of `bowl.flags.%X1` to the
/// STRUCT's element, `out` of `g.out.%X2` to the block's output. The access
/// types the end of the path as its slice, a BOOL, which is declared
/// nowhere, and both went nowhere.
#[rstest]
pub fn a_field_under_a_partial_access_goes_to_its_declaration(mut with_db: RootDatabase) {
    use crate::tests::lsp::SLICED;
    let file = add_source(&mut with_db, SLICED);
    for (at, declared) in [("flags.%X1", "flags : Bits"), ("out.%X2", "out : Bits")] {
        let offset = SLICED.find(at).expect(at);
        let node = descendant_at(&with_db, file, offset).expect("a node");
        let decl = SLICED.find(declared).expect(declared);
        let line = SLICED[..decl].matches('\n').count();
        let col = decl - SLICED[..decl].rfind('\n').map_or(0, |n| n + 1);
        let start = format!("/test0.st:{line}:{col}-");

        let def = node.definition(&with_db, offset).expect("a definition");
        let def = format_definition_response(&def);
        assert!(def.starts_with(&start), "{at}: {def}, not {start}");
        let declaration = ide_proto::handlers::DeclarationHandler::declaration(&node, &with_db)
            .expect("a declaration");
        let declaration = format_definition_response(&declaration);
        assert!(
            declaration.starts_with(&start),
            "{at}: {declaration}, not {start}"
        );
    }
}
