// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! `{wasm 'rk.forget' (params handle)}`: a handle the program gave up is
//! set to 0 in every variable of its TYPE kept between scans that holds its
//! number, as rk-bindgen's drop of a resource does, so that none names what
//! the instance hands that number to next.

use debug_format::{DebugInfo, VarValue};
use rstest::*;

use crate::tests::codegen::{TestPlc, compile_to_mir_and_wasm, with_db};

/// A handle of `SOCKET` in every kind of variable kept between scans: a
/// global, a program's, an array's elements, a STRUCT's member in an array
/// of them, an instance's member and its array of another name of the TYPE,
/// an array of rows of them, in an array of instances too, and an instance
/// declared `{transient}`.
/// Beside them a handle of another TYPE, and a plain `{transient}` UDINT.
/// `drop` gives up the handle `socket` holds.
const PLACES: &str = r#"
    TYPE
        {transient} SOCKET : UDINT;
        PEER : SOCKET;
        {transient} FILE : UDINT;
        LINK : STRUCT socket : SOCKET; sent : DINT; END_STRUCT;
        ROW : ARRAY[0..2] OF SOCKET;
    END_TYPE

    FUNCTION SOCKET_DROP
    VAR_INPUT handle : SOCKET; END_VAR
        {wasm 'rk.forget' (params handle)}
    END_FUNCTION

    FUNCTION_BLOCK Session
    VAR socket : SOCKET; peers : ARRAY[0..2] OF PEER; rows : ARRAY[0..1] OF ROW; END_VAR
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL listener : SOCKET; END_VAR
    VAR
        drop : BOOL;
        socket : SOCKET;
        sockets : ARRAY[0..3] OF SOCKET;
        links : ARRAY[1..2] OF LINK;
        rows : ARRAY[0..1] OF ROW;
        session : Session;
        sessions : ARRAY[0..1] OF Session;
        {transient} held : Session;
        file : FILE;
        {transient} copy : UDINT;
    END_VAR
        IF drop THEN
            SOCKET_DROP(handle := socket);
            drop := FALSE;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
        VAR_GLOBAL listener : SOCKET; END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM P1 WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// Each variable of the TYPE that holds the number given up reads 0 after
/// the drop, wherever it is; one that holds another number keeps it, and so
/// do a handle of another TYPE and a UDINT, which are no SOCKET whatever
/// they hold. The handles here are forced, as a debugger forces them, since
/// a value of a TYPE marked `{transient}` takes no number from the program.
#[rstest]
fn a_handle_given_up_is_set_to_0_wherever_its_type_keeps_it(mut with_db: db::RootDatabase) {
    let (mir, wasm) = compile_to_mir_and_wasm(&mut with_db, PLACES);
    let info = DebugInfo::from_wasm(&wasm);
    let mut plc = TestPlc::load(&wasm).expect("the module loads");
    let given_up = [
        "P1.socket",
        "P1.sockets[0]",
        "P1.sockets[3]",
        "P1.links[2].socket",
        "P1.session.socket",
        "P1.session.peers[2]",
        "P1.sessions[1].socket",
        "P1.sessions[0].peers[1]",
        "P1.held.peers[0]",
        "P1.rows[1][2]",
        "P1.session.rows[0][0]",
        "P1.sessions[1].rows[1][1]",
        "listener",
    ];
    let kept = [
        "P1.sockets[1]",
        "P1.links[1].socket",
        "P1.sessions[0].socket",
        "P1.rows[1][1]",
    ];
    let others = ["P1.file", "P1.copy"];
    for path in given_up.iter().chain(&others) {
        plc.write_var(&info, path, VarValue::U32(7))
            .expect("a handle forced");
    }
    for path in kept {
        plc.write_var(&info, path, VarValue::U32(8))
            .expect("a handle forced");
    }
    plc.write_var(&info, "P1.drop", VarValue::Bool(true))
        .expect("the drop asked for");
    plc.scan().expect("a scan");

    let read = |path: &str| plc.read_var(&info, path);
    for path in given_up {
        assert_eq!(read(path), Some(VarValue::U32(0)), "{path} after the drop");
    }
    for path in kept {
        assert_eq!(read(path), Some(VarValue::U32(8)), "{path} after the drop");
    }
    for path in others {
        assert_eq!(read(path), Some(VarValue::U32(7)), "{path} after the drop");
    }

    // The cells are gathered in runs: the array of instances' `socket`
    // members is one run across the instances, each instance's `peers`
    // a run of its own, each row another. Each is a cell a move starts
    // over, which the move map leaves out.
    let sockets = mir
        .handle_cells
        .iter()
        .find(|cells| cells.ty == "SOCKET")
        .expect("the cells of SOCKET");
    let cells: u32 = sockets.runs.iter().map(|run| run.count).sum();
    // listener, socket, sockets, links, rows, then session's socket, peers
    // and rows, and as many in each of sessions and in held.
    let instance = 1 + 3 + 2 * 3;
    assert_eq!(
        cells,
        1 + 1 + 4 + 2 + 2 * 3 + instance + 2 * instance + instance
    );
    for run in &sockets.runs {
        for k in 0..run.count {
            let at = run.addr + k * run.stride;
            assert!(
                !mir.move_map
                    .kept
                    .iter()
                    .any(|range| range.addr <= at && at < range.addr + range.size),
                "a cell at {at} is taken over by a move"
            );
        }
    }
    assert_eq!(
        mir.handle_cells
            .iter()
            .map(|cells| cells.ty.as_str())
            .collect::<Vec<_>>(),
        ["FILE", "SOCKET"],
        "a UDINT declared `{{transient}}` is no handle of a TYPE"
    );
}

/// A handle no variable kept between scans holds a value of: nothing to
/// look in, and the drop does nothing more than the call.
#[rstest]
fn a_type_no_variable_keeps_has_no_cells(mut with_db: db::RootDatabase) {
    let source = r#"
        TYPE {transient} SOCKET : UDINT; END_TYPE

        FUNCTION SOCKET_DROP
        VAR_INPUT handle : SOCKET; END_VAR
            {wasm 'rk.forget' (params handle)}
        END_FUNCTION

        PROGRAM P
        VAR count : DINT; END_VAR
        VAR_TEMP socket : SOCKET; END_VAR
            SOCKET_DROP(handle := socket);
            count := count + 1;
        END_PROGRAM

        CONFIGURATION Cfg
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM P1 WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    "#;
    let (mir, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    assert!(mir.handle_cells.is_empty(), "a VAR_TEMP is no cell");
    let info = DebugInfo::from_wasm(&wasm);
    let mut plc = TestPlc::load(&wasm).expect("the module loads");
    plc.scan().expect("a scan");
    assert_eq!(plc.read_var(&info, "P1.count"), Some(VarValue::I32(1)));
}

/// A handle TYPE of 64 bits and one of 8, the cells read and written at
/// their own widths: the handle's number is found in each, a byte beside
/// an 8-bit cell is left as it is, and a cell of the other TYPE too.
#[rstest]
fn a_handle_of_any_width_is_forgotten_at_its_own(mut with_db: db::RootDatabase) {
    let source = r#"
        TYPE
            {transient} WIDE : ULINT;
            {transient} SMALL : USINT;
        END_TYPE

        FUNCTION WIDE_DROP
        VAR_INPUT handle : WIDE; END_VAR
            {wasm 'rk.forget' (params handle)}
        END_FUNCTION

        FUNCTION SMALL_DROP
        VAR_INPUT handle : SMALL; END_VAR
            {wasm 'rk.forget' (params handle)}
        END_FUNCTION

        PROGRAM P
        VAR
            drop : BOOL;
            wide : WIDE;
            wides : ARRAY[0..2] OF WIDE;
            small : SMALL;
            smalls : ARRAY[0..2] OF SMALL;
            beside : BYTE;
        END_VAR
            IF drop THEN
                WIDE_DROP(handle := wide);
                SMALL_DROP(handle := small);
                drop := FALSE;
            END_IF;
        END_PROGRAM

        CONFIGURATION Cfg
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM P1 WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    "#;
    let (_, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let info = DebugInfo::from_wasm(&wasm);
    let mut plc = TestPlc::load(&wasm).expect("the module loads");
    let wide = 0x1_0000_0007_u64;
    for path in ["P1.wide", "P1.wides[0]", "P1.wides[2]"] {
        plc.write_var(&info, path, VarValue::U64(wide))
            .expect("a handle forced");
    }
    // The same low 32 bits, another number.
    plc.write_var(&info, "P1.wides[1]", VarValue::U64(7))
        .expect("a handle forced");
    for path in ["P1.small", "P1.smalls[1]"] {
        plc.write_var(&info, path, VarValue::U8(9))
            .expect("a handle forced");
    }
    plc.write_var(&info, "P1.smalls[0]", VarValue::U8(10))
        .expect("a handle forced");
    plc.write_var(&info, "P1.beside", VarValue::U8(9))
        .expect("a byte set");
    plc.write_var(&info, "P1.drop", VarValue::Bool(true))
        .expect("the drop asked for");
    plc.scan().expect("a scan");

    let read = |path: &str| plc.read_var(&info, path);
    for path in ["P1.wide", "P1.wides[0]", "P1.wides[2]"] {
        assert_eq!(read(path), Some(VarValue::U64(0)), "{path}");
    }
    assert_eq!(read("P1.wides[1]"), Some(VarValue::U64(7)));
    for path in ["P1.small", "P1.smalls[1]"] {
        assert_eq!(read(path), Some(VarValue::U8(0)), "{path}");
    }
    assert_eq!(read("P1.smalls[0]"), Some(VarValue::U8(10)));
    assert_eq!(read("P1.beside"), Some(VarValue::U8(9)));
}

/// What a `{wasm 'rk.forget'}` reads its handle from, and when: once, from
/// a VAR_IN_OUT through its pointer, from a VAR_EXTERNAL at its global,
/// before any cell is cleared, so that clearing the variable's own cell
/// does not hide the number from the cells after it; and a handle
/// forgotten before the call that answers with its number, as rk-bindgen's
/// FUNCTIONs do, leaves that answer in the caller's variable. An output
/// reads 0, no handle.
const FORMS: &str = r#"
    TYPE {transient} SOCKET : UDINT; END_TYPE

    FUNCTION HAND_OVER
    VAR_INPUT given : SOCKET; END_VAR
    VAR_OUTPUT taken : SOCKET; END_VAR
        {wasm 'rk.forget' (params given)}
        taken := given;
    END_FUNCTION

    FUNCTION FORGET_IN_OUT
    VAR_IN_OUT h : SOCKET; END_VAR
        {wasm 'rk.forget' (params h)}
    END_FUNCTION

    FUNCTION FORGET_GLOBAL
    VAR_EXTERNAL listener : SOCKET; END_VAR
        {wasm 'rk.forget' (params listener)}
    END_FUNCTION

    FUNCTION FORGET_OUTPUT
    VAR_OUTPUT h : SOCKET; END_VAR
        {wasm 'rk.forget' (params h)}
    END_FUNCTION

    FUNCTION_BLOCK Keeper
    VAR given : SOCKET; taken : SOCKET; END_VAR
        HAND_OVER(given := given, taken => taken);
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL listener : SOCKET; backup : SOCKET; END_VAR
    VAR
        step : INT;
        keeper : Keeper;
        sockets : ARRAY[0..3] OF SOCKET;
        blank : SOCKET;
    END_VAR
        CASE step OF
        1: keeper();
        2: FORGET_IN_OUT(h := sockets[1]);
        3: FORGET_GLOBAL();
        4: FORGET_OUTPUT(h => blank);
        END_CASE;
        step := 0;
    END_PROGRAM

    CONFIGURATION Cfg
        VAR_GLOBAL listener : SOCKET; backup : SOCKET; END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM P1 WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

#[rstest]
fn a_handle_is_read_once_wherever_its_variable_is(mut with_db: db::RootDatabase) {
    let (_, wasm) = compile_to_mir_and_wasm(&mut with_db, FORMS);
    let info = DebugInfo::from_wasm(&wasm);
    let mut plc = TestPlc::load(&wasm).expect("the module loads");
    let run = |plc: &mut TestPlc, step: i16| {
        plc.write_var(&info, "P1.step", VarValue::I16(step))
            .expect("a step asked for");
        plc.scan().expect("a scan");
    };
    let set = |plc: &mut TestPlc, path: &str, number: u32| {
        plc.write_var(&info, path, VarValue::U32(number))
            .expect("a handle forced");
    };
    let read = |plc: &TestPlc, path: &str| plc.read_var(&info, path);

    // The answer keeps the number of the handle given up.
    set(&mut plc, "P1.keeper.given", 7);
    run(&mut plc, 1);
    assert_eq!(read(&plc, "P1.keeper.given"), Some(VarValue::U32(0)));
    assert_eq!(read(&plc, "P1.keeper.taken"), Some(VarValue::U32(7)));

    // Through a pointer to a cell the sweep clears before the next ones.
    for k in 0..4 {
        set(&mut plc, &format!("P1.sockets[{k}]"), 8);
    }
    run(&mut plc, 2);
    for k in 0..4 {
        let path = format!("P1.sockets[{k}]");
        assert_eq!(read(&plc, &path), Some(VarValue::U32(0)), "{path}");
    }

    // From a global the sweep clears before another one.
    let at = |path: &str| info.resolve(path).expect("a symbol").address;
    assert!(
        at("listener") < at("backup"),
        "the global read is the first cell"
    );
    set(&mut plc, "listener", 9);
    set(&mut plc, "backup", 9);
    set(&mut plc, "P1.sockets[0]", 9);
    run(&mut plc, 3);
    for path in ["listener", "backup", "P1.sockets[0]"] {
        assert_eq!(read(&plc, path), Some(VarValue::U32(0)), "{path}");
    }

    // An output holds no handle yet: nothing is forgotten.
    set(&mut plc, "P1.sockets[3]", 5);
    run(&mut plc, 4);
    assert_eq!(read(&plc, "P1.sockets[3]"), Some(VarValue::U32(5)));
}

/// A block that lets go of the handle its scalar VAR_IN_OUT holds: the
/// member it keeps the caller's value in is a cell of the TYPE, cleared
/// with the caller's variable, so the copy back at the end of the call
/// writes 0, and not the number given up.
#[rstest]
fn a_block_letting_go_of_its_in_out_gives_back_0(mut with_db: db::RootDatabase) {
    let source = r#"
        TYPE {transient} SOCKET : UDINT; END_TYPE

        FUNCTION SOCKET_DROP
        VAR_INPUT handle : SOCKET; END_VAR
            {wasm 'rk.forget' (params handle)}
        END_FUNCTION

        FUNCTION_BLOCK Closer
        VAR_IN_OUT held : SOCKET; END_VAR
            SOCKET_DROP(handle := held);
        END_FUNCTION_BLOCK

        PROGRAM P
        VAR
            go : BOOL;
            socket : SOCKET;
            copy : SOCKET;
            closer : Closer;
        END_VAR
            IF go THEN
                closer(held := socket);
                go := FALSE;
            END_IF;
        END_PROGRAM

        CONFIGURATION Cfg
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM P1 WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    "#;
    let (_, wasm) = compile_to_mir_and_wasm(&mut with_db, source);
    let info = DebugInfo::from_wasm(&wasm);
    let mut plc = TestPlc::load(&wasm).expect("the module loads");
    for path in ["P1.socket", "P1.copy"] {
        plc.write_var(&info, path, VarValue::U32(7))
            .expect("a handle forced");
    }
    plc.write_var(&info, "P1.go", VarValue::Bool(true))
        .expect("the drop asked for");
    plc.scan().expect("a scan");
    for path in ["P1.socket", "P1.copy", "P1.closer.held"] {
        assert_eq!(plc.read_var(&info, path), Some(VarValue::U32(0)), "{path}");
    }
}
