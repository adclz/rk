// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::ControlFlow;

use auto_lsp::lsp_types::HoverContents;
use auto_lsp::lsp_types::MarkedString;
use db::RootDatabase;
use db::WorkspaceDataBase;
use hir::HasName;
use hir::HirNodeInfo;
use hir::hir_def::hir_node::HirNode;
use hir::hir_def::semantic_index::semantic_index;
use ide_proto::handlers::HoverHandler;
use ide_proto::walk::WalkHir;
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::with_db;
use crate::tests::utils::{add_source, add_sources};

/// Walk the HIR and collect hover text using the provided extraction closure.
fn collect_hovers(
    db: &mut RootDatabase,
    source: &str,
    extract: impl Fn(&RootDatabase, &HirNode) -> Option<String>,
) -> String {
    let file = add_source(db, source);
    let sema = semantic_index(db, file);

    let mut nodes = vec![];
    let _ = sema.walk_hir(db, &mut |node| {
        nodes.push(node);
        ControlFlow::Continue(())
    });

    nodes
        .iter()
        .filter_map(|node| extract(db, node))
        .collect::<Vec<String>>()
        .join("\n")
}

fn hover_markup(contents: HoverContents) -> Option<String> {
    match contents {
        HoverContents::Scalar(marked) => Some(marker_string_to_string(marked)),
        HoverContents::Array(arr) => Some(
            arr.into_iter()
                .map(marker_string_to_string)
                .collect::<Vec<String>>()
                .join("\n"),
        ),
        HoverContents::Markup(markup) => Some(markup.value.to_string()),
    }
}

fn marker_string_to_string(marker: MarkedString) -> String {
    match marker {
        MarkedString::String(s) => s,
        MarkedString::LanguageString(l) => {
            let language = l.language;
            let value = l.value;
            format!("```{language}\n{value}\n```")
        }
    }
}

#[rstest]
pub fn pous_hover_comment(mut with_db: RootDatabase) {
    let source = r#"
// # fn1 comment
FUNCTION fn1
END_FUNCTION

FUNCTION_BLOCK fb1 /* # fb1 comment*/
END_FUNCTION_BLOCK

(* # class1 comment *)
CLASS class1
END_CLASS
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    FUNCTION fn1
    ```

    ```iecst
    FUNCTION_BLOCK fb1
    ```

    ---
    size = 0

    ---
    # fb1 comment
    ```iecst
    CLASS class1
    ```

    ---
    size = 0

    ---
    # class1 comment
    ");
}

#[rstest]
pub fn multiline_block_comment_hover(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE System

    /*
    ## SR - Set-Dominant Bistable

    - `S1` = **TRUE** sets output `Q1` to TRUE
    - `R` = **TRUE** resets output `Q1` to FALSE
    - If both are TRUE, **set wins**
    */
    FUNCTION_BLOCK SR
    END_FUNCTION_BLOCK

END_NAMESPACE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    System
    FUNCTION_BLOCK SR
    ```

    ---
    size = 0

    ---
    ## SR - Set-Dominant Bistable

    - `S1` = **TRUE** sets output `Q1` to TRUE
    - `R` = **TRUE** resets output `Q1` to FALSE
    - If both are TRUE, **set wins**
    ");
}

#[rstest]
pub fn namespace_hover(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE System

    NAMESPACE Subsystem1
        
    END_NAMESPACE
END_NAMESPACE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::Namespace(ns) = node else { return None };
        hover_markup(node.hover(db, ns.name_span(db).start_byte).unwrap().contents)
    }), @r"
    ```iecst
    NAMESPACE System
    ```
                        

    ```iecst
    NAMESPACE System.Subsystem1
    ```
    ");
}

#[rstest]
pub fn variables_hover_comment(mut with_db: RootDatabase) {
    let source = r#"
// # fn1 comment
FUNCTION_BLOCK fb1
    VAR
        // # var1 comment
        var1: INT; // inline comment
        (* # var2 comment *)
        var2: INT;

        var3: INT; /* # var3 comment */
    END_VAR

END_FUNCTION_BLOCK
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::VariableDecl(var) = node else { return None };
        hover_markup(var.hover(db, 0)?.contents)
    }), @r"
    ```iecst
    (VAR) var1: INT
    ```

    ---
    size = 2, offset = 0

    ```iecst
    (VAR) var2: INT
    ```

    ---
    size = 2, offset = 2

    ---
    # var2 comment
    ```iecst
    (VAR) var3: INT
    ```

    ---
    size = 2, offset = 4

    ---
    # var3 comment
    ");
}

#[rstest]
pub fn namespace_path(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE System.Subsystem1

    FUNCTION_BLOCK fb1

    END_FUNCTION_BLOCK

    NAMESPACE Subsystem1

        FUNCTION_BLOCK fb2

        END_FUNCTION_BLOCK

    END_NAMESPACE

END_NAMESPACE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    System.Subsystem1
    FUNCTION_BLOCK fb1
    ```

    ---
    size = 0

    ```iecst
    System.Subsystem1.Subsystem1
    FUNCTION_BLOCK fb2
    ```

    ---
    size = 0
    ");
}

#[rstest]
pub fn hover_array_type_decl(mut with_db: RootDatabase) {
    let source = r#"
TYPE Arr10: ARRAY[1..10] OF INT; END_TYPE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    TYPE Arr10: ARRAY [1..10] OF INT
    ```

    ---
    size = 20
    ");
}

#[rstest]
pub fn hover_subrange_type_decl(mut with_db: RootDatabase) {
    let source = r#"
TYPE ASubrange: INT (0..6) END_TYPE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    TYPE ASubrange: INT (0..6)
    ```

    ---
    size = 2
    ");
}

#[rstest]
pub fn hover_enum_type_decl(mut with_db: RootDatabase) {
    let source = r#"
TYPE AnEnum: (A, B, C, D) END_TYPE
TYPE ABiggerEnum: (
    A, 
    B, 
    C, 
    D,
    E,
    F,
    G,
    H,
    I,
    J, // should start collapsing here
    K,
    L) 
END_TYPE

"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    TYPE AnEnum: ENUM A, B, C, D 
    ```

    ---
    size = 4

    ```iecst
    TYPE ABiggerEnum: ENUM A, B, C, D, E, F, G, H, I, J, ... (2 more) 
    ```

    ---
    size = 4
    ");
}

#[rstest]
pub fn hover_type_specs(mut with_db: RootDatabase) {
    let source = r#"
TYPE
    Arr10: ARRAY[1..10] OF INT;
    ASubrange: INT (0..6);
    Alias: Arr10;
END_TYPE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::Spec(ty) = node else { return None };
        hover_markup(ty.hover(db, 0)?.contents)
    }), @r"
    ```iecst
    ARRAY [1..10] OF INT
    ```

    ```iecst
    INT
    ```

    ```iecst
    INT (0..6)
    ```

    ```iecst
    INT
    ```
    ```iecst
    TYPE Arr10: ARRAY [1..10] OF INT
    ```

    ---
    size = 20
    ");
}

#[rstest]
pub fn hover_struct_type_with_fields_decl(mut with_db: RootDatabase) {
    let source = r#"
TYPE 
    Engine: STRUCT
        oil: INT;
        fuel: BOOL;
    END_STRUCT

    Engine: STRUCT
        oil1: INT;
        oil2: BOOL;
        oil3: INT;
        oil4: BOOL;
        oil5: INT; 
        oil6: BOOL;
        oil7: INT;
        oil8: BOOL;
        oil9: INT;
        oil10: BOOL; // should start collapsing here
        oil11: INT;
        oil12: BOOL;
    END_STRUCT
END_TYPE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    TYPE Engine: STRUCT 
        oil: INT,
        fuel: BOOL

    ```

    ---
    size = 4

    ```iecst
    TYPE Engine: STRUCT 
        oil1: INT,
        oil2: BOOL,
        oil3: INT,
        oil4: BOOL,
        oil5: INT,
        oil6: BOOL,
        oil7: INT,
        oil8: BOOL,
        oil9: INT,
        oil10: BOOL
        ... (2 more fields)

    ```

    ---
    size = 24
    ");
}

#[rstest]
pub fn hover_struct_elements(mut with_db: RootDatabase) {
    let source = r#"
TYPE 
    Engine: STRUCT
        oil: INT;
        fuel: BOOL;
    END_STRUCT
END_TYPE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::StructElement(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    oil: INT
    ```

    ---
    size = 2, offset = 0

    ```iecst
    fuel: BOOL
    ```

    ---
    size = 1, offset = 2
    ");
}

#[rstest]
pub fn hover_path_exprs(mut with_db: RootDatabase) {
    let source = r#"
TYPE 
    Engine: STRUCT
        oil: INT;
        fuel: BOOL;
    END_STRUCT
END_TYPE

FUNCTION_BLOCK fb
    VAR
        my_var: Engine;
    END_VAR

    my_var.oil := my_var.fuel;
END_FUNCTION_BLOCK
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PathExpr(_) = node else { return None };
        assert!(node.hover(db, 0).is_some(), "Expected hover on path expression");
        hover_markup(node.hover(db, 0)?.contents)
    }), @r"
    ```iecst
    (VAR) my_var: Engine
    ```

    ---
    size = 4, offset = 0

    ```iecst
    oil: INT
    ```

    ---
    size = 2, offset = 0

    ```iecst
    (VAR) my_var: Engine
    ```

    ---
    size = 4, offset = 0

    ```iecst
    fuel: BOOL
    ```

    ---
    size = 1, offset = 2
    ");
}

#[rstest]
pub fn hover_namespace_fragments_in_spec(mut with_db: RootDatabase) {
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

    // Hover on "System" fragment -> should show namespace hover
    let system_offset = source.find("System.Controller;").unwrap();
    let hover_ns = ns_spec.hover(&with_db, system_offset).unwrap();
    assert_snapshot!(hover_markup(hover_ns.contents).unwrap(), @r"
    ```iecst
    NAMESPACE System
    ```
    ");

    // Hover on "Controller" target -> should show resolved type hover
    let ctrl_offset = source.find("System.Controller;").unwrap() + "System.".len();
    let hover_target = ns_spec.hover(&with_db, ctrl_offset).unwrap();
    assert_snapshot!(hover_markup(hover_target.contents).unwrap(), @r"
    ```iecst
    System
    FUNCTION_BLOCK Controller
    ```

    ---
    size = 0
    ");
}

#[rstest]
pub fn hover_namespace_path_expr_in_body(mut with_db: RootDatabase) {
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

    // Find the PathExpr nodes for "System" (the namespace fragment in the body)
    let mut path_exprs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::PathExpr(p) = node {
            path_exprs.push(p);
        }
        ControlFlow::Continue(())
    });

    // The PathExpr for "System" in the body should show namespace hover
    let system_offset = source.find("System.Sin").unwrap();
    let system_path = path_exprs
        .iter()
        .find(|p| {
            let span = p.get_span(&with_db);
            system_offset >= span.start_byte && system_offset <= span.end_byte
        })
        .expect("should find PathExpr at System position");

    let hover = system_path.hover(&with_db, system_offset).unwrap();
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    NAMESPACE System
    ```
    ");
}

#[rstest]
pub fn hover_config_task(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION MyCfg
    RESOURCE Res ON CPU
        TASK t1(PRIORITY := 5);
    END_RESOURCE
END_CONFIGURATION
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::Task(t) = node else { return None };
        hover_markup(t.hover(db, t.name(db).get_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    TASK t1 (PRIORITY := 5)
    ```
    ");
}

#[rstest]
pub fn hover_config_prog_instance(mut with_db: RootDatabase) {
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

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::ProgConfig(p) = node else { return None };
        hover_markup(p.hover(db, p.name(db).get_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    PROGRAM inst1 WITH t1 : MyProg
    ```
    ");
}

#[rstest]
pub fn hover_config_with_task_ref(mut with_db: RootDatabase) {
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

    let mut prog_configs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::ProgConfig(p) = node {
            prog_configs.push(p);
        }
        ControlFlow::Continue(())
    });

    assert_eq!(prog_configs.len(), 1);
    let prog = prog_configs[0];

    // Hover on "t1" in "WITH t1" should show the task hover
    let task_ref = prog.task(&with_db).unwrap();
    let task_offset = task_ref.get_span(&with_db).start_byte;
    let hover = prog.hover(&with_db, task_offset).unwrap();
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    TASK t1 (PRIORITY := 5)
    ```
    ");
}

#[rstest]
pub fn hover_config_prog_type_spec(mut with_db: RootDatabase) {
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

    // Find Spec nodes — the prog_type spec should show PROGRAM hover
    let mut specs = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::Spec(s) = node {
            specs.push(s);
        }
        ControlFlow::Continue(())
    });

    // Find the Spec for MyProg (the one with a Target kind matching "MyProg")
    let prog_spec = specs
        .iter()
        .find(|s| {
            let kind = s.kind(&with_db);
            matches!(kind, hir::hir_def::expressions::spec::SpecKind::Target(t) if t.path.target.with_case.text(&with_db) == "MyProg")
        })
        .expect("should find MyProg Spec");

    let hover = prog_spec.hover(&with_db, 0).unwrap();
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    PROGRAM MyProg
    ```

    ---
    size = 0
    ");
}

#[rstest]
pub fn hover_comment_bracket_ref_link(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK MyFB
END_FUNCTION_BLOCK

(* Uses [MyFB] internally *)
FUNCTION fn1
END_FUNCTION
"#;

    add_sources(&mut with_db, &[source]);
    let sema = semantic_index(&with_db, *with_db.get_files().iter().last().unwrap());

    let mut pous = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::PouDecl(p) = node {
            pous.push(p);
        }
        ControlFlow::Continue(())
    });

    // fn1 has a comment with [MyFB] → should become a markdown link
    let fn1 = pous
        .iter()
        .find(|p| p.get_name_ident(&with_db).text(&with_db) == "fn1")
        .unwrap();
    let hover = fn1
        .hover(&with_db, fn1.get_name_span(&with_db).start_byte)
        .unwrap();
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    FUNCTION fn1
    ```

    ---
    Uses [MyFB](file:///test0.st) internally
    ");
}

#[rstest]
pub fn hover_comment_bracket_ref_unresolved(mut with_db: RootDatabase) {
    let source = r#"
(* References [NonExistent] type *)
FUNCTION fn1
END_FUNCTION
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PouDecl(ty) = node else { return None };
        hover_markup(ty.hover(db, ty.get_name_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    FUNCTION fn1
    ```

    ---
    References [NonExistent] type
    ");
}

#[rstest]
pub fn hover_comment_bracket_ref_variable(mut with_db: RootDatabase) {
    let source = r#"
CLASS Sensor
END_CLASS

FUNCTION fn1
VAR
    (* Controls a [Sensor] *)
    x : INT;
END_VAR
END_FUNCTION
"#;

    add_sources(&mut with_db, &[source]);
    let sema = semantic_index(&with_db, *with_db.get_files().iter().last().unwrap());

    let mut vars = vec![];
    let _ = sema.walk_hir(&with_db, &mut |node| {
        if let HirNode::VariableDecl(v) = node {
            vars.push(v);
        }
        ControlFlow::Continue(())
    });

    let x_var = vars
        .iter()
        .find(|v| v.name(&with_db).text(&with_db) == "x")
        .unwrap();
    let hover = x_var.hover(&with_db, 0).unwrap();
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    (VAR) x: INT
    ```

    ---
    size = 2

    ---
    Controls a [Sensor](file:///test0.st)
    ");
}

/// Array bound expressions should show inferred type on hover (not {unknown})
#[rstest]
fn array_bound_expr_hover(mut with_db: RootDatabase) {
    let source = "TYPE MyArr : ARRAY[0..10] OF INT; END_TYPE\n";

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::Expr(e) = node else { return None };
        hover_markup(e.hover(db, e.get_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    {integer} 0
    ```

    ```iecst
    {integer} 10
    ```
    ");
}

/// Array bound expressions in multiline TYPE block should show inferred type on hover
#[rstest]
fn array_bound_expr_hover_type_block(mut with_db: RootDatabase) {
    let source = r#"
TYPE
    test0: ARRAY[0..10] OF INT;
END_TYPE
"#;

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::Expr(e) = node else { return None };
        hover_markup(e.hover(db, e.get_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    {integer} 0
    ```

    ```iecst
    {integer} 10
    ```
    ");
}

/// Array bound expressions in variable declarations should show inferred type on hover
#[rstest]
fn array_bound_expr_hover_variable(mut with_db: RootDatabase) {
    let source =
        "FUNCTION test\n    VAR\n        x : ARRAY[0..10] OF INT;\n    END_VAR\nEND_FUNCTION\n";

    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::Expr(e) = node else { return None };
        hover_markup(e.hover(db, e.get_span(db).start_byte)?.contents)
    }), @r"
    ```iecst
    {integer} 0
    ```

    ```iecst
    {integer} 10
    ```
    ");
}

#[rstest]
fn hover_range_same_file_highlights_declaration(mut with_db: RootDatabase) {
    // The declaration and the call live in the same file: the hover range is allowed to
    // point at the declaration site (this is the intentional decl-site highlight).
    let source =
        "FUNCTION helper : INT\nEND_FUNCTION\n\nFUNCTION main : INT\n    helper();\nEND_FUNCTION\n";
    let file = add_source(&mut with_db, source);

    let usage = source.rfind("helper").unwrap();
    let node = ide_proto::walk::descendant_at(&with_db, file, usage).unwrap();
    let hover = node.hover(&with_db, usage).unwrap();

    let range = hover
        .range
        .expect("same-file hover should carry a decl-site range");
    // `helper` is declared on line 0 after "FUNCTION ".
    assert_eq!(range.start.line, 0);
    assert_eq!(range.start.character, "FUNCTION ".len() as u32);
}

#[rstest]
fn hover_range_cross_file_has_no_range(mut with_db: RootDatabase) {
    // The definition lives in another file. LSP `Hover.range` cannot point across files,
    // so the range is dropped (otherwise it would land on unrelated text in this file).
    let lib = "FUNCTION helper : INT\nEND_FUNCTION\n";
    let user = "FUNCTION main : INT\n    helper();\nEND_FUNCTION\n";
    add_sources(&mut with_db, &[lib, user]);
    let file = with_db
        .get_file(&auto_lsp::lsp_types::Url::parse("file:///test1.st").unwrap())
        .unwrap();

    let usage = user.find("helper").unwrap();
    let node = ide_proto::walk::descendant_at(&with_db, file, usage).unwrap();
    let hover = node.hover(&with_db, usage).unwrap();

    assert!(
        hover.range.is_none(),
        "cross-file hover must not carry a range, got {:?}",
        hover.range
    );
}

/// Hovering a relative namespace fragment names the namespace it resolves
/// to, with the enclosing path the user did not have to write.
#[rstest]
pub fn relative_namespace_fragment_hover(mut with_db: RootDatabase) {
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
    let impl_offset = source.find("Impl.hidden").unwrap();
    let out = collect_hovers(&mut with_db, source, |db, node| {
        let HirNode::PathExpr(p) = node else {
            return None;
        };
        let span = p.get_span(db);
        if impl_offset < span.start_byte || impl_offset > span.end_byte {
            return None;
        }
        hover_markup(node.hover(db, impl_offset)?.contents)
    });
    assert!(out.contains("NAMESPACE Lib.Impl"), "{out}");
}

/// A length or a bound written in a spec is an expression like any other,
/// and hovering it used to say unknown. Nothing recorded a STRING length's
/// type at all, and a name resolved in a spec was only ever looked for in a
/// body, where it never appears.
#[rstest]
pub fn hover_on_a_spec_bound(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb
VAR CONSTANT
    SIZE : INT := 30;
END_VAR
VAR
    a : STRING[20];
    b : STRING[SIZE];
    c : ARRAY[0..9] OF INT;
    d : ARRAY[0..SIZE] OF INT;
END_VAR
END_FUNCTION_BLOCK
"#;
    let file = add_source(&mut with_db, source);

    let hovered: Vec<String> = ["20]", "SIZE]", "9]", "SIZE] OF"]
        .iter()
        .map(|needle| {
            let offset = source.find(needle).expect("the bound");
            let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
            let text = ide_proto::handlers::HoverHandler::hover(&node, &with_db, offset)
                .and_then(|h| hover_markup(h.contents))
                .expect("hover text");
            format!("{needle} -> {}", text.replace('\n', " ").trim())
        })
        .collect();

    assert_snapshot!(hovered.join("\n"), @r"
    20] -> ```iecst {integer} 20 ```
    SIZE] -> ```iecst (VAR CONSTANT) SIZE: INT := 30 ```  --- size = 2, offset = 0
    9] -> ```iecst {integer} 9 ```
    SIZE] OF -> ```iecst (VAR CONSTANT) SIZE: INT := 30 ```  --- size = 2, offset = 0
    ");
}

/// A name in a program configuration shows what it names.
#[rstest]
#[case::input("x1 := %IX", "(INPUT) x1: BOOL")]
#[case::source("w, y1", "(GLOBAL) w: UINT")]
#[case::function_block("fb1 WITH", "Counter")]
#[case::task("FAST);", "TASK FAST")]
#[case::var_config_member("out AT %QW0", "out: INT")]
pub fn hover_in_a_program_configuration(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] shown: &str,
) {
    use crate::tests::lsp::{CONNECTED, connected_at};
    let file = add_source(&mut with_db, CONNECTED);

    let offset = connected_at(at, true);
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    let markup = hover_markup(hover.contents).unwrap();
    assert!(markup.contains(shown), "{markup}");
}

/// A task's INTERVAL shows what it is: a TIME literal, or the CONSTANT
/// global that holds one. The literal used to show `{unknown}`.
#[rstest]
#[case::literal("T#10ms", "TIME")]
#[case::constant("period,", "period: TIME")]
#[case::namespace_constant("LONG,", "VAR_CONSTANT LONG: TIME := T#50ms")]
#[case::namespace("Cycle.LONG", "NAMESPACE Cycle")]
pub fn hover_on_a_task_interval(mut with_db: RootDatabase, #[case] at: &str, #[case] shown: &str) {
    let source = r#"
PROGRAM P
END_PROGRAM

NAMESPACE Cycle
    VAR_CONSTANT LONG : TIME := T#50ms; END_VAR
END_NAMESPACE

CONFIGURATION Cfg
VAR_GLOBAL CONSTANT period : TIME := T#20ms; END_VAR
    RESOURCE Res ON CPU
        TASK Fast(INTERVAL := T#10ms, PRIORITY := 1);
        TASK Slow(INTERVAL := period, PRIORITY := 2);
        TASK Slower(INTERVAL := Cycle.LONG, PRIORITY := 3);
        PROGRAM P1 WITH Fast : P;
        PROGRAM P2 WITH Slow : P;
        PROGRAM P3 WITH Slower : P;
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);

    let offset = source.find(at).unwrap();
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    let markup = hover_markup(hover.contents).unwrap();
    assert!(markup.contains(shown), "{markup}");
}

/// A direct variable shows the whole address, the image it is in, the wider
/// address it is part of, and the declarations located at it. It showed
/// `%QB` alone.
#[rstest]
pub fn hover_on_a_direct_variable(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM P
VAR b : BYTE; END_VAR
    b := %QB1;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL total AT %QW0 : UINT; high AT %QB1 : BYTE; END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH T : P;
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);

    let offset = source.find("%QB1;").unwrap() + 1;
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    %QB1 : BYTE
    ```
    ---
    Output, 8 bits.

    Bits 8 to 15 of `%QW0` (`total : UINT`).

    Declared here: `high : BYTE`.
    ");
}

/// Counting bytes, an address that shares bytes with others, none holding
/// the rest, shows each of them: `%MW8` shares byte 8 with `%MW7` and byte
/// 9 with `%MW9`.
#[rstest]
pub fn hover_on_a_direct_variable_that_shares_bytes(mut with_db: RootDatabase) {
    let _config =
        crate::tests::utils::with_config(&mut with_db, "[addresses]\nnumbering = \"byte\"\n");
    let source = r#"
PROGRAM P
VAR w : WORD; END_VAR
    w := %MW8;
    %MW9 := w;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL first AT %MW7 : WORD; END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH T : P;
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);

    let offset = source.find("%MW8;").unwrap() + 1;
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    assert_snapshot!(hover_markup(hover.contents).unwrap(), @r"
    ```iecst
    %MW8 : WORD
    ```
    ---
    Memory, 16 bits.

    Shares bytes with `%MW7` (`first : WORD`) and `%MW9`.
    ");
}

/// Everything a VAR_CONFIG entry and a connection write shows what it is:
/// the resource and the instance its path starts with, its type, and each
/// address, wherever it is written.
#[rstest]
#[case::resource("Res.inst1", 0, "RESOURCE Res ON CPU")]
#[case::instance("inst1.x", 0, "PROGRAM inst1 WITH T : Prog")]
#[case::entry_type(": BYTE;", 2, "BYTE")]
#[case::entry_address("%QB25", 1, "%QB25 : BYTE")]
#[case::global_address("%QW0", 1, "%QW0 : WORD")]
#[case::connection_address("%IX0.0", 1, "%IX0.0 : BOOL")]
pub fn hover_in_var_config(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] into: usize,
    #[case] shown: &str,
) {
    let source = r#"
PROGRAM Prog
VAR_INPUT x1 : BOOL; END_VAR
VAR x AT %Q* : BYTE; END_VAR
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL total AT %QW0 : UINT; END_VAR
VAR_CONFIG
    Res.inst1.x AT %QB25 : BYTE;
END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM inst1 WITH T : Prog(x1 := %IX0.0);
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);

    let config = source.find("CONFIGURATION").unwrap();
    let offset = config + source[config..].find(at).unwrap() + into;
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    let markup = hover_markup(hover.contents).unwrap();
    assert!(markup.contains(shown), "{markup}");
}

/// A name a resource shares with a program instance shows what the path reads
/// it as: the instance when a variable of it follows, and the resource when an
/// instance does.
#[rstest]
#[case::the_instance("Main.x", 0, "PROGRAM Main WITH T : Prog")]
#[case::the_resource("Main.Main.y", 0, "RESOURCE Main ON CPU")]
#[case::the_instance_through_the_resource("Main.Main.y", 5, "PROGRAM Main WITH T : Prog")]
pub fn hover_on_a_resource_named_like_an_instance(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] into: usize,
    #[case] shown: &str,
) {
    let source = r#"
PROGRAM Prog
VAR x : INT; y : INT; END_VAR
END_PROGRAM

CONFIGURATION Cfg
VAR_CONFIG
    Main.x : INT := 1;
    Main.Main.y : INT := 2;
END_VAR
    RESOURCE Main ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Main WITH T : Prog;
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);

    let offset = source.find(at).unwrap() + into;
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    let markup = hover_markup(hover.contents).unwrap();
    assert!(markup.contains(shown), "{markup}");
}

/// What a task's SINGLE writes shows what it is, each name of a path on its
/// own: the resource and the instance it starts with, the global or the
/// output, the element, and the address.
#[rstest]
#[case::global("start, INTERVAL", 0, "(GLOBAL) start: BOOL")]
#[case::resource("Res.flags", 0, "RESOURCE Res ON CPU")]
#[case::global_in_a_path("flags.go", 0, "(GLOBAL) flags: Flags")]
#[case::element("flags.go", 6, "go: BOOL")]
#[case::instance("inst.done", 0, "PROGRAM inst WITH A : Prog")]
#[case::output("inst.done", 5, "(OUTPUT) done: BOOL")]
#[case::array_output("inst.bits", 5, "(OUTPUT) bits: ARRAY [1..3] OF BOOL")]
#[case::subscript("which]", 0, "(GLOBAL CONSTANT) which: INT := 2")]
#[case::output_of_an_instance("timer.q", 6, "(OUTPUT) q: BOOL")]
#[case::variable_with_a_bit("status.%X3", 0, "(GLOBAL) status: WORD")]
#[case::address("%IX0.0", 1, "%IX0.0 : BOOL")]
pub fn hover_on_what_a_single_reads(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] into: usize,
    #[case] shown: &str,
) {
    use crate::tests::lsp::{TRIGGERED, triggered_at};
    let file = add_source(&mut with_db, TRIGGERED);

    let offset = triggered_at(at) + into;
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    let markup = hover_markup(hover.contents).unwrap();
    assert!(markup.contains(shown), "{markup}");
}

/// A declaration's hover shows what it takes in memory, as rust-analyzer
/// does: `size`, and `offset` where it sits in a STRUCT or an instance. A
/// VAR_IN_OUT member holds an address, a STRING its length and capacity, a
/// BOOL one byte; a FUNCTION and an `ARRAY[*]` have no size of their own.
#[rstest]
pub fn hover_shows_sizes(mut with_db: RootDatabase) {
    let source = r#"
TYPE Pair : STRUCT a : BOOL; b : LREAL; END_STRUCT; END_TYPE

FUNCTION_BLOCK Motor
VAR_INPUT speed : INT; END_VAR
VAR_IN_OUT shared : Pair; END_VAR
VAR log : ARRAY[0..9] OF DINT; END_VAR
END_FUNCTION_BLOCK

FUNCTION Sum : DINT
VAR_INPUT values : ARRAY[*] OF DINT; END_VAR
VAR name : STRING[10]; END_VAR
    Sum := 0;
END_FUNCTION

PROGRAM Main
VAR m : Motor; END_VAR
END_PROGRAM
"#;
    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let hover = match node {
            HirNode::PouDecl(pou) => pou.hover(db, pou.get_name_span(db).start_byte)?,
            HirNode::Program(program) => {
                program.hover(db, program.get_name_span(db).start_byte)?
            }
            HirNode::VariableDecl(var) => var.hover(db, var.get_name_span(db).start_byte)?,
            HirNode::StructElement(e) => e.hover(db, e.get_name_span(db).start_byte)?,
            _ => return None,
        };
        hover_markup(hover.contents)
    }), @r"
    ```iecst
    TYPE Pair: STRUCT 
        a: BOOL,
        b: LREAL

    ```

    ---
    size = 16

    ```iecst
    a: BOOL
    ```

    ---
    size = 1, offset = 0

    ```iecst
    b: LREAL
    ```

    ---
    size = 8, offset = 8

    ```iecst
    FUNCTION_BLOCK Motor
    ```

    ---
    size = 48

    ```iecst
    (INPUT) speed: INT
    ```

    ---
    size = 2, offset = 0

    ```iecst
    (IN_OUT) shared: Pair
    ```

    ---
    size = 4, offset = 4

    ```iecst
    (VAR) log: ARRAY [0..9] OF DINT
    ```

    ---
    size = 40, offset = 8

    ```iecst
    FUNCTION Sum: DINT
    ```

    ```iecst
    (INPUT) values: ARRAY [*] OF DINT
    ```

    ```iecst
    (VAR) name: STRING
    ```

    ---
    size = 14

    ```iecst
    PROGRAM Main
    ```

    ---
    size = 48

    ```iecst
    (VAR) m: Motor
    ```

    ---
    size = 48, offset = 0
    ");
}

/// A cycle of aliases has no size, and hover says the declaration without
/// one. Asked for the size, the layout went round the cycle until the
/// stack ran out, and the language server with it.
#[rstest]
pub fn hover_on_a_cyclic_alias(mut with_db: RootDatabase) {
    let source = r#"
TYPE A : A; END_TYPE
TYPE B : C; C : B; END_TYPE
TYPE Holder : STRUCT a : A; n : INT; END_STRUCT; END_TYPE

PROGRAM Main
VAR a : A; b : B; h : Holder; END_VAR
END_PROGRAM
"#;
    assert_snapshot!(collect_hovers(&mut with_db, source, |db, node| {
        let hover = match node {
            HirNode::PouDecl(pou) => pou.hover(db, pou.get_name_span(db).start_byte)?,
            HirNode::Program(program) => {
                program.hover(db, program.get_name_span(db).start_byte)?
            }
            HirNode::VariableDecl(var) => var.hover(db, var.get_name_span(db).start_byte)?,
            HirNode::StructElement(e) => e.hover(db, e.get_name_span(db).start_byte)?,
            _ => return None,
        };
        hover_markup(hover.contents)
    }), @r"
    ```iecst
    TYPE A: A: A
    ```

    ```iecst
    TYPE B: C: B
    ```

    ```iecst
    TYPE C: B: C
    ```

    ```iecst
    TYPE Holder: STRUCT 
        a: A,
        n: INT

    ```

    ```iecst
    a: A
    ```

    ```iecst
    n: INT
    ```

    ---
    size = 2

    ```iecst
    PROGRAM Main
    ```

    ```iecst
    (VAR) a: A
    ```

    ```iecst
    (VAR) b: B
    ```

    ```iecst
    (VAR) h: Holder
    ```
    ");
}

/// An overloaded FUNCTION is documented once, above its first declaration:
/// an overload with no comment of its own shows that one, on its
/// declaration and where it is called. One with its own shows its own.
#[rstest]
fn an_overload_shows_the_comment_at_the_top(mut with_db: RootDatabase) {
    let source = r#"
(* Doubles a number. *)
FUNCTION Twice : INT
VAR_INPUT n : INT; END_VAR
    Twice := n * 2;
END_FUNCTION

FUNCTION Twice : REAL
VAR_INPUT n : REAL; END_VAR
    Twice := n * 2.0;
END_FUNCTION

(* Doubles a long real. *)
FUNCTION Twice : LREAL
VAR_INPUT n : LREAL; END_VAR
    Twice := n * 2.0;
END_FUNCTION

FUNCTION Run : REAL
VAR x : REAL; END_VAR
    Run := Twice(n := x);
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let hover_at = |offset: usize| {
        let node = ide_proto::walk::descendant_at(&with_db, file, offset).unwrap();
        hover_markup(node.hover(&with_db, offset).unwrap().contents).unwrap()
    };
    let mut offsets: Vec<usize> = source
        .match_indices("FUNCTION Twice")
        .map(|(at, _)| at + "FUNCTION ".len())
        .collect();
    offsets.push(source.find("Twice(n := x)").unwrap());
    let hovers: Vec<String> = offsets.into_iter().map(hover_at).collect();
    assert_snapshot!(hovers.join("\n\n"), @r"
    ```iecst
    FUNCTION Twice: INT
    ```

    ---
    Doubles a number.

    ```iecst
    FUNCTION Twice: REAL
    ```

    ---
    Doubles a number.

    ```iecst
    FUNCTION Twice: LREAL
    ```

    ---
    Doubles a long real.

    ```iecst
    FUNCTION Twice: REAL
    ```

    ---
    Doubles a number.
    ");
}

/// Each step of a VAR_CONFIG path that goes on into a STRUCT shows what it names.
#[rstest]
#[case::the_variable("e.fuel", "e: Engine")]
#[case::the_field("fuel : INT := 2", "fuel: INT")]
pub fn hover_in_a_var_config_path_into_a_struct(
    mut with_db: RootDatabase,
    #[case] at: &str,
    #[case] shown: &str,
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
    let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
    let hover = node.hover(&with_db, offset).expect("a hover");
    let markup = hover_markup(hover.contents).unwrap();
    assert!(markup.contains(shown), "{markup}");
}

/// A namespace's constant shows as the item it is, where it is declared and
/// wherever it is named: its namespace, `VAR_CONSTANT`, its type and its
/// value as written, and what that value comes to when it is written as an
/// expression or in another base. A part of it shows the part.
#[rstest]
pub fn hover_on_a_namespace_constant(mut with_db: RootDatabase) {
    let source = r#"
TYPE Point : STRUCT x : INT; y : INT; END_STRUCT; END_TYPE

VAR_CONSTANT
    ROWS : INT := 10;
    ORIGIN : Point := (x := 1,
                       y := 2);
    FLAGS : WORD := 16#0008;
END_VAR

NAMESPACE Limits
    VAR_CONSTANT
        HIGH : INT := ROWS * 2;
    END_VAR
END_NAMESPACE

TYPE Row : ARRAY[0..ROWS] OF INT; END_TYPE

FUNCTION Uses : INT
VAR
    b : BOOL;
END_VAR
    b := FLAGS.%X3;
    Uses := Limits.HIGH + ORIGIN.y;
END_FUNCTION

FUNCTION Imported : INT
USING Limits;
    Imported := HIGH;
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);

    let hovered: Vec<String> = [
        ("ROWS : INT", 0),
        ("ROWS] OF", 0),
        ("HIGH : INT", 0),
        ("Limits.HIGH +", 7),
        ("HIGH;\nEND_FUNCTION", 0),
        ("FLAGS.%X3", 0),
        ("ORIGIN.y", 0),
        ("ORIGIN.y", 7),
    ]
    .iter()
    .map(|(needle, delta)| {
        let offset = source.find(needle).expect("the needle") + delta;
        let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
        let text = node
            .hover(&with_db, offset)
            .and_then(|h| hover_markup(h.contents))
            .expect("hover text");
        format!("{needle:?}+{delta} -> {}", text.replace('\n', " ").trim())
    })
    .collect();

    assert_snapshot!(hovered.join("\n"), @r#"
    "ROWS : INT"+0 -> ```iecst VAR_CONSTANT ROWS: INT := 10 ```  --- size = 2
    "ROWS] OF"+0 -> ```iecst VAR_CONSTANT ROWS: INT := 10 ```  --- size = 2
    "HIGH : INT"+0 -> ```iecst Limits VAR_CONSTANT HIGH: INT := ROWS * 2 ```  --- value = 20, size = 2
    "Limits.HIGH +"+7 -> ```iecst Limits VAR_CONSTANT HIGH: INT := ROWS * 2 ```  --- value = 20, size = 2
    "HIGH;\nEND_FUNCTION"+0 -> ```iecst Limits VAR_CONSTANT HIGH: INT := ROWS * 2 ```  --- value = 20, size = 2
    "FLAGS.%X3"+0 -> ```iecst VAR_CONSTANT FLAGS: WORD := 16#0008 ```  --- value = 8, size = 2
    "ORIGIN.y"+0 -> ```iecst VAR_CONSTANT ORIGIN: Point := (x := 1, y := 2) ```  --- size = 4
    "ORIGIN.y"+7 -> ```iecst y: INT ```  --- size = 2, offset = 2
    "#);
}

/// A POU's `VAR CONSTANT`, a configuration's `VAR_GLOBAL CONSTANT` and a
/// `VAR_EXTERNAL CONSTANT` show their value as a namespace's constant does:
/// as written, then what it comes to when that is not the same. A
/// `VAR_EXTERNAL`'s value is its global's.
#[rstest]
pub fn hover_on_a_constant_of_each_kind(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Buffer
VAR CONSTANT
    SIZE : INT := 2 * 8;
    NAME : STRING := 'buffer';
END_VAR
VAR
    cells : ARRAY[1..SIZE] OF INT;
END_VAR
END_FUNCTION_BLOCK

PROGRAM P
VAR_EXTERNAL CONSTANT
    LIMIT : DINT;
END_VAR
VAR
    n : DINT;
END_VAR
    n := LIMIT;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL CONSTANT
    LIMIT : DINT := 16#10;
END_VAR
    RESOURCE R ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH T : P;
    END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);

    let hovered: Vec<String> = [
        "SIZE : INT",
        "SIZE] OF",
        "NAME : STRING",
        "LIMIT : DINT;\nEND_VAR\nVAR",
        "LIMIT;\nEND_PROGRAM",
        "LIMIT : DINT := 16#10",
    ]
    .iter()
    .map(|needle| {
        let offset = source.find(needle).expect("the needle");
        let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
        let text = node
            .hover(&with_db, offset)
            .and_then(|h| hover_markup(h.contents))
            .expect("hover text");
        format!("{needle:?} -> {}", text.replace('\n', " ").trim())
    })
    .collect();

    assert_snapshot!(hovered.join("\n"), @r#"
    "SIZE : INT" -> ```iecst (VAR CONSTANT) SIZE: INT := 2 * 8 ```  --- value = 16, size = 2, offset = 0
    "SIZE] OF" -> ```iecst (VAR CONSTANT) SIZE: INT := 2 * 8 ```  --- value = 16, size = 2, offset = 0
    "NAME : STRING" -> ```iecst (VAR CONSTANT) NAME: STRING := 'buffer' ```  --- size = 84, offset = 4
    "LIMIT : DINT;\nEND_VAR\nVAR" -> ```iecst (EXTERNAL CONSTANT) LIMIT: DINT := 16#10 ```  --- value = 16, size = 4
    "LIMIT;\nEND_PROGRAM" -> ```iecst (EXTERNAL CONSTANT) LIMIT: DINT := 16#10 ```  --- value = 16, size = 4
    "LIMIT : DINT := 16#10" -> ```iecst (GLOBAL CONSTANT) LIMIT: DINT := 16#10 ```  --- value = 16, size = 4
    "#);
}

/// A positional argument written as a name is that name: hovering `level` in
/// `Twice(level)` shows the variable passed, not the input of `Twice` the
/// argument binds. A binding's name, `value` in `value := level`, still
/// shows its input.
#[rstest]
fn hover_on_a_positional_argument_shows_what_it_names(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION Twice : DINT
VAR_INPUT value : DINT; END_VAR
    Twice := value * 2;
END_FUNCTION

FUNCTION Caller : DINT
VAR level : DINT; END_VAR
    Caller := Twice(level) + Twice(value := level);
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    let hovered: Vec<String> = [("Twice(level)", "Twice(".len()), ("value := level", 0)]
        .iter()
        .map(|(marker, inside)| {
            let offset = source.find(marker).expect("the marker") + inside;
            let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
            let text = node
                .hover(&with_db, offset)
                .and_then(|h| hover_markup(h.contents))
                .expect("hover text");
            format!("{marker:?} +{inside} -> {}", text.replace('\n', " ").trim())
        })
        .collect();

    assert_snapshot!(hovered.join("\n"), @r#"
    "Twice(level)" +6 -> ```iecst (VAR) level: DINT ```  --- size = 4
    "value := level" +0 -> ```iecst (INPUT) value: DINT ```  --- size = 4
    "#);
}

/// A field a partial access ends a path on shows its own declaration: the
/// access types the end of the path as its slice, and the hover showed
/// `BOOL` alone.
#[rstest]
fn hover_on_a_field_under_a_partial_access(mut with_db: RootDatabase) {
    use crate::tests::lsp::SLICED;
    let file = add_source(&mut with_db, SLICED);
    let hovered: Vec<String> = ["flags.%X1", "out.%X2"]
        .iter()
        .map(|at| {
            let offset = SLICED.find(at).expect(at);
            let node = ide_proto::walk::descendant_at(&with_db, file, offset).expect("a node");
            let text = node
                .hover(&with_db, offset)
                .and_then(|h| hover_markup(h.contents))
                .expect("hover text");
            format!("{at:?} -> {}", text.replace('\n', " ").trim())
        })
        .collect();
    assert_snapshot!(hovered.join("\n"), @r#"
    "flags.%X1" -> ```iecst flags: Bits ```  --- size = 2, offset = 0
    "out.%X2" -> ```iecst (OUTPUT) out: Bits ```  --- size = 2, offset = 0
    "#);
}
