// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use auto_lsp::core::document_symbols_builder::DocumentSymbolsBuilder;
use auto_lsp::default::db::file::File;
use auto_lsp::lsp_types::{
    InlineValue, InlineValueContext, InlineValueParams, Position, Range, TextDocumentIdentifier,
    WorkDoneProgressParams,
};
use db::{RootDatabase, WorkspaceDataBase};
use debug_format::{DebugInfo, VarValue};
use hir::hir_def::semantic_index::semantic_index;
use ide_proto::handlers::{DocumentSymbolsHandler, inline_value::inline_values};
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::codegen::{TestPlc, compile_to_mir_and_wasm};
use crate::tests::utils::{add_source, with_db};

/// The values the server offers for the whole of `file`, stopped at the
/// start of `stopped_line`.
fn offered(db: &RootDatabase, file: File, stopped_line: u32) -> Vec<InlineValue> {
    let whole = Range::new(Position::new(0, 0), Position::new(9999, 0));
    let params = InlineValueParams {
        work_done_progress_params: WorkDoneProgressParams::default(),
        text_document: TextDocumentIdentifier {
            uri: file.url(db).clone(),
        },
        range: whole,
        context: InlineValueContext {
            frame_id: 0,
            stopped_location: Range::new(
                Position::new(stopped_line, 0),
                Position::new(stopped_line, 0),
            ),
        },
    };
    inline_values(db, file, &params)
}

/// What a value is read by: a lookup's name, or an expression.
fn read_by(value: &InlineValue) -> &str {
    match value {
        InlineValue::VariableLookup(lookup) => {
            assert!(!lookup.case_sensitive_lookup, "IEC folds case");
            lookup.variable_name.as_deref().expect("a name")
        }
        InlineValue::EvaluatableExpression(chain) => {
            chain.expression.as_deref().expect("an expression")
        }
        InlineValue::Text(text) => panic!("no value is a text: {text:?}"),
    }
}

/// One line per value: where it is, `line:from-to`, whether it is a lookup,
/// a name alone, or an expression, a chain or an address, and what it is
/// read by.
fn rendered(values: &[InlineValue]) -> String {
    let out: Vec<String> = values
        .iter()
        .map(|value| {
            let (range, kind) = match value {
                InlineValue::VariableLookup(lookup) => (lookup.range, "lookup"),
                InlineValue::EvaluatableExpression(chain) => (chain.range, "expression"),
                InlineValue::Text(text) => (text.range, "text"),
            };
            assert_eq!(range.start.line, range.end.line, "one line: {value:?}");
            format!(
                "{}:{}-{} {kind} {}",
                range.start.line,
                range.start.character,
                range.end.character,
                read_by(value)
            )
        })
        .collect();
    match out.is_empty() {
        true => "<none>".to_string(),
        false => out.join("\n"),
    }
}

/// The values offered in `source`, stopped at the start of `stopped_line`,
/// [`rendered`].
fn shown(db: &mut RootDatabase, source: &str, stopped_line: u32) -> String {
    let file = add_source(db, source);
    rendered(&offered(db, file, stopped_line))
}

/// The names `method` of `block` declares, as the outline of `file` lists
/// them: what an editor reads in the METHOD's frame alone.
fn declared_by(db: &RootDatabase, file: File, block: &str, method: &str) -> Vec<String> {
    let mut builder = DocumentSymbolsBuilder::default();
    for pou in semantic_index(db, file).global_pous.iter() {
        pou.document_symbols(db, &mut builder);
    }
    let children = |symbols: Vec<auto_lsp::lsp_types::DocumentSymbol>, name: &str| {
        symbols
            .into_iter()
            .find(|symbol| symbol.name == name)
            .unwrap_or_else(|| panic!("{name} is in the outline"))
            .children
            .unwrap_or_default()
    };
    let block = children(builder.finalize(), block);
    children(block, method)
        .into_iter()
        .map(|symbol| symbol.name)
        .collect()
}

const SOURCE: &str = r#"
FUNCTION_BLOCK Gear
VAR_INPUT ratio : INT; END_VAR
VAR_OUTPUT out : INT; END_VAR
    out := ratio;
END_FUNCTION_BLOCK

PROGRAM Main
VAR
    n : INT;
    total : INT;
    g : Gear;
END_VAR
    n := 1;
    g(ratio := n);
    total := total + n;
END_PROGRAM"#;

/// Declarations and names, up to where execution stopped: a value shown
/// below the stopped line is last scan's. Only Main's: Gear's names are
/// another block's, which an editor would read in Main's instance. The
/// instance `g` holds many values, which its members show.
#[rstest]
fn values_stop_where_execution_did(mut with_db: RootDatabase) {
    assert_snapshot!(shown(&mut with_db, SOURCE, 14), @r"
    9:4-5 lookup n
    10:4-9 lookup total
    13:4-5 lookup n
    14:15-16 lookup n
    ");
}

/// Stopping earlier shows less, and nothing after the stop.
#[rstest]
fn nothing_past_the_stop(mut with_db: RootDatabase) {
    assert_snapshot!(shown(&mut with_db, SOURCE, 9), @"9:4-5 lookup n");
}

/// Stopped in Gear, Gear's names show and Main's do not; stopped outside
/// any POU, none do.
#[rstest]
fn only_the_code_the_stop_is_in(mut with_db: RootDatabase) {
    assert_snapshot!(shown(&mut with_db, SOURCE, 4), @r"
    2:10-15 lookup ratio
    3:11-14 lookup out
    4:4-7 lookup out
    4:11-16 lookup ratio
    ");
    let mut db = RootDatabase::default();
    assert_snapshot!(shown(&mut db, SOURCE, 6), @"<none>");
}

/// A METHOD is a frame of its own: stopped in it, its names show and its
/// block's do not; stopped in the block's body, the block's show and its
/// METHODs' do not, their variables being in no frame there. Shown, the
/// METHOD's `count` would read the member of that name. In the METHOD,
/// `count` is its own, a lookup, and `THIS.count` the member.
#[rstest]
fn a_method_is_a_frame_of_its_own(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Counter
VAR
    count : INT;
END_VAR
METHOD Bump
VAR_INPUT amount : INT; END_VAR
VAR count : INT; END_VAR
    count := amount;
    THIS.count := THIS.count + count;
END_METHOD
    count := count + 1;
END_FUNCTION_BLOCK"#;
    assert_snapshot!(shown(&mut with_db, source, 9), @r"
    6:10-16 lookup amount
    7:4-9 lookup count
    8:4-9 lookup count
    8:13-19 lookup amount
    9:4-14 expression THIS.count
    9:18-28 expression THIS.count
    9:31-36 lookup count
    ");
    let mut db = RootDatabase::default();
    assert_snapshot!(shown(&mut db, source, 11), @r"
    3:4-9 lookup count
    11:4-9 lookup count
    11:13-18 lookup count
    ");
}

/// A name alone is a lookup, which a client matches by name with the
/// variables the stopped frame shows: a FUNCTION's or a METHOD's own, a
/// VAR_TEMP, a member, a global, and `w` of `w.%X3`. A chain is an
/// expression, wherever its first name lives: a client never splits a
/// lookup's name on dots, and `p.x` looked up found nothing. A METHOD's
/// input named as a member of its block is the METHOD's, and `THIS.speed`
/// the member.
#[rstest]
fn a_name_alone_is_a_lookup_and_a_chain_an_expression(mut with_db: RootDatabase) {
    let source = r#"
TYPE Point : STRUCT x : INT; END_STRUCT; END_TYPE

FUNCTION Scale : INT
VAR_INPUT k : INT; END_VAR
VAR p : Point; w : WORD; END_VAR
VAR_EXTERNAL total : INT; END_VAR
    p.x := k;
    w.%X3 := TRUE;
    Scale := p.x + total;
END_FUNCTION

FUNCTION_BLOCK Motor
VAR speed : INT; END_VAR
VAR_TEMP t : INT; END_VAR
METHOD Set
VAR_INPUT speed : INT; END_VAR
    THIS.speed := speed;
END_METHOD
    t := speed;
END_FUNCTION_BLOCK

CONFIGURATION Cfg
VAR_GLOBAL total : INT; END_VAR
END_CONFIGURATION"#;
    assert_snapshot!(shown(&mut with_db, source, 9), @r"
    4:10-11 lookup k
    5:15-16 lookup w
    6:13-18 lookup total
    7:4-7 expression p.x
    7:11-12 lookup k
    8:4-5 lookup w
    9:13-16 expression p.x
    9:19-24 lookup total
    ");
    let mut db = RootDatabase::default();
    assert_snapshot!(shown(&mut db, source, 17), @r"
    16:10-15 lookup speed
    17:4-14 expression THIS.speed
    17:18-23 lookup speed
    ");
    let mut db = RootDatabase::default();
    assert_snapshot!(shown(&mut db, source, 19), @r"
    13:4-9 lookup speed
    14:9-10 lookup t
    19:4-5 lookup t
    19:9-14 lookup speed
    ");
}

/// A chain is one value over the whole of it: `bowl.level.value` through
/// STRUCT fields, `Heater1.Out` through a block's member, each step spelled
/// as declared. A partial access shows the variable it is part of:
/// `bowl.flags.%X1` shows `bowl.flags`.
#[rstest]
fn a_chain_is_one_value(mut with_db: RootDatabase) {
    let source = r#"
TYPE Level : STRUCT value : INT; END_STRUCT; END_TYPE
TYPE Bowl : STRUCT level : Level; flags : WORD; END_STRUCT; END_TYPE

FUNCTION_BLOCK Heater
VAR_OUTPUT Out : INT; END_VAR
END_FUNCTION_BLOCK

PROGRAM Main
VAR
    bowl : Bowl;
    Heater1 : Heater;
    n : INT;
END_VAR
    n := bowl.level.value + HEATER1.OUT;
    bowl.flags.%X1 := TRUE;
END_PROGRAM"#;
    assert_snapshot!(shown(&mut with_db, source, 15), @r"
    12:4-5 lookup n
    14:4-5 lookup n
    14:9-25 expression bowl.level.value
    14:28-39 expression Heater1.Out
    15:4-14 expression bowl.flags
    ");
}

/// An index that folds is the element's, spelled as the debug information
/// spells it: `buf[LIMIT]` is `buf[3]`, and `m[2][3]` of a two-dimensional
/// `m` is `m[2, 3]`, where `rows[1][2]` of an array of arrays stays two
/// subscripts. An index that does not fold names no element before the
/// program runs: `buf[i]` shows nothing, and its `i` shows its own value.
/// An array, `rows[0]` an element of `rows` too, holds many values.
#[rstest]
fn an_index_that_folds_names_the_element(mut with_db: RootDatabase) {
    let source = r#"
TYPE Row : ARRAY[0..2] OF INT; END_TYPE

PROGRAM Main
VAR CONSTANT
    LIMIT : INT := 3;
END_VAR
VAR
    buf : ARRAY[0..9] OF INT;
    m : ARRAY[1..2, 1..3] OF INT;
    rows : ARRAY[0..1] OF Row;
    i : INT;
    n : INT;
END_VAR
    n := buf[3] + buf[LIMIT] + buf[LIMIT + 1];
    n := m[1, 2] + m[2][3] + rows[1][2];
    n := buf[i];
    rows[1] := rows[0];
END_PROGRAM"#;
    assert_snapshot!(shown(&mut with_db, source, 18), @r"
    5:4-9 lookup LIMIT
    11:4-5 lookup i
    12:4-5 lookup n
    14:4-5 lookup n
    14:9-15 expression buf[3]
    14:18-28 expression buf[3]
    14:22-27 lookup LIMIT
    14:31-45 expression buf[4]
    14:35-40 lookup LIMIT
    15:4-5 lookup n
    15:9-16 expression m[1, 2]
    15:19-26 expression m[2, 3]
    15:29-39 expression rows[1][2]
    16:4-5 lookup n
    16:13-14 lookup i
    ");
}

/// A reference is one value, and so is what it points at: `p^.x` is one
/// chain, which a debugger follows. `REF(n)` shows `n`; `REF(pt)` and `p^`
/// show nothing, `pt` being a STRUCT.
#[rstest]
fn a_dereference_is_part_of_the_chain(mut with_db: RootDatabase) {
    let source = r#"
TYPE Point : STRUCT x : INT; END_STRUCT; END_TYPE

PROGRAM Main
VAR
    pt, copy : Point;
    p : REF_TO Point;
    q : REF_TO INT;
    n : INT;
END_VAR
    p := REF(pt);
    q := REF(n);
    n := p^.x + q^;
    copy := p^;
END_PROGRAM"#;
    assert_snapshot!(shown(&mut with_db, source, 13), @r"
    6:4-5 lookup p
    7:4-5 lookup q
    8:4-5 lookup n
    10:4-5 lookup p
    11:4-5 lookup q
    11:13-14 lookup n
    12:4-5 lookup n
    12:9-13 expression p^.x
    12:16-18 expression q^
    ");
}

/// What holds many values shows none: an instance, called or named before
/// a METHOD, a STRUCT, an array. Its parts do: `g.done`.
#[rstest]
fn an_aggregate_shows_no_value(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Gear
VAR_INPUT ratio : INT; END_VAR
VAR_OUTPUT done : BOOL; END_VAR
METHOD Start
END_METHOD
END_FUNCTION_BLOCK

TYPE Pair : STRUCT a : INT; END_STRUCT; END_TYPE

PROGRAM Main
VAR
    g : Gear;
    pair, other : Pair;
    buf, copy : ARRAY[0..1] OF INT;
    n : INT;
    flag : BOOL;
END_VAR
    g(ratio := n);
    g.Start();
    other := pair;
    copy := buf;
    flag := g.done;
END_PROGRAM"#;
    assert_snapshot!(shown(&mut with_db, source, 22), @r"
    15:4-5 lookup n
    16:4-8 lookup flag
    18:15-16 lookup n
    22:4-8 lookup flag
    22:12-18 expression g.done
    ");
}

/// A namespace's constant has no cell: its value is folded where it is
/// read, and the hover shows it.
#[rstest]
fn a_namespace_constant_shows_no_value(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE Plant
VAR_CONSTANT
    LIMIT : INT := 5;
END_VAR
END_NAMESPACE

PROGRAM Main
VAR
    n : INT;
END_VAR
    n := Plant.LIMIT;
END_PROGRAM"#;
    assert_snapshot!(shown(&mut with_db, source, 11), @r"
    9:4-5 lookup n
    11:4-5 lookup n
    ");
}

/// An instance's path, a `.` and the text of a value, a lookup's name as an
/// expression's, are the path the debug information reads it by: an editor
/// watching the running program shows each value with no parser of its
/// own. Each one offered in Main is read back from `Run`, its instance, the
/// global `total` it declares `VAR_EXTERNAL` included, which `Run.total`
/// reads (`a_var_external_is_read_through_the_instance`); an element is
/// spelled as `debug_format::element_path` spells it. A leading `THIS.` is
/// read otherwise: it is the instance's path (`this_is_the_instance_s_path`).
#[rstest]
fn the_instance_and_the_expression_are_the_debug_path(mut with_db: RootDatabase) {
    let source = r#"
TYPE Level : STRUCT value : INT; END_STRUCT; END_TYPE
TYPE Bowl : STRUCT level : Level; END_STRUCT; END_TYPE
TYPE Row : ARRAY[0..2] OF INT; END_TYPE

FUNCTION_BLOCK Heater
VAR_INPUT In : INT; END_VAR
VAR_OUTPUT Out : INT; END_VAR
    Out := In * 2;
END_FUNCTION_BLOCK

PROGRAM Main
VAR
    bowl : Bowl;
    heater : Heater;
    m : ARRAY[1..2, 1..3] OF INT;
    rows : ARRAY[0..1] OF Row;
    buf : ARRAY[0..9] OF INT;
    n : INT;
END_VAR
VAR_EXTERNAL total : INT; END_VAR
    bowl.level.value := 7;
    heater(In := 21);
    m[2][3] := 23;
    rows[1][2] := 12;
    buf[4] := 4;
    n := bowl.level.value + HEATER.OUT + m[2][3] + rows[1][2] + buf[3 + 1];
    total := n + 1;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL total : INT; END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : Main;
    END_RESOURCE
END_CONFIGURATION"#;
    let (_mir, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let mut plc = TestPlc::load(&wasm).expect("load");
    plc.run(1).expect("scan");
    let info = DebugInfo::from_wasm(&wasm);

    let &[file] = with_db.get_files() else {
        panic!("the program is the one file");
    };
    let values = offered(&with_db, file, 28);
    let read: Vec<(String, Option<VarValue>)> = values
        .iter()
        .map(|value| {
            let path = format!("Run.{}", read_by(value));
            let value = plc.read_var(&info, &path);
            (path, value)
        })
        .collect();
    for (path, value) in &read {
        assert!(value.is_some(), "{path} reads nothing");
    }
    let read = |path: &str| {
        read.iter()
            .find(|(offered, _)| offered == path)
            .unwrap_or_else(|| panic!("{path} is offered: {read:?}"))
            .1
            .clone()
    };
    // Spelled as the debug information spells the element, `[2, 3]`.
    let element = debug_format::element_path("m", 5, &[(1, 2), (1, 3)]);
    assert_eq!(read(&format!("Run.{element}")), Some(VarValue::I16(23)));
    assert_eq!(read("Run.bowl.level.value"), Some(VarValue::I16(7)));
    assert_eq!(read("Run.heater.Out"), Some(VarValue::I16(42)));
    assert_eq!(read("Run.rows[1][2]"), Some(VarValue::I16(12)));
    assert_eq!(read("Run.buf[4]"), Some(VarValue::I16(4)));
    assert_eq!(read("Run.n"), Some(VarValue::I16(88)));
    assert_eq!(read("Run.total"), Some(VarValue::I16(89)));
}

/// `THIS.` stands for the instance the code runs on, which the debug
/// information has no name for: an editor puts the instance's path in its
/// place. Stopped on a METHOD's last line, as an editor asks for each
/// METHOD of a block it shows: `THIS.count` is read as `Run.counter.count`,
/// a member named alone as in the block's body. The METHOD's own `amount`
/// is in its frame alone, which an editor tells by the METHOD's children in
/// the outline, and leaves out.
#[rstest]
fn this_is_the_instance_s_path(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Counter
VAR
    count : INT;
    last : INT;
END_VAR
METHOD Bump
VAR_INPUT amount : INT; END_VAR
    THIS.count := THIS.count + amount;
    last := amount;
END_METHOD
END_FUNCTION_BLOCK

PROGRAM Main
VAR
    counter : Counter;
END_VAR
    counter.Bump(amount := 5);
END_PROGRAM

CONFIGURATION Cfg
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : Main;
    END_RESOURCE
END_CONFIGURATION"#;
    let (_mir, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let mut plc = TestPlc::load(&wasm).expect("load");
    plc.run(1).expect("scan");
    let info = DebugInfo::from_wasm(&wasm);

    let &[file] = with_db.get_files() else {
        panic!("the program is the one file");
    };
    let own = declared_by(&with_db, file, "Counter", "Bump");
    assert_eq!(own, ["amount"]);
    let instance = "Run.counter";
    let values = offered(&with_db, file, 10);
    let read: Vec<(String, Option<VarValue>)> = values
        .iter()
        .map(read_by)
        .filter(|text| {
            let first = text.split(['.', '[', '^']).next().expect("a name");
            !own.iter().any(|name| name.eq_ignore_ascii_case(first))
        })
        .map(|text| {
            let path = match text.strip_prefix("THIS.") {
                Some(member) => format!("{instance}.{member}"),
                None => format!("{instance}.{text}"),
            };
            (text.to_string(), plc.read_var(&info, &path))
        })
        .collect();
    assert_eq!(
        read,
        [
            ("THIS.count".to_string(), Some(VarValue::I16(5))),
            ("THIS.count".to_string(), Some(VarValue::I16(5))),
            ("last".to_string(), Some(VarValue::I16(5))),
        ]
    );
    // Kept as written, it names nothing.
    assert_eq!(plc.read_var(&info, "Run.counter.THIS.count"), None);
}

/// A `VAR_EXTERNAL` is read through the instance, as a member is: in Main,
/// run as `Run`, `total` is `Run.total`, and in a block, `Run.counter.total`,
/// each the global `total`, which is also its own path. An element of an
/// array of blocks reads it too, one with a container of its own as one
/// without: the type an array's element has names it. A PROGRAM's located
/// variable is read in the instance as well.
#[rstest]
fn a_var_external_is_read_through_the_instance(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Counter
VAR_EXTERNAL total : INT; END_VAR
    total := total + 1;
END_FUNCTION_BLOCK

PROGRAM Main
VAR_EXTERNAL total : INT; END_VAR
VAR lamp AT %QX0.0 : BOOL; counter : Counter; counters : ARRAY[1..2] OF Counter; END_VAR
    total := 4;
    counter();
    counters[2]();
    lamp := TRUE;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL total : INT; END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : Main;
    END_RESOURCE
END_CONFIGURATION"#;
    let (_mir, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let mut plc = TestPlc::load(&wasm).expect("load");
    plc.run(1).expect("scan");
    let info = DebugInfo::from_wasm(&wasm);

    let &[file] = with_db.get_files() else {
        panic!("the program is the one file");
    };
    let read = |instance: &str, stop: u32| -> Vec<(String, Option<VarValue>)> {
        offered(&with_db, file, stop)
            .iter()
            .map(|value| {
                let path = format!("{instance}.{}", read_by(value));
                let value = plc.read_var(&info, &path);
                (path, value)
            })
            .collect()
    };
    let six = Some(VarValue::I16(6));
    let total = |path: &str| (path.to_string(), six.clone());
    assert_eq!(
        read("Run", 13),
        [
            total("Run.total"),
            ("Run.lamp".to_string(), Some(VarValue::Bool(true))),
            total("Run.total"),
            ("Run.lamp".to_string(), Some(VarValue::Bool(true))),
        ]
    );
    assert_eq!(
        read("Run.counter", 4),
        [
            total("Run.counter.total"),
            total("Run.counter.total"),
            total("Run.counter.total"),
        ]
    );
    let first = debug_format::element_path("Run.counters", 0, &[(1, 2)]);
    for path in ["total", "Run.counters[2].total", &format!("{first}.total")] {
        assert_eq!(plc.read_var(&info, path), six, "{path}");
    }
}

/// A global the code uses by its bare name, with no `VAR_EXTERNAL` for it
/// (L0118), is read through the instance as a `VAR_EXTERNAL` is: in Main,
/// run as `Run`, `limit` is `Run.limit`, and in a block's body and its
/// METHOD, `Run.gauge.limit`, each the global `limit`.
#[rstest]
fn a_global_used_by_its_bare_name_is_read_through_the_instance(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Gauge
VAR level : INT; END_VAR
METHOD Fill
    level := limit;
END_METHOD
    level := level + limit;
END_FUNCTION_BLOCK

PROGRAM Main
VAR gauge : Gauge; n : INT; END_VAR
    gauge.Fill();
    gauge();
    n := limit;
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL limit : INT := 7; END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : Main;
    END_RESOURCE
END_CONFIGURATION"#;
    let (_mir, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let mut plc = TestPlc::load(&wasm).expect("load");
    plc.run(1).expect("scan");
    let info = DebugInfo::from_wasm(&wasm);

    let &[file] = with_db.get_files() else {
        panic!("the program is the one file");
    };
    let read = |instance: &str, stop: u32| -> Vec<(String, Option<VarValue>)> {
        offered(&with_db, file, stop)
            .iter()
            .map(|value| {
                let path = format!("{instance}.{}", read_by(value));
                let value = plc.read_var(&info, &path);
                (path, value)
            })
            .collect()
    };
    let value = |path: &str, value: i16| (path.to_string(), Some(VarValue::I16(value)));
    assert_eq!(
        read("Run.gauge", 5),
        [value("Run.gauge.level", 14), value("Run.gauge.limit", 7)]
    );
    assert_eq!(
        read("Run.gauge", 7),
        [
            value("Run.gauge.level", 14),
            value("Run.gauge.level", 14),
            value("Run.gauge.level", 14),
            value("Run.gauge.limit", 7),
        ]
    );
    assert_eq!(
        read("Run", 14),
        [value("Run.n", 7), value("Run.n", 7), value("Run.limit", 7)]
    );
}

/// An address the code writes is an expression, spelled as the located map
/// and the debug information spell it, upper-cased and with a bit's size
/// letter written in: `%i0.1` is `%IX0.1`. It is its own path, which no
/// instance holds.
#[rstest]
fn an_address_is_read_by_its_own_spelling(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM Main
VAR b : BOOL; w : WORD; END_VAR
    b := %i0.1;
    %QX0.2 := NOT b;
    %MW4 := 7;
    w := %mw4;
END_PROGRAM

CONFIGURATION Cfg
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM Run WITH T : Main;
    END_RESOURCE
END_CONFIGURATION"#;
    let (_mir, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let mut plc = TestPlc::load(&wasm).expect("load");
    plc.run(1).expect("scan");
    let info = DebugInfo::from_wasm(&wasm);

    let &[file] = with_db.get_files() else {
        panic!("the program is the one file");
    };
    let values = offered(&with_db, file, 7);
    assert_snapshot!(rendered(&values), @r"
    2:4-5 lookup b
    2:14-15 lookup w
    3:4-5 lookup b
    3:9-14 expression %IX0.1
    4:4-10 expression %QX0.2
    4:18-19 lookup b
    5:4-8 expression %MW4
    6:4-5 lookup w
    6:9-13 expression %MW4
    ");
    let read: Vec<(&str, Option<VarValue>)> = values
        .iter()
        .filter(|value| matches!(value, InlineValue::EvaluatableExpression(_)))
        .map(|value| (read_by(value), plc.read_var(&info, read_by(value))))
        .collect();
    assert_eq!(
        read,
        [
            ("%IX0.1", Some(VarValue::Bool(false))),
            ("%QX0.2", Some(VarValue::Bool(true))),
            ("%MW4", Some(VarValue::U16(7))),
            ("%MW4", Some(VarValue::U16(7))),
        ]
    );
    assert_eq!(plc.read_var(&info, "Run.%MW4"), None);
}
