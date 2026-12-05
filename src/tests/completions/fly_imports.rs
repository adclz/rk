// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::RootDatabase;
use hir::HirNodeInfo;
use ide_proto::{
    handlers::{
        CompletionHandler, CompletionRequest,
        completions_utils::{CompletionCtx, QueryMode},
    },
    walk::completion_descendant_at,
};
use rstest::rstest;

use crate::tests::utils::{add_library_sources, add_source, find_pou_with_name, with_db};

#[rstest]
pub fn using_for_item_not_in_scope(mut with_db: RootDatabase) {
    let source = r#"NAMESPACE ns
	FUNCTION fn1

	END_FUNCTION
END_NAMESPACE

FUNCTION fn2

END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);
    let pou = find_pou_with_name(&with_db, file, "fn2").unwrap();

    let mut ctx = CompletionCtx::new(70, QueryMode::Body);
    ctx.scope_completion(pou.get_scope_id(&with_db), "", &with_db);
    let completions = ctx.take_items();

    assert_eq!(completions.len(), 3); // fn1, fn2, and ns namespace
    assert!(format!("{completions:?}").contains("fn1"));
    assert!(format!("{completions:?}").contains("fn2"));

    // fn1 should have an additional namespace prefix (check for the escaped newline in debug output)
    assert!(format!("{completions:?}").contains(r#""USING ns;\n\n""#));
}

/// A library's top level is imported by default: its FUNCTION completes
/// with no `USING`. A namespace of the library completes with the
/// namespace's full path, the library's name first.
#[rstest]
pub fn a_librarys_names_complete_under_its_root(mut with_db: RootDatabase) {
    add_library_sources(
        &mut with_db,
        &["FUNCTION Seven : INT\n    Seven := 7;\nEND_FUNCTION\n\
           NAMESPACE Motion\n    FUNCTION Twice : INT\n        Twice := 2;\n    END_FUNCTION\nEND_NAMESPACE\n"],
    );
    let source = "FUNCTION fn2\n\nEND_FUNCTION\n";
    let file = add_source(&mut with_db, source);
    let pou = find_pou_with_name(&with_db, file, "fn2").unwrap();

    let mut ctx = CompletionCtx::new(13, QueryMode::Body);
    ctx.scope_completion(pou.get_scope_id(&with_db), "", &with_db);
    let shown = format!("{:?}", ctx.take_items());

    assert!(shown.contains("Seven"), "{shown}");
    assert!(!shown.contains("USING Std;"), "{shown}");
    assert!(shown.contains("Twice"), "{shown}");
    assert!(shown.contains(r#""USING Std.Motion;\n\n""#), "{shown}");
}

/// A library's code sees its own declarations and the standard library's:
/// completing in it offers nothing of the program, neither a namespace nor
/// a POU, as a name or as an import. The program's code is offered both
/// its own and the library's.
#[rstest]
pub fn a_librarys_code_is_offered_nothing_of_the_program(mut with_db: RootDatabase) {
    use db::WorkspaceDataBase;
    add_library_sources(&mut with_db, &["FUNCTION Own : INT\n\nEND_FUNCTION\n"]);
    let program = add_source(
        &mut with_db,
        "NAMESPACE Plant\n    FUNCTION Secret : INT\n        Secret := 1;\n    END_FUNCTION\nEND_NAMESPACE\n\
         FUNCTION Run : INT\n\nEND_FUNCTION\n",
    );
    let library = with_db
        .get_library_file(&auto_lsp::lsp_types::Url::parse("file:///lib0.st").unwrap())
        .unwrap();
    let offered = |file, pou: &str, at: usize| {
        let pou = find_pou_with_name(&with_db, file, pou).unwrap();
        let mut ctx = CompletionCtx::new(at, QueryMode::Body);
        ctx.scope_completion(pou.get_scope_id(&with_db), "", &with_db);
        format!("{:?}", ctx.take_items())
    };

    let in_library = offered(library, "Own", 19);
    assert!(in_library.contains("Own"), "{in_library}");
    for program_s in ["Secret", "Plant", "Run"] {
        assert!(!in_library.contains(program_s), "{program_s}: {in_library}");
    }

    let in_program = offered(program, "Run", 113);
    for name in ["Secret", "Plant", "Run", "Own"] {
        assert!(in_program.contains(name), "{name}: {in_program}");
    }
}

#[rstest]
pub fn using_already_in_scope(mut with_db: RootDatabase) {
    let source = r#"USING ns;
NAMESPACE ns
	FUNCTION fn1

	END_FUNCTION
END_NAMESPACE

FUNCTION fn2

END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);
    let pou = find_pou_with_name(&with_db, file, "fn2").unwrap();

    let mut ctx = CompletionCtx::new(80, QueryMode::Body);
    ctx.scope_completion(pou.get_scope_id(&with_db), "", &with_db);
    let completions = ctx.take_items();

    assert_eq!(completions.len(), 3); // fn1, fn2, and ns namespace
    assert!(format!("{completions:?}").contains("fn1"));
    assert!(format!("{completions:?}").contains("fn2"));

    // fn1 should *not* have an additional namespace prefix
    assert!(!format!("{completions:?}").contains("USING ns;\n"));
}

#[rstest]
pub fn deduplicate_using_with_multiple_candidates(mut with_db: RootDatabase) {
    let source = r#"USING ns;
NAMESPACE ns
	FUNCTION fn1

	END_FUNCTION

    FUNCTION fn1 // there should only be one USING ns;

	END_FUNCTION
END_NAMESPACE

FUNCTION_BLOCK fb2

END_FUNCTION_BLOCK
"#;

    let file = add_source(&mut with_db, source);
    let pou = find_pou_with_name(&with_db, file, "fb2").unwrap();

    let mut ctx = CompletionCtx::new(147, QueryMode::Body);
    ctx.scope_completion(pou.get_scope_id(&with_db), "", &with_db);
    let completions = ctx.take_items();

    assert_eq!(completions.len(), 2); // fn1 and ns namespace
    assert!(format!("{completions:?}").contains("fn1"));

    // fn1 should *not* have an additional namespace prefix
    assert!(!format!("{completions:?}").contains("USING ns;\n"));
}

/// A `{test}` FUNCTION is what the runner calls, and nothing names it, a
/// test included (E1007): completion offers it nowhere, to production code
/// or to another test, by its name or after its namespace's. The plain
/// function beside it is offered to both, and so is a `{test}` E1503
/// refuses, which is no test.
#[rstest]
pub fn no_test_is_offered(mut with_db: RootDatabase) {
    let source = r#"NAMESPACE ns
	{test}
	FUNCTION test_it
	END_FUNCTION

	FUNCTION helper
	END_FUNCTION
END_NAMESPACE

FUNCTION production
END_FUNCTION

{test}
FUNCTION test_other
END_FUNCTION

{test}
{extern 'host' 'probe'}
FUNCTION probe : INT
END_FUNCTION
"#;
    let typing = r#"
{test}
FUNCTION test_typing
VAR
    x : INT;
END_VAR
    x := ns.
END_FUNCTION
"#;

    let file = add_source(&mut with_db, source);
    for caller in ["production", "test_other"] {
        let pou = find_pou_with_name(&with_db, file, caller).unwrap();
        let mut ctx = CompletionCtx::new(0, QueryMode::Body);
        ctx.scope_completion(pou.get_scope_id(&with_db), "", &with_db);
        let offered = format!("{:?}", ctx.take_items());
        assert!(
            offered.contains("helper"),
            "the plain function is offered to {caller}: {offered}"
        );
        assert!(
            offered.contains("probe"),
            "the refused test is offered to {caller}: {offered}"
        );
        assert!(
            !offered.contains("test_"),
            "no test is offered to {caller}: {offered}"
        );
    }

    let file = add_source(&mut with_db, typing);
    let offset = typing.find("ns.").unwrap() + "ns.".len();
    let (node, node_key, is_last_before) =
        completion_descendant_at(&with_db, file, offset).unwrap();
    let req = CompletionRequest {
        offset,
        trigger_character: Some(".".into()),
        query: "".into(),
        node_index_pos: Some(node_key),
        is_last_before,
    };
    let offered = format!("{:?}", node.completion(&with_db, &req).unwrap());
    assert!(offered.contains("helper"), "{offered}");
    assert!(!offered.contains("test_it"), "{offered}");
}
