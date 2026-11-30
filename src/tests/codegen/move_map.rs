// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The `move-map` section: what a new instance of the component takes over
//! from the one it replaces, which a host writes into it after its `init`,
//! and the words that are not 0 while a call a move would cut is under way.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use debug_format::{DebugInfo, MoveMap, VarValue};
use rstest::*;

use crate::tests::codegen::{
    STD_CONSOLE, STD_TIMERS, TestPlc, compile_to_mir_and_wasm,
    compile_to_mir_and_wasm_as_built_with_libraries, custom_section, with_db,
};

/// Every kind of variable a move meets, and a scan that changes each.
const KINDS: &str = r#"
    TYPE
        {transient} SOCKET : UDINT;
        LINK : STRUCT socket : SOCKET; sent : DINT; END_STRUCT;
    END_TYPE

    FUNCTION_BLOCK Writer
    VAR_INPUT go : BOOL R_EDGE; END_VAR
    VAR {transient} writable : UDINT; written : DINT; END_VAR
    VAR CONSTANT LIMIT : DINT := 8; END_VAR
        IF go AND written < LIMIT THEN
            written := written + 1;
            writable := writable + 1;
        END_IF;
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL listener : SOCKET; total : DINT; port : UDINT; END_VAR
    VAR_EXTERNAL CONSTANT MAX : DINT; END_VAR
    VAR
        {transient} handle : UDINT;
        socket : SOCKET;
        sockets : ARRAY[0..3] OF SOCKET;
        link : LINK;
        writer : Writer;
        writers : ARRAY[1..2] OF Writer;
        count : DINT;
        none : BOOL;
    END_VAR
    VAR RETAIN kept : DINT; END_VAR
    VAR CONSTANT STEP : DINT := 3; END_VAR
        count := count + STEP;
        IF count > MAX * 10 THEN count := 0; END_IF;
        kept := kept + 1;
        handle := handle + 1;
        none := socket = 0 AND sockets[0] = 0 AND link.socket = 0 AND listener = 0;
        link.sent := link.sent + 1;
        writer(go := TRUE);
        writers[1](go := FALSE);
        writers[2](go := TRUE);
        total := total + 1;
        port := port + 1;
    END_PROGRAM

    CONFIGURATION Cfg
        VAR_GLOBAL listener : SOCKET; total : DINT; {transient} port : UDINT; END_VAR
        VAR_GLOBAL CONSTANT MAX : DINT := 9; END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM P1 WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// Whether a move takes the value at `path` over, all of it, or none of it.
fn taken_over(map: &MoveMap, info: &DebugInfo, path: &str) -> bool {
    let loc = info
        .resolve(path)
        .unwrap_or_else(|| panic!("no symbol `{path}`"));
    let (start, end) = (loc.address, loc.address + loc.size);
    let covered: u32 = map
        .kept
        .iter()
        .map(|range| {
            let (from, to) = (range.addr.max(start), (range.addr + range.size).min(end));
            to.saturating_sub(from)
        })
        .sum();
    match covered {
        0 => false,
        all if all == loc.size => true,
        part => panic!("`{path}`: {part} of its {} bytes are taken over", loc.size),
    }
}

/// A move takes every variable over but what is transient, declared so or
/// of a TYPE marked so, in a STRUCT, an array or a block's instance too, and
/// the constants, which a new instance holds as the build gives them. An
/// edge input is taken over whole, its memory with it.
#[rstest]
fn a_move_takes_over_every_variable_but_what_is_transient_and_the_constants(
    mut with_db: db::RootDatabase,
) {
    let (mir, wasm) = compile_to_mir_and_wasm(&mut with_db, KINDS);
    let info = DebugInfo::from_wasm(&wasm);
    let paths = [
        "P1.count",
        "P1.kept",
        "P1.link.sent",
        "P1.writer.go",
        "P1.writer.written",
        "P1.writers[1].written",
        "P1.writers[2].written",
        "total",
        "P1.handle",
        "P1.socket",
        "P1.sockets[0]",
        "P1.sockets[3]",
        "P1.link.socket",
        "P1.writer.writable",
        "P1.writers[2].writable",
        "listener",
        "port",
        "P1.STEP",
        "P1.writer.LIMIT",
        "MAX",
    ];
    let (taken, started_over): (Vec<&str>, Vec<&str>) = paths
        .into_iter()
        .partition(|path| taken_over(&mir.move_map, &info, path));
    assert_eq!(
        taken,
        [
            "P1.count",
            "P1.kept",
            "P1.link.sent",
            "P1.writer.go",
            "P1.writer.written",
            "P1.writers[1].written",
            "P1.writers[2].written",
            "total",
        ]
    );
    assert_eq!(
        started_over,
        [
            "P1.handle",
            "P1.socket",
            "P1.sockets[0]",
            "P1.sockets[3]",
            "P1.link.socket",
            "P1.writer.writable",
            "P1.writers[2].writable",
            "listener",
            "port",
            "P1.STEP",
            "P1.writer.LIMIT",
            "MAX",
        ]
    );
    assert!(mir.move_map.in_flight.is_empty());
}

/// A resource's handles kept in a global, a program's variable, an array's
/// elements, an instance's member and its array of rows of them; one in a
/// variable declared `{transient}`, which starts over, and a handle of a
/// TYPE no drop names, which is no resource's.
const RESOURCES: &str = r#"
    TYPE
        {transient} SOCKET : UDINT;
        {transient} END_OF_STREAM : UDINT;
        ROW : ARRAY[0..1] OF SOCKET;
    END_TYPE

    {extern 'acme:example/types@0.3.0' '[resource-drop]socket'}
    FUNCTION SOCKET_DROP
    VAR_INPUT handle : SOCKET; END_VAR
    END_FUNCTION

    FUNCTION_BLOCK Session
    VAR socket : SOCKET; rows : ARRAY[0..1] OF ROW; END_VAR
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL listener : SOCKET; END_VAR
    VAR
        socket : SOCKET;
        sockets : ARRAY[0..2] OF SOCKET;
        session : Session;
        {transient} held : Session;
        {transient} spare : SOCKET;
        ended : END_OF_STREAM;
    END_VAR
        IF socket <> 0 THEN SOCKET_DROP(handle := socket); END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
        VAR_GLOBAL listener : SOCKET; {transient} backup : SOCKET; END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM P1 WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// The section lists each resource with the cells its handles are kept in,
/// named as WIT names it, from the drop that lets go of them: the cells a
/// new instance would hold its own handles of it in once the old one has
/// handed them over. None in a variable declared `{transient}`, and no TYPE
/// that is no resource's.
#[rstest]
fn a_move_lists_the_cells_of_each_resource(mut with_db: db::RootDatabase) {
    let (mir, wasm) = compile_to_mir_and_wasm(&mut with_db, RESOURCES);
    let info = DebugInfo::from_wasm(&wasm);
    let section = custom_section(&wasm, debug_format::MOVE_MAP_SECTION).expect("the section");
    assert_eq!(MoveMap::from_msgpack(section).unwrap(), mir.move_map);

    let [handed] = mir.move_map.resources.as_slice() else {
        panic!("one resource: {:?}", mir.move_map.resources);
    };
    assert_eq!(handed.resource, "acme:example/types@0.3.0#socket");
    assert_eq!(handed.ty, "SOCKET");
    let mut cells: Vec<u32> = handed
        .runs
        .iter()
        .flat_map(|run| (0..run.count).map(move |k| run.addr + k * run.stride))
        .collect();
    cells.sort_unstable();
    let at = |path: &str| {
        info.resolve(path)
            .unwrap_or_else(|| panic!("no symbol `{path}`"))
            .address
    };
    let mut expected: Vec<u32> = [
        "listener",
        "P1.socket",
        "P1.sockets[0]",
        "P1.sockets[1]",
        "P1.sockets[2]",
        "P1.session.socket",
        "P1.session.rows[0][0]",
        "P1.session.rows[0][1]",
        "P1.session.rows[1][0]",
        "P1.session.rows[1][1]",
    ]
    .into_iter()
    .map(at)
    .collect();
    expected.sort_unstable();
    assert_eq!(cells, expected);
    for path in ["backup", "P1.spare", "P1.held.socket", "P1.ended"] {
        assert!(!cells.contains(&at(path)), "{path} is handed over");
    }
}

/// Each kept range of `map` read from `old` and written into `new`, a new
/// instance after its `init`: a move, as a host makes it.
fn moved(old: &TestPlc, new: &mut TestPlc, map: &MoveMap) {
    for range in &map.kept {
        let bytes = old
            .read_bytes(range.addr, range.size as usize)
            .expect("the old instance's bytes");
        new.write_bytes(range.addr, &bytes).expect("a write");
    }
}

/// A move as a host makes it: a new instance, its `init`, then each kept
/// range written into it from the old one. The program goes on from where
/// it was, and what is transient starts from its starting value: what the
/// program counts, and the handles a host gave, here forced as a debugger
/// forces them, since a value of a TYPE marked `{transient}` takes no
/// number from the program. An edge input still TRUE does not rise again:
/// its memory came over with it.
#[rstest]
fn a_new_instance_goes_on_from_where_the_old_one_was(mut with_db: db::RootDatabase) {
    let (mir, wasm) = compile_to_mir_and_wasm(&mut with_db, KINDS);
    let info = DebugInfo::from_wasm(&wasm);
    let mut old = TestPlc::load(&wasm).expect("the module loads");
    old.scan().expect("a scan");
    old.scan().expect("a scan");
    for path in ["P1.socket", "P1.sockets[0]", "P1.link.socket", "listener"] {
        old.write_var(&info, path, VarValue::U32(7))
            .expect("a handle forced");
    }

    let mut new = TestPlc::load(&wasm).expect("the module loads");
    moved(&old, &mut new, &mir.move_map);
    let read = |plc: &TestPlc, path: &str| plc.read_var(&info, path);
    for (path, value) in [
        ("P1.count", VarValue::I32(6)),
        ("P1.kept", VarValue::I32(2)),
        ("P1.link.sent", VarValue::I32(2)),
        ("P1.writer.written", VarValue::I32(1)),
        ("total", VarValue::I32(2)),
        ("P1.handle", VarValue::U32(0)),
        ("P1.socket", VarValue::U32(0)),
        ("P1.sockets[0]", VarValue::U32(0)),
        ("P1.link.socket", VarValue::U32(0)),
        ("P1.writer.writable", VarValue::U32(0)),
        ("listener", VarValue::U32(0)),
        ("port", VarValue::U32(0)),
    ] {
        assert_eq!(read(&new, path), Some(value), "{path} after the move");
    }

    new.scan().expect("a scan in the new instance");
    assert_eq!(read(&new, "P1.count"), Some(VarValue::I32(9)));
    assert_eq!(read(&new, "P1.handle"), Some(VarValue::U32(1)));
    assert_eq!(
        read(&new, "P1.writer.written"),
        Some(VarValue::I32(1)),
        "no edge after the move"
    );
}

/// A TON that times as long as the task runs, on the monotonic clock the
/// test moves by hand.
const TIMING: &str = r#"
    USING Std.Timers;

    PROGRAM Main
    VAR ton : TON; END_VAR
        ton(IN := TRUE, PT := T#3s);
    END_PROGRAM

    CONFIGURATION Cfg
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Run WITH T : Main;
        END_RESOURCE
    END_CONFIGURATION
"#;

const MONOTONIC_CLOCK: &str = "wasi:clocks/monotonic-clock@0.3.0";
const SECOND: i64 = 1_000_000_000;

/// An instance of `wasm` whose monotonic clock reads `clock`.
fn on_clock(wasm: &[u8], clock: &Arc<AtomicI64>) -> TestPlc {
    let now = Arc::clone(clock);
    TestPlc::load_with_host(wasm, move |linker| {
        linker.func_wrap(MONOTONIC_CLOCK, "now", move || now.load(Ordering::Relaxed))?;
        Ok(())
    })
    .expect("the module loads")
}

/// A timer that is timing goes on in the new instance, which reads the old
/// one's monotonic clock: what it took over is a reading of that clock. It
/// ends 3 s after it started, as it would have without the move.
#[rstest]
fn a_timer_goes_on_after_a_move_on_the_same_clock(mut with_db: db::RootDatabase) {
    let (mir, wasm) =
        compile_to_mir_and_wasm_as_built_with_libraries(&mut with_db, STD_TIMERS, TIMING);
    let info = DebugInfo::from_wasm(&wasm);
    let q = |plc: &TestPlc| plc.read_var(&info, "Run.ton.Q");
    // The host has run for an hour.
    let clock = Arc::new(AtomicI64::new(3600 * SECOND));
    let mut old = on_clock(&wasm, &clock);
    old.scan().expect("a scan");
    clock.fetch_add(2 * SECOND, Ordering::Relaxed);
    old.scan().expect("a scan");

    let mut new = on_clock(&wasm, &clock);
    moved(&old, &mut new, &mir.move_map);
    new.scan().expect("a scan in the new instance");
    assert_eq!(q(&new), Some(VarValue::Bool(false)), "2 s of 3");
    clock.fetch_add(SECOND, Ordering::Relaxed);
    new.scan().expect("a scan in the new instance");
    assert_eq!(q(&new), Some(VarValue::Bool(true)), "3 s of 3");
}

/// Each async import's instance, in a block, an array or a global, and the
/// blocks Std's STDOUT writes with: what a move would cut while its call or
/// its copy runs. A call kept in a `{transient}` variable is the instance's
/// own and is not listed, nor is the read of the answer STDOUT waits for
/// as long as its stream is open.
const CALLS: &str = r#"
    USING Std.Console;

    {extern async 'acme:drive/axis@1.0.0' 'move'}
    FUNCTION_BLOCK MOVE
    VAR_INPUT target : DINT; END_VAR
    VAR_OUTPUT DONE : BOOL; END_VAR
    END_FUNCTION_BLOCK

    FUNCTION_BLOCK Axis
    VAR mv : MOVE; {transient} watch : MOVE; END_VAR
        mv(target := 1);
        watch(target := 2);
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL drive : MOVE; END_VAR
    VAR
        axis : Axis;
        axes : ARRAY[1..2] OF Axis;
        {transient} spare : Axis;
        mv : MOVE;
        log : STDOUT;
    END_VAR
        axis();
        axes[1]();
        axes[2]();
        spare();
        mv(target := 3);
        drive(target := 4);
        log(REQ := mv.DONE, IN := 'moved$N');
    END_PROGRAM

    CONFIGURATION Cfg
        VAR_GLOBAL drive : MOVE; END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM P1 WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// The calls a move would cut, each by its instance's path, and a word of
/// its own, which no kept range holds: the block's variables are taken
/// over, what it keeps of its call starts over.
#[rstest]
fn the_calls_a_move_would_cut(mut with_db: db::RootDatabase) {
    let (mir, wasm) =
        compile_to_mir_and_wasm_as_built_with_libraries(&mut with_db, STD_CONSOLE, CALLS);
    let map = &mir.move_map;
    let mut paths: Vec<&str> = map
        .in_flight
        .iter()
        .map(|word| word.path.as_str())
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "P1.axes[1].mv",
            "P1.axes[2].mv",
            "P1.axis.mv",
            "P1.log.output.stream.write",
            "P1.mv",
            "drive",
        ]
    );
    for word in &map.in_flight {
        assert_eq!(word.size, 4, "{}", word.path);
        assert!(
            !map.kept
                .iter()
                .any(|range| word.addr < range.addr + range.size && range.addr < word.addr + 4),
            "the word of `{}` is taken over",
            word.path
        );
    }
    let info = DebugInfo::from_wasm(&wasm);
    for path in [
        "P1.mv.target",
        "P1.mv.DONE",
        "P1.axis.mv.DONE",
        "drive.target",
    ] {
        assert!(taken_over(map, &info, path), "{path}");
    }
}

/// What the control interface's `init` reaches: the functions it calls,
/// and those they call, by index; how many functions the module imports;
/// and those it reaches that call through a table or a reference, which
/// could reach an import too. A host runs `init` in a new instance of a
/// running program, where a call of an import would happen a second time
/// and a handle made there would shift the numbers the scans are handed.
struct Reached {
    functions: Vec<u32>,
    imported: u32,
    indirect: Vec<u32>,
}

fn called_by_init(wasm: &[u8]) -> Reached {
    use wasmparser::{Operator, Payload};
    let mut imported = 0;
    let mut init = None;
    let mut calls: Vec<(Vec<u32>, bool)> = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        match payload.expect("the module parses") {
            Payload::ImportSection(r) => {
                imported += r
                    .into_imports()
                    .filter(|import| {
                        matches!(
                            import,
                            Ok(wasmparser::Import {
                                ty: wasmparser::TypeRef::Func(_),
                                ..
                            })
                        )
                    })
                    .count() as u32;
            }
            Payload::ExportSection(r) => {
                let control = format!("{}#init", debug_format::wit::CONTROL_INTERFACE);
                init = r
                    .into_iter()
                    .flatten()
                    .find(|export| export.name == control)
                    .map(|export| export.index);
            }
            Payload::CodeSectionEntry(body) => {
                let mut callees = Vec::new();
                let mut indirect = false;
                let mut ops = body.get_operators_reader().expect("a body");
                while !ops.eof() {
                    match ops.read().expect("an operator") {
                        Operator::Call { function_index }
                        | Operator::ReturnCall { function_index } => callees.push(function_index),
                        Operator::CallIndirect { .. }
                        | Operator::ReturnCallIndirect { .. }
                        | Operator::CallRef { .. }
                        | Operator::ReturnCallRef { .. } => indirect = true,
                        _ => {}
                    }
                }
                calls.push((callees, indirect));
            }
            _ => {}
        }
    }
    let mut reached = Reached {
        functions: Vec::new(),
        imported,
        indirect: Vec::new(),
    };
    let mut next: Vec<u32> = init.into_iter().collect();
    while let Some(index) = next.pop() {
        if reached.functions.contains(&index) {
            continue;
        }
        reached.functions.push(index);
        if let Some((callees, indirect)) = index
            .checked_sub(imported)
            .and_then(|at| calls.get(at as usize))
        {
            next.extend(callees);
            if *indirect {
                reached.indirect.push(index);
            }
        }
    }
    reached
}

/// `init` calls no import, so a new instance's `init` makes no handle and
/// calls no host function: it calls `__init`, which stores the starting
/// values, constants all (E0401).
#[rstest]
fn init_calls_no_import(mut with_db: db::RootDatabase) {
    let source = CALLS.replace(
        "mv : MOVE;\n        log",
        "mv : MOVE := (target := 7);\n        log",
    );
    let (_, wasm) =
        compile_to_mir_and_wasm_as_built_with_libraries(&mut with_db, STD_CONSOLE, &source);
    let reached = called_by_init(&wasm);
    assert!(reached.functions.len() > 1, "`init` calls `__init`");
    assert!(reached.imported > 0, "the module has imports");
    assert_eq!(
        reached
            .functions
            .iter()
            .filter(|&&index| index < reached.imported)
            .count(),
        0,
        "imports reached from `init`"
    );
    assert_eq!(reached.indirect, Vec::<u32>::new(), "indirect calls");
}
