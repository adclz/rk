// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! A TYPE marked `{transient}`: a handle of the running instance, which
//! converts to and from no other type, and has no parts and no arithmetic.
//! It takes the literal 0, no handle, and compares with 0 and with its own
//! type. A `{wasm}` body is the one way its bits cross.

use db::RootDatabase;
use insta::assert_snapshot;
use rstest::rstest;

use crate::tests::utils::{test_diagnostics, with_db};

/// Every way a handle could cross into another type, or another type's
/// value into a handle: an assignment either way, a comparison, an input
/// either way, a literal other than 0, a VAR_IN_OUT, a reference, an array,
/// a partial access, which would read its bits out or write them in,
/// arithmetic, which two handles would make a number with, and an
/// overloaded FUNCTION, as `MAX` is, whose overloads take no handle.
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

FUNCTION Pick : UDINT
VAR_INPUT x : UDINT; END_VAR
    Pick := x;
END_FUNCTION

FUNCTION Pick : INT
VAR_INPUT x : INT; END_VAR
    Pick := x;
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
    bits : DWORD;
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
    bits := socket.%D0;
    socket.%D0 := bits;
    kept := socket + socket;
    socket := socket + 1;
    kept := Pick(x := socket);
END_PROGRAM"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:37:13 ]
        |
     30 |     kept : UDINT;
        |     ^^|^
        |       `--- 'kept' is declared here
        |
     37 |     kept := socket;
        |             ^^^|^^
        |                `---- expected 'UDINT', got 'SOCKET'
        |
        | Help: declare 'kept' SOCKET
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:38:15 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     38 |     socket := kept;
        |               ^^|^
        |                 `--- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0302] Error: types not comparable
        ,-[ file:///test0.st:39:22 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     39 |     same := socket = kept;
        |                      ^^|^
        |                        `--- cannot compare 'SOCKET' with 'UDINT'
        |
        | Help: compare it with a SOCKET, or with 0
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:40:20 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     40 |     Open(socket := kept);
        |                    ^^|^
        |                      `--- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:41:16 ]
        |
      9 | VAR_INPUT n : UDINT; END_VAR
        |           |
        |           `-- 'n' is declared here
        |
     41 |     Count(n := socket);
        |                ^^^|^^
        |                   `---- expected 'UDINT', got 'SOCKET'
        |
        | Help: declare 'n' SOCKET
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:42:15 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     42 |     socket := 5;
        |               |
        |               `-- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:43:20 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     43 |     holder(held := kept);
        |                    ^^|^
        |                      `--- expected 'SOCKET', got 'UDINT'
        |
        | Help: give it a value of SOCKET, or 0 for none
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:44:14 ]
        |
     34 |     place : REF_TO SOCKET;
        |     ^^|^^
        |       `---- 'place' is declared here
        |
     44 |     place := REF(kept);
        |              ^^^^|^^^^
        |                  `------ expected 'REF_TO SOCKET', got 'REF_TO UDINT'
    ----'
    [E0301] Error: type mismatch
        ,-[ file:///test0.st:45:16 ]
        |
     29 |     sockets : ARRAY[0..1] OF SOCKET;
        |     ^^^|^^^
        |        `----- 'sockets' is declared here
        |
     45 |     sockets := others;
        |                ^^^|^^
        |                   `---- expected 'ARRAY [0..1] OF SOCKET', got 'ARRAY [0..1] OF UDINT'
        |
        | Help: give it an array of SOCKET
        |
        | Note: a TYPE marked `{transient}` converts to no other type, and no other type to it
    ----'
    [E1431] Error: partial access to a type without parts
        ,-[ file:///test0.st:46:13 ]
        |
     28 |     socket : SOCKET;
        |     ^^^|^^
        |        `---- 'socket' is declared here
        |
     46 |     bits := socket.%D0;
        |             ^^^|^^
        |                `---- type 'SOCKET' has no parts to access
        |
        | Help: keep the handle whole, in a variable of its TYPE
        |
        | Note: a value of a TYPE marked `{transient}` is a handle, whose bits are no parts
    ----'
    [E1431] Error: partial access to a type without parts
        ,-[ file:///test0.st:47:5 ]
        |
     28 |     socket : SOCKET;
        |     ^^^|^^
        |        `---- 'socket' is declared here
        |
     47 |     socket.%D0 := bits;
        |     ^^^|^^
        |        `---- type 'SOCKET' has no parts to access
        |
        | Help: keep the handle whole, in a variable of its TYPE
        |
        | Note: a value of a TYPE marked `{transient}` is a handle, whose bits are no parts
    ----'
    [E0305] Error: operator not supported by the type
        ,-[ file:///test0.st:48:13 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     48 |     kept := socket + socket;
        |             ^^^^^^^|^^^^^^^
        |                    `--------- operator '+' cannot be applied to type 'SOCKET'
        |
        | Note: a value of a TYPE marked `{transient}` is a handle, which has no arithmetic: it is compared, with 0 or with its own TYPE
    ----'
    [E0305] Error: operator not supported by the type
        ,-[ file:///test0.st:49:15 ]
        |
      2 | TYPE {transient} SOCKET : UDINT; END_TYPE
        |                  ^^^|^^
        |                     `---- 'SOCKET' is declared here
        |
     49 |     socket := socket + 1;
        |               ^^^^^|^^^^
        |                    `------ operator '+' cannot be applied to type 'SOCKET'
        |
        | Note: a value of a TYPE marked `{transient}` is a handle, which has no arithmetic: it is compared, with 0 or with its own TYPE
    ----'
    [E0810] Error: no matching overload
        ,-[ file:///test0.st:50:13 ]
        |
     12 | FUNCTION Pick : UDINT
        |          ^^|^
        |            `--- overload accepting (UDINT)
        |
     17 | FUNCTION Pick : INT
        |          ^^|^
        |            `--- overload accepting (INT)
        |
     50 |     kept := Pick(x := socket);
        |             ^^|^
        |               `--- no overload of 'Pick' accepts (SOCKET)
    ----'
    ");
}

/// What a handle takes: the literal 0, no handle, in an assignment, a
/// comparison and an initializer, a STRUCT's and an array's too; and a
/// value of its own TYPE, another name of it included, or one a FUNCTION
/// returns. A `{wasm}` body is the one way its bits cross, as rk-bindgen's
/// helpers move a handle in and out of the words of a result.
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

FUNCTION PRIVATE DWORD_TO_SOCKET : SOCKET
VAR_INPUT bits : DWORD; END_VAR
    {wasm 'nop' (params bits) (result DWORD_TO_SOCKET)}
END_FUNCTION

FUNCTION PRIVATE SOCKET_TO_DWORD : DWORD
VAR_INPUT handle : SOCKET; END_VAR
    {wasm 'nop' (params handle) (result SOCKET_TO_DWORD)}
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
    bits := SOCKET_TO_DWORD(socket);
    socket := DWORD_TO_SOCKET(bits);
END_PROGRAM

CONFIGURATION Cfg
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH T : P;
    END_RESOURCE
END_CONFIGURATION"#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"");
}
