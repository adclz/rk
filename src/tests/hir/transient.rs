// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! A TYPE marked `{transient}`: a handle of the running instance, which
//! converts to and from no other type. It takes the literal 0, no handle,
//! and compares with 0 and with its own type.

use db::RootDatabase;
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::{test_diagnostics, with_db};

/// Every way a handle could cross into another type, or another type's
/// value into a handle: an assignment either way, a comparison, an input
/// either way, a literal other than 0, a VAR_IN_OUT, a reference and an
/// array.
#[rstest]
fn invalid_a_transient_type_converts_to_no_other(mut with_db: RootDatabase) {
    let source = r#"
TYPE {transient} SOCKET : UDINT; END_TYPE

FUNCTION Open
VAR_INPUT socket : SOCKET; END_VAR
END_FUNCTION

FUNCTION Count
VAR_INPUT n : UDINT; END_VAR
END_FUNCTION

FUNCTION_BLOCK Holder
VAR_IN_OUT held : SOCKET; END_VAR
END_FUNCTION_BLOCK

PROGRAM P
VAR
    socket : SOCKET;
    sockets : ARRAY[0..1] OF SOCKET;
    kept : UDINT;
    others : ARRAY[0..1] OF UDINT;
    same : BOOL;
    holder : Holder;
    place : REF_TO SOCKET;
END_VAR
    kept := socket;
    socket := kept;
    same := socket = kept;
    Open(socket := kept);
    Count(n := socket);
    socket := 5;
    holder(held := kept);
    place := REF(kept);
    sockets := others;
END_PROGRAM"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:26:13 ]
        |
     20 |     kept : UDINT;
        |     ^^|^
        |       `--- 'kept' is declared here
        |
     26 |     kept := socket;
        |             ^^^|^^
        |                `---- expected 'UDINT', got 'SOCKET'
        |
        | Help: keep it in a variable of SOCKET
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:27:15 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     27 |     socket := kept;
        |               ^^|^
        |                 `--- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0302] Error: types not comparable
        ,-[ file:///test0.st:28:22 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     28 |     same := socket = kept;
        |                      ^^|^
        |                        `--- cannot compare 'SOCKET' with 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:29:20 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     29 |     Open(socket := kept);
        |                    ^^|^
        |                      `--- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:30:16 ]
        |
      9 | VAR_INPUT n : UDINT; END_VAR
        |           |
        |           `-- 'n' is declared here
        |
     30 |     Count(n := socket);
        |                ^^^|^^
        |                   `---- expected 'UDINT', got 'SOCKET'
        |
        | Help: keep it in a variable of SOCKET
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:31:15 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     31 |     socket := 5;
        |               |
        |               `-- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:32:20 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     32 |     holder(held := kept);
        |                    ^^|^
        |                      `--- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:33:14 ]
        |
     24 |     place : REF_TO SOCKET;
        |     ^^|^^
        |       `---- 'place' is declared here
        |
     33 |     place := REF(kept);
        |              ^^^^|^^^^
        |                  `------ expected 'REF_TO SOCKET', got 'REF_TO UDINT'
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:34:16 ]
        |
     19 |     sockets : ARRAY[0..1] OF SOCKET;
        |     ^^^|^^^
        |        `----- 'sockets' is declared here
        |
     34 |     sockets := others;
        |                ^^^|^^
        |                   `---- expected 'ARRAY [0..1] OF SOCKET', got 'ARRAY [0..1] OF UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    ");
}

/// What a handle takes: the literal 0, no handle, in an assignment, a
/// comparison and an initializer, a STRUCT's and an array's too; a value
/// of its own TYPE, another name of it included, or one a FUNCTION
/// returns; and its bits, which a partial access reads and writes, as
/// rk-bindgen's code moves a handle in and out of the words of a result.
#[rstest]
fn valid_a_transient_type_takes_0_and_its_own(mut with_db: RootDatabase) {
    let source = r#"
TYPE
    {transient} SOCKET : UDINT;
    PEER : SOCKET;
    LINK : STRUCT socket : SOCKET; sent : DINT; END_STRUCT;
END_TYPE

FUNCTION Accept : SOCKET
VAR_INPUT listener : SOCKET; END_VAR
    Accept := listener;
END_FUNCTION

PROGRAM P
VAR
    socket : SOCKET := 0;
    peer : PEER;
    link : LINK := (socket := 0, sent := 1);
    sockets : ARRAY[0..1] OF SOCKET := [0, 0];
    copies : ARRAY[0..1] OF SOCKET;
    place : REF_TO SOCKET;
    bits : DWORD;
    open : BOOL;
END_VAR
    socket := 0;
    open := socket <> 0 AND sockets[0] = socket;
    peer := socket;
    link.socket := Accept(listener := peer);
    copies := sockets;
    place := REF(socket);
    bits := socket.%D0;
    socket.%D0 := bits;
END_PROGRAM

CONFIGURATION Cfg
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH T : P;
    END_RESOURCE
END_CONFIGURATION"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}
