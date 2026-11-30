// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The standard output and error of a component: WASI 0.3's, a stream of
//! bytes each, as wasmtime-wasi gives them to a host. `Std.Console` writes
//! to them in ST, over WASI's `write-via-stream` and the component model's
//! stream built-ins, which a scan never waits for.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use rstest::rstest;
use wasmtime_wasi::WasiCtxBuilder;
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};

use super::component_host::{Gate, Plc};

use crate::tests::codegen::{
    STD_CONSOLE, compile_to_mir_and_wasm_as_built, compile_to_mir_and_wasm_as_built_with_libraries,
    with_db,
};

/// A task that writes to both outputs with `Std.Console`: its input's bit
/// 0 is the standard output's REQ, bit 1 the standard error's, and its
/// output says how each block stands, in the bits below.
const WRITER: &str = r#"
    USING Std.Console;

    PROGRAM P
    VAR_EXTERNAL input : DINT; output : DINT; END_VAR
    VAR out : STDOUT; err : STDERR; END_VAR
        out(REQ := input = 1 OR input = 3, IN := 'pump started$N');
        err(REQ := input = 2 OR input = 3, IN := 'pressure is high$N');
        output := 0;
        IF out.DONE THEN output := output + 1; END_IF;
        IF out.BUSY THEN output := output + 2; END_IF;
        IF out.ERROR THEN output := output + 4; END_IF;
        IF err.DONE THEN output := output + 16; END_IF;
        IF err.BUSY THEN output := output + 32; END_IF;
        IF err.ERROR THEN output := output + 64; END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        input AT %ID0 : DINT;
        output AT %QD0 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// How each block stands, in the task's output.
const OUT_DONE: i32 = 1;
const OUT_BUSY: i32 = 2;
const OUT_ERROR: i32 = 4;
const ERR_DONE: i32 = 16;

/// What a host's two outputs received, in the order written.
type Written = Arc<Mutex<Vec<(&'static str, Vec<u8>)>>>;

/// How a host's output behaves.
#[derive(Clone)]
enum Sink {
    /// Takes what it is given, `at_most` bytes at a time.
    Ready {
        name: &'static str,
        at_most: usize,
        written: Written,
    },
    /// Never ready: it takes nothing, and does not say when it will.
    Stalled,
    /// Takes nothing until its gate opens, which wakes the host's write.
    Gated { gate: Arc<Gate>, written: Written },
    /// Lets go of its end at the first write.
    Closed,
}

impl tokio::io::AsyncWrite for Sink {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &*self {
            Sink::Ready {
                name,
                at_most,
                written,
            } => {
                let taken = bytes.len().min(*at_most);
                written
                    .lock()
                    .unwrap()
                    .push((name, bytes[..taken].to_vec()));
                Poll::Ready(Ok(taken))
            }
            Sink::Stalled => Poll::Pending,
            Sink::Gated { gate, written } => {
                if !gate.open.load(std::sync::atomic::Ordering::SeqCst) {
                    *gate.waker.lock().unwrap() = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                written.lock().unwrap().push(("out", bytes.to_vec()));
                Poll::Ready(Ok(bytes.len()))
            }
            Sink::Closed => Poll::Ready(Ok(0)),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl IsTerminal for Sink {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Sink {
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}

/// A component on a host with the two outputs given ([`Plc`]).
fn load(bytes: &[u8], stdout: Sink, stderr: Sink) -> Plc {
    Plc::load(
        bytes,
        WasiCtxBuilder::new().stdout(stdout).stderr(stderr).build(),
    )
}

fn ready(name: &'static str, written: &Written) -> Sink {
    Sink::Ready {
        name,
        at_most: usize::MAX,
        written: written.clone(),
    }
}

/// `source` built with `Std.Console` as the library, as `rk` builds it.
fn component(db: &mut db::RootDatabase, source: &str) -> rk::component::Component {
    let (mir, core) = compile_to_mir_and_wasm_as_built_with_libraries(db, STD_CONSOLE, source);
    wrapped(db, &mir, &core)
}

/// `source` built alone.
fn component_alone(db: &mut db::RootDatabase, source: &str) -> rk::component::Component {
    let (mir, core) = compile_to_mir_and_wasm_as_built(db, source);
    wrapped(db, &mir, &core)
}

/// The component of `mir` and `core`, its WASI imports typed by WASI's
/// packages, as WASI's repository writes them: what a workspace that
/// declares WASI's functions itself ships in its `wit/`.
fn wrapped(db: &db::RootDatabase, mir: &mir::MirModule, core: &[u8]) -> rk::component::Component {
    let mut interfaces = rk::component::interfaces(db, mir).expect("typed interfaces");
    let wasi = crate::tests::utils::wasi_wit();
    interfaces.wit.push(wasi.path().join("wit"));
    rk::component::wrap(core, "plant", &interfaces).expect("the module wraps")
}

fn text(written: &Written) -> Vec<(&'static str, String)> {
    written
        .lock()
        .unwrap()
        .iter()
        .map(|(name, bytes)| (*name, String::from_utf8_lossy(bytes).into_owned()))
        .collect()
}

/// A rising edge of REQ writes the text once, and a host that is ready
/// takes it within the scan: DONE in that scan, for one scan. Each block
/// writes through its own stream, in the order written, scan after scan.
#[rstest]
fn a_scan_writes_to_the_host_s_outputs(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, WRITER).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, ready("out", &written), ready("err", &written));
    let seen: Vec<i32> = [0, 1, 1, 3, 0, 1]
        .into_iter()
        .map(|input| plc.scan(input))
        .collect();
    assert_eq!(seen, [0, OUT_DONE, 0, ERR_DONE, 0, OUT_DONE]);
    assert_eq!(
        text(&written),
        [
            ("out", "pump started\n".to_string()),
            ("err", "pressure is high\n".to_string()),
            ("out", "pump started\n".to_string()),
        ]
    );
}

/// [`WRITER`] with a count that a power cycle keeps: the program's instance
/// lies in the retain band, its two blocks in it, which are not retained.
const WARM_WRITER: &str = r#"
    USING Std.Console;

    PROGRAM P
    VAR_EXTERNAL input : DINT; output : DINT; END_VAR
    VAR out : STDOUT; err : STDERR; END_VAR
    VAR RETAIN scans : DINT; END_VAR
        scans := scans + 1;
        out(REQ := input = 1 OR input = 3, IN := 'pump started$N');
        err(REQ := input = 2 OR input = 3, IN := 'pressure is high$N');
        output := 0;
        IF out.DONE THEN output := output + 1; END_IF;
        IF err.DONE THEN output := output + 16; END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        input AT %ID0 : DINT;
        output AT %QD0 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A warm start gives back what is `RETAIN` and nothing else. A block that
/// wrote before it, and is not retained, starts over in the new instance:
/// what it held of the old one's streams went with it. Once the other
/// block has opened a stream of its own there first, the text still comes
/// out on the block's own output.
#[rstest]
fn a_writer_starts_over_after_a_warm_start(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, WARM_WRITER).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, ready("out", &written), ready("err", &written));
    assert_eq!(plc.scan(1), OUT_DONE);
    assert_eq!(plc.scan(0), 0);
    let retained = plc.save_retain();

    let mut warm = load(&bytes, ready("out", &written), ready("err", &written));
    warm.restore_retain(&retained);
    let seen: Vec<i32> = [2, 0, 1]
        .into_iter()
        .map(|input| warm.scan(input))
        .collect();
    assert_eq!(seen, [ERR_DONE, 0, OUT_DONE]);
    assert_eq!(
        text(&written),
        [
            ("out", "pump started\n".to_string()),
            ("err", "pressure is high\n".to_string()),
            ("out", "pump started\n".to_string()),
        ]
    );
}

/// [`WRITER`] with both blocks retained: what a power cycle keeps of them
/// is what the program asked for, and what they knew of the old instance's
/// streams is transient.
const RETAINED_WRITER: &str = r#"
    USING Std.Console;

    PROGRAM P
    VAR_EXTERNAL input : DINT; output : DINT; END_VAR
    VAR RETAIN out : STDOUT; err : STDERR; END_VAR
        out(REQ := input = 1 OR input = 3, IN := 'pump started$N');
        err(REQ := input = 2 OR input = 3, IN := 'pressure is high$N');
        output := 0;
        IF out.DONE THEN output := output + 1; END_IF;
        IF out.BUSY THEN output := output + 2; END_IF;
        IF out.ERROR THEN output := output + 4; END_IF;
        IF err.DONE THEN output := output + 16; END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        input AT %ID0 : DINT;
        output AT %QD0 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A retained block that wrote before a warm start opens a stream again at
/// its next request, and the program sees nothing of it: the handles it
/// held were the old instance's, and come back as none. The other block,
/// which opened its stream first in the new instance, holds the numbers the
/// first one held before, and each text still comes out on its own output.
#[rstest]
fn a_retained_writer_opens_its_stream_again_after_a_warm_start(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, RETAINED_WRITER).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, ready("out", &written), ready("err", &written));
    assert_eq!(plc.scan(1), OUT_DONE);
    assert_eq!(plc.scan(0), 0);
    let retained = plc.save_retain();

    let mut warm = load(&bytes, ready("out", &written), ready("err", &written));
    warm.restore_retain(&retained);
    let seen: Vec<i32> = [2, 0, 1]
        .into_iter()
        .map(|input| warm.scan(input))
        .collect();
    assert_eq!(seen, [ERR_DONE, 0, OUT_DONE]);
    assert_eq!(
        text(&written),
        [
            ("out", "pump started\n".to_string()),
            ("err", "pressure is high\n".to_string()),
            ("out", "pump started\n".to_string()),
        ]
    );
}

/// A write a warm start cuts ends with ERROR at the first scan after it,
/// and is not written again on its own. ERROR stays TRUE, with REQ still
/// TRUE and once it falls, until the next request, which opens a new stream
/// and writes, once: unlike DONE, which is TRUE in one call only, a program
/// cannot miss it.
#[rstest]
fn a_write_a_new_instance_cuts_ends_with_error(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, RETAINED_WRITER).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, Sink::Stalled, ready("err", &written));
    assert_eq!(plc.scan(1), OUT_BUSY);
    let retained = plc.save_retain();

    let mut warm = load(&bytes, ready("out", &written), ready("err", &written));
    warm.restore_retain(&retained);
    let seen: Vec<i32> = [1, 0, 1]
        .into_iter()
        .map(|input| warm.scan(input))
        .collect();
    assert_eq!(
        seen,
        [OUT_ERROR, OUT_ERROR, OUT_DONE],
        "ERROR from the cut until the next request, nothing sent again before it"
    );
    assert_eq!(text(&written), [("out", "pump started\n".to_string())]);
}

/// A host may take a text a few bytes at a time: the block hands over the
/// rest until it has it all.
#[rstest]
fn a_host_may_take_a_text_in_pieces(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, WRITER).bytes;
    let written = Written::default();
    let pieces = Sink::Ready {
        name: "out",
        at_most: 5,
        written: written.clone(),
    };
    let mut plc = load(&bytes, pieces, ready("err", &written));
    let seen: Vec<i32> = (0..4).map(|_| plc.scan(1)).collect();
    assert_eq!(seen, [OUT_DONE, 0, 0, 0], "all of it within the scan");
    let out: Vec<String> = text(&written)
        .into_iter()
        .filter(|(name, _)| *name == "out")
        .map(|(_, piece)| piece)
        .collect();
    assert_eq!(out, ["pump ", "start", "ed\n"]);
}

/// A scan never waits. A host that takes none of the text leaves the block
/// BUSY, scan after scan, and nothing traps: the other output goes on.
#[rstest]
fn a_host_that_is_not_ready_leaves_the_block_busy(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, WRITER).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, Sink::Stalled, ready("err", &written));
    let seen: Vec<i32> = [1, 1, 1, 3]
        .into_iter()
        .map(|input| plc.scan(input))
        .collect();
    assert_eq!(seen, [OUT_BUSY, OUT_BUSY, OUT_BUSY, OUT_BUSY + ERR_DONE]);
    assert_eq!(text(&written), [("err", "pressure is high\n".to_string())]);
}

/// `source` built with `Std.Console` as the library, its MIR beside the
/// component, for the `move-map` section and the memory's layout.
fn built(db: &mut db::RootDatabase, source: &str) -> (mir::MirModule, Vec<u8>, Vec<u8>) {
    let (mir, core) = compile_to_mir_and_wasm_as_built_with_libraries(db, STD_CONSOLE, source);
    let bytes = wrapped(db, &mir, &core).bytes;
    (mir, core, bytes)
}

/// Each range of `map` read from `old` and written into `new`, a new
/// instance after its `init`: a move, as a host makes it.
fn moved(old: &mut Plc, new: &mut Plc, map: &debug_format::MoveMap) {
    for range in &map.kept {
        let bytes = old
            .read_memory(&[rk::control::Range {
                address: range.addr,
                size: range.size,
            }])
            .expect("a kept range reads");
        new.write_memory(range.addr, &bytes)
            .expect("a kept range writes");
    }
}

/// The calls under way, by the path of the instance that makes each: the
/// words of `map` that are not 0.
fn in_flight(plc: &mut Plc, map: &debug_format::MoveMap) -> Vec<String> {
    let mut paths = Vec::new();
    for word in &map.in_flight {
        let bytes = plc
            .read_memory(&[rk::control::Range {
                address: word.addr,
                size: word.size,
            }])
            .expect("a word reads");
        if bytes.iter().any(|&byte| byte != 0) {
            paths.push(word.path.clone());
        }
    }
    paths
}

/// A move through the control interface, as a host makes it: a new
/// instance, its `init`, then each range of the `move-map` section read
/// from the old instance and written into the new one, at a scan where no
/// call is in flight. An idle STDOUT has none, though its stream is open
/// and its answer awaited. It writes again after the move, on a stream of
/// the new instance, and the program sees nothing of it.
#[rstest]
fn a_move_hands_an_idle_writer_over_to_a_new_instance(mut with_db: db::RootDatabase) {
    let (mir, _, bytes) = built(&mut with_db, WRITER);
    let written = Written::default();
    let mut old = load(&bytes, ready("out", &written), ready("err", &written));
    assert_eq!(old.scan(1), OUT_DONE);
    assert_eq!(old.scan(0), 0);
    assert_eq!(in_flight(&mut old, &mir.move_map), Vec::<String>::new());

    let mut new = load(&bytes, ready("out", &written), ready("err", &written));
    moved(&mut old, &mut new, &mir.move_map);
    let seen: Vec<i32> = [1, 0, 2].into_iter().map(|input| new.scan(input)).collect();
    assert_eq!(seen, [OUT_DONE, 0, ERR_DONE]);
    assert_eq!(
        text(&written),
        [
            ("out", "pump started\n".to_string()),
            ("out", "pump started\n".to_string()),
            ("err", "pressure is high\n".to_string()),
        ]
    );
}

/// `DONE` is TRUE in one call only, a move between two calls too: a write
/// done in the old instance's last scan is not done again in the new one's
/// first, where `REQ` is still held, and the next rising edge writes again.
#[rstest]
fn a_write_done_before_a_move_is_done_once(mut with_db: db::RootDatabase) {
    let (mir, _, bytes) = built(&mut with_db, WRITER);
    let written = Written::default();
    let mut old = load(&bytes, ready("out", &written), ready("err", &written));
    assert_eq!(old.scan(1), OUT_DONE);
    assert_eq!(in_flight(&mut old, &mir.move_map), Vec::<String>::new());

    let mut new = load(&bytes, ready("out", &written), ready("err", &written));
    moved(&mut old, &mut new, &mir.move_map);
    let seen: Vec<i32> = [1, 0, 1].into_iter().map(|input| new.scan(input)).collect();
    assert_eq!(seen, [0, 0, OUT_DONE]);
    assert_eq!(
        text(&written),
        [
            ("out", "pump started\n".to_string()),
            ("out", "pump started\n".to_string()),
        ]
    );
}

/// A write the host has not taken yet is a call in flight: its word is set
/// while the block is BUSY, and back to 0 once the host has all of the
/// text.
#[rstest]
fn a_write_under_way_is_in_flight(mut with_db: db::RootDatabase) {
    let (mir, _, bytes) = built(&mut with_db, WRITER);
    let (gate, written) = (Arc::new(Gate::default()), Written::default());
    let gated = Sink::Gated {
        gate: gate.clone(),
        written: written.clone(),
    };
    let mut plc = load(&bytes, gated, ready("err", &written));
    assert_eq!(plc.scan(1), OUT_BUSY);
    assert_eq!(
        in_flight(&mut plc, &mir.move_map),
        ["Main.out.output.stream.write"]
    );
    gate.open();
    assert_eq!(plc.scan(1), OUT_DONE);
    assert_eq!(in_flight(&mut plc, &mir.move_map), Vec::<String>::new());
}

/// Two new instances that run the same scans hold the same bytes in every
/// variable, the handles they were handed included: the numbers follow the
/// calls, and `init` makes none. A replay that starts at a move relies on
/// it. Each writer keeps the writing end of a stream of its own, and the
/// reading end it handed to `write-via-stream` is the host's: 0 in the
/// writer, whose number the call's future may take.
#[rstest]
fn two_new_instances_hand_out_the_same_numbers(mut with_db: db::RootDatabase) {
    let (mir, core, bytes) = built(&mut with_db, WRITER);
    let written = Written::default();
    let mut first = load(&bytes, ready("out", &written), ready("err", &written));
    let mut second = load(&bytes, ready("out", &written), ready("err", &written));
    for input in [1, 0, 3, 0, 2] {
        assert_eq!(first.scan(input), second.scan(input));
    }
    let variables = |plc: &mut Plc| -> Vec<u8> {
        let (start, end) = (mir::memory::BUILTIN_RESERVED_FLOOR, mir.constants_base);
        (start..end)
            .step_by(1024)
            .flat_map(|address| {
                let size = (end - address).min(1024);
                plc.read_memory(&[rk::control::Range { address, size }])
                    .expect("the variables read")
            })
            .collect()
    };
    assert!(variables(&mut first) == variables(&mut second));

    let info = debug_format::DebugInfo::from_wasm(&core);
    let mut end = |path: &str| {
        let loc = info.resolve(path).expect("the end's symbol");
        let bytes = first
            .read_memory(&[rk::control::Range {
                address: loc.address,
                size: 4,
            }])
            .expect("the end reads");
        u32::from_le_bytes(bytes.try_into().expect("four bytes"))
    };
    let kept = [
        end("Main.out.output.stream.writable"),
        end("Main.err.output.stream.writable"),
    ];
    assert!(
        kept[0] != 0 && kept[1] != 0 && kept[0] != kept[1],
        "each writer holds a stream of its own: {kept:?}"
    );
    let handed = [
        end("Main.out.output.stream.readable"),
        end("Main.err.output.stream.readable"),
    ];
    assert_eq!(handed, [0, 0], "the reading ends are the host's");
}

/// A rising edge while the block is BUSY is ignored: the text being written
/// goes once, DONE comes when the host has taken it, and the edge asked for
/// nothing more.
#[rstest]
fn an_edge_while_busy_is_ignored(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, WRITER).bytes;
    let (gate, written) = (Arc::new(Gate::default()), Written::default());
    let gated = Sink::Gated {
        gate: gate.clone(),
        written: written.clone(),
    };
    let mut plc = load(&bytes, gated, ready("err", &written));
    let held: Vec<i32> = [1, 0, 1].into_iter().map(|input| plc.scan(input)).collect();
    assert_eq!(
        held, [OUT_BUSY; 3],
        "the edge at the third scan, while BUSY"
    );
    gate.open();
    let taken: Vec<i32> = (0..3).map(|_| plc.scan(1)).collect();
    assert_eq!(taken, [OUT_DONE, 0, 0], "DONE once, and no second write");
    assert_eq!(text(&written), [("out", "pump started\n".to_string())]);
}

/// A host that lets go of its end makes the write an ERROR, and every
/// later request one at once: the output stays closed.
#[rstest]
fn a_host_that_lets_go_is_an_error(mut with_db: db::RootDatabase) {
    let bytes = component(&mut with_db, WRITER).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, Sink::Closed, ready("err", &written));
    let seen: Vec<i32> = [1, 1, 0, 1]
        .into_iter()
        .map(|input| plc.scan(input))
        .collect();
    assert_eq!(
        seen, [OUT_ERROR; 4],
        "the ERROR stays until the next request"
    );
    assert_eq!(text(&written), Vec::<(&str, String)>::new());
}

/// `IN` holds 4096 bytes: a longer STRING is cut there, as any input is,
/// and the 4096 go to the host.
#[rstest]
fn a_text_is_cut_at_4096_bytes(mut with_db: db::RootDatabase) {
    let source = format!(
        r#"
        USING Std.Console;

        PROGRAM P
        VAR_EXTERNAL input : DINT; output : DINT; END_VAR
        VAR out : STDOUT; long : STRING[5000] := '{}'; END_VAR
            out(REQ := input = 1, IN := long);
            output := 0;
            IF out.DONE THEN output := 1; END_IF;
        END_PROGRAM

        CONFIGURATION Cfg
        VAR_GLOBAL
            input AT %ID0 : DINT;
            output AT %QD0 : DINT;
        END_VAR
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM Main WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    "#,
        "x".repeat(4500)
    );
    let bytes = component(&mut with_db, &source).bytes;
    let written = Written::default();
    let mut plc = load(&bytes, ready("out", &written), ready("err", &written));
    assert_eq!(plc.scan(1), OUT_DONE);
    let taken: usize = written.lock().unwrap().iter().map(|(_, b)| b.len()).sum();
    assert_eq!(taken, 4096, "what IN holds");
}

/// The world imports the interface of each output, as WASI declares it,
/// when `Std.Console` is built with the program. A module built alone
/// imports neither.
#[rstest]
fn the_world_imports_the_outputs_std_console_writes_to(mut with_db: db::RootDatabase) {
    let component = component(&mut with_db, WRITER);
    assert!(
        component
            .world
            .contains("  import wasi:cli/stdout@0.3.0;\n")
            && component
                .world
                .contains("  import wasi:cli/stderr@0.3.0;\n"),
        "{}",
        component.world
    );
}

#[rstest]
fn a_module_that_writes_nothing_imports_no_output(mut with_db: db::RootDatabase) {
    let quiet = r#"
        {export}
        FUNCTION Twice : INT
        VAR_INPUT n : INT; END_VAR
            Twice := n * 2;
        END_FUNCTION
    "#;
    let component = component_alone(&mut with_db, quiet);
    assert!(!component.world.contains("wasi:cli"), "{}", component.world);
}

/// A task with a stream of its own: its first scan makes the stream and
/// writes 'first', and the next ones pass 'second' to the same block.
const OWN_STREAM: &str = r#"
    {extern 'wasi:cli/stdout@0.3.0' '[stream-new-0]write-via-stream'}
    FUNCTION NEW_STREAM
    VAR_OUTPUT readable : UDINT; writable : UDINT; END_VAR
    END_FUNCTION

    {extern 'wasi:cli/stdout@0.3.0' 'write-via-stream'}
    FUNCTION READS : UDINT
    VAR_INPUT data : UDINT; END_VAR
    END_FUNCTION

    {extern 'wasi:cli/stdout@0.3.0' '[future-drop-readable-1]write-via-stream'}
    FUNCTION DROP_FUTURE
    VAR_INPUT future : UDINT; END_VAR
    END_FUNCTION

    {extern async 'wasi:cli/stdout@0.3.0' '[stream-write-0]write-via-stream'}
    FUNCTION_BLOCK STREAM_WRITE
    VAR_INPUT stream : UDINT; data : STRING[16]; END_VAR
    VAR_OUTPUT DONE : BOOL; written : UDINT; closed : BOOL; END_VAR
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL output : DINT; END_VAR
    VAR open : BOOL; reading : UDINT; writing : UDINT; write : STREAM_WRITE; END_VAR
        IF NOT open THEN
            NEW_STREAM(readable => reading, writable => writing);
            DROP_FUTURE(future := READS(data := reading));
            open := TRUE;
            write(stream := writing, data := 'first');
        ELSE
            write(stream := writing, data := 'second');
        END_IF;
        IF write.DONE THEN
            output := output + 1;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL output AT %QD0 : DINT; END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A new stream's two ends come back as the FUNCTION's two outputs, and a
/// stream write copies the bytes it started with: while the host holds the
/// copy, the calls of the block pass another text, which they leave in
/// their arguments, and the host reads the first.
#[rstest]
fn a_stream_write_copies_the_bytes_it_started_with(mut with_db: db::RootDatabase) {
    let bytes = component_alone(&mut with_db, OWN_STREAM).bytes;
    let gate = Arc::new(Gate::default());
    let written = Written::default();
    let out = Sink::Gated {
        gate: gate.clone(),
        written: written.clone(),
    };
    let mut plc = load(&bytes, out, ready("err", &written));
    let held: Vec<i32> = (0..3).map(|_| plc.scan(0)).collect();
    assert_eq!(held, [0, 0, 0], "the host holds the copy");
    gate.open();
    for _ in 0..3 {
        plc.scan(0);
    }
    let texts = text(&written);
    assert_eq!(
        texts.first(),
        Some(&("out", "first".to_string())),
        "{texts:?}"
    );
}
