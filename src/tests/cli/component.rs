// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! A built module wrapped into a component, run as a component host runs
//! it: through the control interface, with nothing but its typed functions
//! to call.

use debug_format::test_manifest::{TEST_MANIFEST_SECTION, TestManifest};
use rstest::rstest;
use wasmtime::component::{Component, Instance, Linker, TypedFunc};

use rk::control::{MemoryError, Range, ScanError, TestError, TestState};

use crate::tests::codegen::{
    STD_TIMERS, compile_to_mir_and_wasm_as_built, compile_to_wasm_as_built, compile_with_libraries,
    expect_section, with_db,
};
use crate::tests::utils::{package_binary, stdlib_wit};

const CONTROL: &str = debug_format::wit::CONTROL_INTERFACE;

/// The interface the `{export}` FUNCTIONs are in: the project's name, and
/// `plc` for these tests, which have no project.
const EXPORTS: &str = "plc";

/// A task that divides by its input.
const DIVIDER: &str = r#"
    PROGRAM P
    VAR_EXTERNAL input : DINT; output : DINT; END_VAR
        output := 1000 / input;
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

fn engine() -> wasmtime::Engine {
    let mut config = wasmtime::Config::new();
    config.wasm_exceptions(true);
    wasmtime::Engine::new(&config).expect("an engine")
}

/// A component instantiated, its imports trapping.
struct Plc {
    store: wasmtime::Store<()>,
    instance: Instance,
}

impl Plc {
    fn load(bytes: &[u8]) -> Self {
        Self::load_with(bytes, |_| {})
    }

    /// [`Plc::load`] with `wire` defining host functions first: the
    /// imports it leaves undefined trap.
    fn load_with(bytes: &[u8], wire: impl FnOnce(&mut Linker<()>)) -> Self {
        let engine = engine();
        let component = Component::new(&engine, bytes).expect("a valid component");
        let mut linker = Linker::<()>::new(&engine);
        wire(&mut linker);
        linker
            .define_unknown_imports_as_traps(&component)
            .expect("its imports stubbed");
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = linker
            .instantiate(&mut store, &component)
            .expect("the component instantiates");
        Self { store, instance }
    }

    fn func<P, R>(&mut self, name: &str) -> TypedFunc<P, R>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower,
        R: wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        self.function_of(CONTROL, name)
    }

    /// The function `name` of the interface the component exports as
    /// `interface`, typed as the caller says: a type the WIT does not give
    /// it is refused here.
    fn function_of<P, R>(&mut self, interface: &str, name: &str) -> TypedFunc<P, R>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower,
        R: wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        let exported = self
            .instance
            .get_export_index(&mut self.store, None, interface)
            .unwrap_or_else(|| panic!("the component exports `{interface}`"));
        let func = self
            .instance
            .get_export_index(&mut self.store, Some(&exported), name)
            .unwrap_or_else(|| panic!("the interface has `{name}`"));
        self.instance
            .get_typed_func::<P, R>(&mut self.store, &func)
            .unwrap_or_else(|e| panic!("`{name}`: {e}"))
    }

    /// Calls the `{export}` FUNCTION a host knows as `name`.
    fn call<P, T>(&mut self, name: &str, params: P) -> Result<T, String>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower,
        (Result<T, String>,): wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        let function = self.function_of::<P, (Result<T, String>,)>(EXPORTS, name);
        function
            .call(&mut self.store, params)
            .unwrap_or_else(|e| panic!("`{name}` trapped: {e:#}"))
            .0
    }

    fn init(&mut self) -> Result<(), String> {
        let init = self.func::<(), (Result<(), String>,)>("init");
        init.call(&mut self.store, ()).expect("init returns").0
    }

    fn run_task(&mut self, task: u32, inputs: &[u8]) -> Result<Vec<u8>, ScanError> {
        let run = self.func::<(u32, &[u8]), (Result<Vec<u8>, ScanError>,)>("run-task");
        run.call(&mut self.store, (task, inputs))
            .expect("run-task returns")
            .0
    }

    fn run_test(&mut self, test: u32) -> Result<TestState, TestError> {
        let run = self.func::<(u32,), (Result<TestState, TestError>,)>("run-test");
        run.call(&mut self.store, (test,))
            .expect("run-test returns")
            .0
    }

    fn save_retain(&mut self) -> Vec<u8> {
        let save = self.func::<(), (Vec<u8>,)>("save-retain");
        save.call(&mut self.store, ())
            .expect("save-retain returns")
            .0
    }

    fn restore_retain(&mut self, retained: &[u8]) {
        let restore = self.func::<(&[u8],), ()>("restore-retain");
        restore
            .call(&mut self.store, (retained,))
            .expect("restore-retain returns");
    }

    fn read_memory(&mut self, ranges: &[Range]) -> Result<Vec<u8>, MemoryError> {
        let read = self.func::<(&[Range],), (Result<Vec<u8>, MemoryError>,)>("read-memory");
        read.call(&mut self.store, (ranges,))
            .expect("read-memory returns")
            .0
    }

    fn write_memory(&mut self, address: u32, bytes: &[u8]) -> Result<(), MemoryError> {
        let write = self.func::<(u32, &[u8]), (Result<(), MemoryError>,)>("write-memory");
        write
            .call(&mut self.store, (address, bytes))
            .expect("write-memory returns")
            .0
    }
}

/// The range a variable takes, as `debug-symbols` gives it.
fn range_of(info: &debug_format::DebugInfo, path: &str) -> Range {
    let symbol = info
        .symbol(path)
        .unwrap_or_else(|| panic!("the symbols have {path}"));
    Range {
        address: symbol.address,
        size: symbol.size,
    }
}

/// A program that counts its scans, says when it passed a limit, and keeps
/// a note of 64 bytes. Its sixteen bytes of inputs give the scratch area a
/// size.
const COUNTER: &str = r#"
    PROGRAM P
    VAR_EXTERNAL over : DINT; END_VAR
    VAR count : DINT; limit : DINT := 3; note : STRING[60]; END_VAR
        count := count + 1;
        note := 'counting';
        IF count > limit THEN over := 1; ELSE over := 0; END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        a AT %ID0 : DINT;
        b AT %ID4 : DINT;
        c AT %ID8 : DINT;
        d AT %ID12 : DINT;
        over AT %QD0 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// `wasm` wrapped, with no function of its own to type: what it imports of
/// WASI's, the standard library's, typed by Std's WIT folder.
fn wrap(wasm: &[u8]) -> rk::component::Component {
    let interfaces = rk::component::Interfaces {
        wit: vec![stdlib_wit()],
        ..Default::default()
    };
    rk::component::wrap(wasm, "plant", &interfaces).expect("the module wraps")
}

/// `source` built and wrapped, the imports of its plain modules typed from
/// its MIR, WASI's by WASI's packages as WASI's repository writes them, and
/// the host's packages these tests name by [`HOST_PACKAGES`]: what a
/// workspace that declares such functions itself ships in its `wit/`.
fn build(db: &mut db::RootDatabase, source: &str) -> Result<rk::component::Component, String> {
    let host = host_packages();
    let wasi = crate::tests::utils::wasi_wit();
    built_with(
        db,
        source,
        vec![wasi.path().join("wit"), host.path().join("wit")],
    )
}

/// The host's own packages the tests import from, each file as a library
/// ships it under its `wit/deps/`: rk writes the WIT of a plain module's
/// interface only, and a package's is its own.
const HOST_PACKAGES: &[(&str, &str)] = &[
    (
        "acme-display/text.wit",
        "package acme:display@1.0.0;

interface text {
    show: func(line: string, marker: char, delay: s32) -> bool;
}
",
    ),
    (
        "acme-drive/axis.wit",
        "package acme:drive@1.0.0;

interface axis {
    record position-outputs {
        counts: s32,
    }
    position: func() -> position-outputs;
}
",
    ),
    (
        "acme-list/stream.wit",
        "package acme:%list@1.0.0;

interface %stream {
    %type: func(%list: s16) -> s16;
}
",
    ),
];

/// A library holding [`HOST_PACKAGES`] in its `wit/deps/`.
fn host_packages() -> tempfile::TempDir {
    let library = tempfile::tempdir().expect("a library");
    for (path, text) in HOST_PACKAGES {
        let path = library.path().join("wit/deps").join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::fs::write(path, text).expect("a file");
    }
    library
}

/// A scan through the component: the inputs in, the outputs out.
#[rstest]
fn a_component_runs_its_tasks(mut with_db: db::RootDatabase) {
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, DIVIDER));
    let mut plc = Plc::load(&component.bytes);
    assert_eq!(plc.init(), Ok(()));
    let outputs = plc.run_task(0, &4i32.to_le_bytes()).expect("the scan runs");
    assert_eq!(outputs, 250i32.to_le_bytes());
}

/// A host that has only the component finds each address in the lists
/// `run-task` takes and returns by the located map, which the component
/// carries: a value written at an input's offset is the one the program
/// reads, the one at an output's offset is the one it wrote, and the map
/// says how long the inputs are. The addresses' numbers are not offsets.
#[rstest]
fn a_host_finds_each_address_in_the_lists_by_the_located_map(mut with_db: db::RootDatabase) {
    let source = r#"
        PROGRAM P
        VAR_EXTERNAL a : DINT; b : DINT; total : DINT; big : BOOL; END_VAR
            total := a + b;
            big := total > 10;
        END_PROGRAM

        CONFIGURATION Cfg
        VAR_GLOBAL
            a     AT %ID8    : DINT;
            b     AT %ID20   : DINT;
            total AT %QD4    : DINT;
            big   AT %QX12.0 : BOOL;
        END_VAR
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM P1 WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    "#;
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, source));
    let map = debug_format::LocatedMap::from_msgpack(expect_section(
        &component.bytes,
        debug_format::LOCATED_MAP_SECTION,
    ))
    .expect("the map decodes");
    let at = |address: &str| {
        let entry = map
            .entries
            .iter()
            .find(|e| e.address == address)
            .unwrap_or_else(|| panic!("the map has {address}"));
        entry.offset.expect("an offset") as usize..(entry.offset.unwrap() + entry.size) as usize
    };
    let size = |area| map.area_size(area).expect("the area's size") as usize;

    let mut inputs = vec![0; size(debug_format::LocatedArea::Input)];
    inputs[at("%ID8")].copy_from_slice(&7i32.to_le_bytes());
    inputs[at("%ID20")].copy_from_slice(&5i32.to_le_bytes());
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    let outputs = plc.run_task(0, &inputs).expect("the scan runs");
    assert_eq!(outputs.len(), size(debug_format::LocatedArea::Output));
    assert_eq!(outputs[at("%QD4")], 12i32.to_le_bytes());
    assert_eq!(outputs[at("%QX12.0")][0], 1, "TRUE");
}

/// A host finds each retained value in the list `save-retain` returns by
/// the retain map's offsets, and gives the list back whole to a new
/// instance.
#[rstest]
fn a_host_finds_each_retained_value_by_the_retain_map(mut with_db: db::RootDatabase) {
    let source = r#"
        PROGRAM P
        VAR RETAIN hours : DINT; starts : DINT; END_VAR
            starts := starts + 1;
            hours := 40;
        END_PROGRAM

        CONFIGURATION Cfg
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM P1 WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    "#;
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, source));
    let map = debug_format::RetainMap::from_msgpack(expect_section(
        &component.bytes,
        debug_format::RETAIN_MAP_SECTION,
    ))
    .expect("the map decodes");
    let value = |saved: &[u8], path: &str| {
        let range = map
            .ranges
            .iter()
            .find(|r| r.path == path)
            .unwrap_or_else(|| panic!("the map has {path}"));
        let at = range.offset.expect("an offset") as usize;
        i32::from_le_bytes(saved[at..at + 4].try_into().unwrap())
    };

    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    plc.run_task(0, &[]).unwrap();
    plc.run_task(0, &[]).unwrap();
    let saved = plc.save_retain();
    assert_eq!(Some(saved.len() as u32), map.size);
    assert_eq!(value(&saved, "P1.starts"), 2);
    assert_eq!(value(&saved, "P1.hours"), 40);

    // A power cycle: a new instance, the list given back, one more scan.
    let mut warm = Plc::load(&component.bytes);
    warm.init().unwrap();
    warm.restore_retain(&saved);
    warm.run_task(0, &[]).unwrap();
    assert_eq!(value(&warm.save_retain(), "P1.starts"), 3);
}

/// A host reads any variable between two scans, at the address and size
/// `debug-symbols` gives it, and forces one: the next scan finds the value
/// it wrote. Several ranges come back one after the other.
#[rstest]
fn a_host_reads_and_forces_a_variable_between_scans(mut with_db: db::RootDatabase) {
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, COUNTER));
    let info = debug_format::DebugInfo::from_wasm(&component.bytes);
    let (count, limit) = (range_of(&info, "Main.count"), range_of(&info, "Main.limit"));
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    let inputs = [0; 16];
    plc.run_task(0, &inputs).unwrap();
    assert_eq!(plc.run_task(0, &inputs).unwrap(), 0i32.to_le_bytes());

    // One range fits beside itself in the scratch area; two do not, and come
    // back from past it.
    assert_eq!(plc.read_memory(&[count]), Ok(2i32.to_le_bytes().to_vec()));
    assert_eq!(
        plc.read_memory(&[count, limit]),
        Ok([2i32.to_le_bytes(), 3i32.to_le_bytes()].concat())
    );
    assert_eq!(plc.read_memory(&[]), Ok(Vec::new()));

    plc.write_memory(limit.address, &1i32.to_le_bytes())
        .unwrap();
    assert_eq!(
        plc.run_task(0, &inputs).unwrap(),
        1i32.to_le_bytes(),
        "the third scan passed the limit the host wrote"
    );
    assert_eq!(plc.read_memory(&[limit]), Ok(1i32.to_le_bytes().to_vec()));
}

/// A task holding more variables than the scratch area takes in one call:
/// 25 000 samples, 100 000 bytes, which it fills at an input of 1.
const SAMPLES: &str = r#"
    PROGRAM P
    VAR_EXTERNAL input : DINT; output : DINT; END_VAR
    VAR samples : ARRAY[0..24999] OF DINT; i : DINT; END_VAR
        IF input = 1 THEN
            FOR i := 0 TO 24999 DO
                samples[i] := i;
            END_FOR;
        END_IF;
        output := samples[12345] + samples[24999];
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

/// A move of a program larger than the scratch area: the `move-map`
/// section gives its variables in ranges of 32 KiB at most, each read with
/// one call of `read-memory` and written with one of `write-memory`, and the
/// new instance goes on with the samples the old one took.
#[rstest]
fn a_move_takes_a_large_array_over_a_range_a_call(mut with_db: db::RootDatabase) {
    let (mir, wasm) = compile_to_mir_and_wasm_as_built(&mut with_db, SAMPLES);
    let map = &mir.move_map;
    assert!(
        map.kept.len() > 3
            && map
                .kept
                .iter()
                .all(|range| range.size <= debug_format::MOVE_RANGE_MAX),
        "the samples in ranges of 32 KiB at most"
    );
    let component = wrap(&wasm);
    let output =
        |outputs: Vec<u8>| i32::from_le_bytes(outputs[..4].try_into().expect("four bytes"));
    let mut old = Plc::load(&component.bytes);
    old.init().unwrap();
    assert_eq!(
        output(old.run_task(0, &1i32.to_le_bytes()).unwrap()),
        12345 + 24999
    );

    let mut new = Plc::load(&component.bytes);
    new.init().unwrap();
    for range in &map.kept {
        let bytes = old
            .read_memory(&[Range {
                address: range.addr,
                size: range.size,
            }])
            .expect("a kept range reads in one call");
        new.write_memory(range.addr, &bytes)
            .expect("a kept range writes in one call");
    }
    assert_eq!(
        output(new.run_task(0, &0i32.to_le_bytes()).unwrap()),
        12345 + 24999
    );
}

/// A read past the end of the memory and a write outside the variables are
/// errors, which leave the component running. The variables end where the
/// string literals start: their last byte can be written, the next cannot,
/// and neither can the builtins' memory before them.
#[rstest]
fn what_a_host_may_not_read_or_write_is_an_error(mut with_db: db::RootDatabase) {
    let (mir, wasm) = compile_to_mir_and_wasm_as_built(&mut with_db, COUNTER);
    assert!(!mir.string_data.is_empty(), "the program has a literal");
    let component = wrap(&wasm);
    let info = debug_format::DebugInfo::from_wasm(&component.bytes);
    let count = range_of(&info, "Main.count");
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();

    let past_the_end = Range {
        address: u32::MAX - 3,
        size: 8,
    };
    assert_eq!(
        plc.read_memory(&[count, past_the_end]),
        Err(MemoryError::OutsideMemory(1)),
        "the second range, by its place in the list"
    );

    let refused = Err(MemoryError::OutsideVariables);
    let end = mir.memory_layout.total_size();
    assert_eq!(plc.write_memory(end - 1, &[0]), Ok(()), "the last byte");
    assert_eq!(plc.write_memory(end - 1, &[0, 0]), refused, "one past it");
    assert_eq!(plc.write_memory(end, &[0]), refused, "a string literal");
    assert_eq!(
        plc.write_memory(mir::memory::BUILTIN_RESERVED_FLOOR - 1, &[0]),
        refused,
        "the builtins' memory"
    );
    assert_eq!(plc.write_memory(u32::MAX, &[0]), refused);

    assert!(
        plc.run_task(0, &[0; 16]).is_ok(),
        "the component still runs"
    );
}

/// A namespace's constant held in memory, a STRUCT, is the module's own
/// data, as its string literals are: a host reads the value `init` gave it,
/// and writes none of it. Its cell is past the variables, where
/// `write-memory` stops, and no symbol names it.
#[rstest]
fn a_host_reads_a_constant_and_writes_none(mut with_db: db::RootDatabase) {
    let source = "
        TYPE Point : STRUCT x : INT; y : INT; END_STRUCT; END_TYPE
        VAR_CONSTANT
            ORIGIN : Point := (x := 1, y := 2);
        END_VAR
        PROGRAM P
        VAR y : INT; END_VAR
            y := ORIGIN.y;
        END_PROGRAM
        CONFIGURATION Cfg
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM Main WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    ";
    let (mir, wasm) = compile_to_mir_and_wasm_as_built(&mut with_db, source);
    let cell = mir
        .memory_layout
        .allocations
        .iter()
        .find(|a| a.kind == mir::memory::MirAllocKind::Constant)
        .expect("ORIGIN has a cell");
    assert!(cell.address >= mir.constants_base, "past the variables");
    let component = wrap(&wasm);
    let info = debug_format::DebugInfo::from_wasm(&component.bytes);
    assert!(info.symbol(".ORIGIN").is_none() && info.symbol("ORIGIN").is_none());
    let y = range_of(&info, "Main.y");
    assert!(y.address < mir.constants_base);
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();

    let origin = Range {
        address: cell.address,
        size: 4,
    };
    assert_eq!(plc.read_memory(&[origin]), Ok(vec![1, 0, 2, 0]));
    let refused = Err(MemoryError::OutsideVariables);
    assert_eq!(plc.write_memory(cell.address, &[9, 0]), refused);
    assert_eq!(plc.write_memory(mir.constants_base, &[0]), refused);
    assert_eq!(plc.write_memory(y.address, &[5, 0]), Ok(()), "a variable");
    assert_eq!(plc.read_memory(&[origin]), Ok(vec![1, 0, 2, 0]));
}

/// The constants among the variables are refused too: a configuration's
/// `VAR_GLOBAL CONSTANT`, a PROGRAM's `VAR CONSTANT`, and a block's CONSTANT
/// member, in an instance and in each element of an array of them. The
/// variables beside them are written, and a constant is still read.
#[rstest]
fn a_host_writes_no_constant_among_the_variables(mut with_db: db::RootDatabase) {
    let source = "
        FUNCTION_BLOCK Motor
        VAR CONSTANT TOP : INT := 100; END_VAR
        VAR speed : INT; END_VAR
            speed := TOP;
        END_FUNCTION_BLOCK
        PROGRAM P
        VAR CONSTANT LIMIT : DINT := 7; END_VAR
        VAR count : DINT; m : Motor; ms : ARRAY[0..1] OF Motor; END_VAR
            count := LIMIT;
            m();
        END_PROGRAM
        CONFIGURATION Cfg
            VAR_GLOBAL CONSTANT SCALE : DINT := 3; END_VAR
            VAR_GLOBAL g : DINT; END_VAR
            RESOURCE Res ON CPU
                TASK T(INTERVAL := T#10ms, PRIORITY := 1);
                PROGRAM Main WITH T : P;
            END_RESOURCE
        END_CONFIGURATION
    ";
    let (_mir, wasm) = compile_to_mir_and_wasm_as_built(&mut with_db, source);
    let component = wrap(&wasm);
    let info = debug_format::DebugInfo::from_wasm(&component.bytes);
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();

    // A path's bytes, an element's through its array's descriptor.
    let place = |path: &str| {
        let at = info
            .resolve(path)
            .unwrap_or_else(|| panic!("the symbols have {path}"));
        Range {
            address: at.address,
            size: at.size,
        }
    };
    let refused = Err(MemoryError::OutsideVariables);
    for constant in [
        "SCALE",
        "Main.LIMIT",
        "Main.m.TOP",
        "Main.ms[0].TOP",
        "Main.ms[1].TOP",
    ] {
        let range = place(constant);
        let bytes = vec![0; range.size as usize];
        assert_eq!(
            plc.write_memory(range.address, &bytes),
            refused,
            "{constant}"
        );
        // Its last byte alone too.
        let last = range.address + range.size - 1;
        assert_eq!(
            plc.write_memory(last, &[0]),
            refused,
            "{constant}'s last byte"
        );
    }
    for variable in ["g", "Main.count", "Main.m.speed", "Main.ms[1].speed"] {
        let range = place(variable);
        let bytes = vec![0; range.size as usize];
        assert_eq!(
            plc.write_memory(range.address, &bytes),
            Ok(()),
            "{variable}"
        );
    }
    assert_eq!(
        plc.read_memory(&[place("Main.LIMIT")]),
        Ok(7i32.to_le_bytes().to_vec())
    );
}

/// A read lands in the scratch area, after its ranges. Each range of 4 and
/// 64 bytes takes 8 of the list, so a list written over its own ranges
/// would read garbage. A read larger than the area is `too-large`, the
/// memory being as large as the module was built: the component goes on,
/// and reads again.
#[rstest]
fn a_read_larger_than_the_scratch_area_is_too_large(mut with_db: db::RootDatabase) {
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, COUNTER));
    let info = debug_format::DebugInfo::from_wasm(&component.bytes);
    let (count, note) = (range_of(&info, "Main.count"), range_of(&info, "Main.note"));
    assert_eq!(note.size, 64, "a length of 4 bytes and 60 characters");
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    plc.run_task(0, &[0; 16]).unwrap();
    let alone = plc.read_memory(&[note]).expect("the note alone");
    assert_eq!(&alone[4..12], b"counting");

    let ranges: Vec<Range> = (0..500).flat_map(|_| [count, note]).collect();
    let bytes = plc.read_memory(&ranges).expect("the read");
    assert_eq!(bytes.len(), 500 * (4 + 64));
    for pair in bytes.chunks(4 + 64) {
        assert_eq!(&pair[..4], 1i32.to_le_bytes());
        assert_eq!(&pair[4..], alone.as_slice());
    }

    let ranges: Vec<Range> = (0..2_000).flat_map(|_| [count, note]).collect();
    assert_eq!(plc.read_memory(&ranges), Err(MemoryError::TooLarge));

    plc.run_task(0, &[0; 16]).unwrap();
    assert_eq!(plc.read_memory(&[count]), Ok(2i32.to_le_bytes().to_vec()));
}

/// A list a host passes lands in the scratch area first, which holds the
/// input area, the retain area, and a page more at least. Inputs a page
/// longer than their sixteen bytes are copied as far as the area holds, and
/// the scan runs. Inputs, or a retain image, longer than the scratch trap:
/// the memory never grows, and the component takes no call after a trap.
#[rstest]
fn a_list_past_the_scratch_area_traps(mut with_db: db::RootDatabase) {
    const PAGE: usize = 65536;
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, COUNTER));
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    plc.run_task(0, &vec![0u8; 16 + PAGE])
        .expect("a page past the input area");

    let run = plc.func::<(u32, &[u8]), (Result<Vec<u8>, ScanError>,)>("run-task");
    let too_long = vec![0u8; 64 * PAGE];
    assert!(
        run.call(&mut plc.store, (0, &too_long)).is_err(),
        "inputs past the scratch trap"
    );
    let init = plc.func::<(), (Result<(), String>,)>("init");
    assert!(
        init.call(&mut plc.store, ()).is_err(),
        "the component takes no call after a trap"
    );

    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    let restore = plc.func::<(&[u8],), ()>("restore-retain");
    assert!(
        restore.call(&mut plc.store, (&too_long,)).is_err(),
        "a retain image past the scratch traps"
    );
}

/// A release build reads and writes its memory too: a production host
/// watches its variables. Its addresses are the debug build's.
#[rstest]
fn a_release_build_reads_and_writes_its_memory(mut with_db: db::RootDatabase) {
    let (mir, debug) = compile_to_mir_and_wasm_as_built(&mut with_db, COUNTER);
    let release =
        wasm_codegen::generate_wasm_profile(&with_db, &mir, wasm_codegen::Profile::Release)
            .finish();
    let info = debug_format::DebugInfo::from_wasm(&debug);
    let limit = range_of(&info, "Main.limit");
    let mut plc = Plc::load(&wrap(&release).bytes);
    plc.init().unwrap();
    plc.write_memory(limit.address, &0i32.to_le_bytes())
        .unwrap();
    assert_eq!(plc.run_task(0, &[0; 16]).unwrap(), 1i32.to_le_bytes());
    assert_eq!(plc.read_memory(&[limit]), Ok(0i32.to_le_bytes().to_vec()));
}

/// A division by zero in a scan is an error the host reads, and the next
/// scan runs: the exception stopped at the interface, nothing trapped, and
/// the component's store is not locked.
#[rstest]
fn a_raise_leaves_the_component_running(mut with_db: db::RootDatabase) {
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, DIVIDER));
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    assert_eq!(
        plc.run_task(0, &0i32.to_le_bytes()),
        Err(ScanError::Raised("division by zero".to_string()))
    );
    assert_eq!(
        plc.run_task(0, &8i32.to_le_bytes()),
        Ok(125i32.to_le_bytes().to_vec())
    );
    assert_eq!(plc.run_task(1, &[]), Err(ScanError::NoSuchTask));
}

/// A module that cannot raise has no exception to catch, and runs the same.
#[rstest]
fn a_module_that_cannot_raise_wraps_too(mut with_db: db::RootDatabase) {
    let source = DIVIDER.replace("1000 / input", "input + 1");
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, &source));
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    assert_eq!(
        plc.run_task(0, &41i32.to_le_bytes()),
        Ok(42i32.to_le_bytes().to_vec())
    );
}

/// A host reads a raised message as WIT's `string`, which is UTF-8. One
/// that is not, cut inside a character when it was caught into a short
/// STRING, or holding a `$hh` byte that starts none, reaches the host cut
/// before that byte, as the error of the scan or of the call, and the next
/// one runs: nothing trapped at the boundary, which would lock the store.
#[rstest]
fn a_message_that_is_not_utf8_reaches_the_host_cut(mut with_db: db::RootDatabase) {
    let source = r#"
        PROGRAM P
        VAR_EXTERNAL input : DINT; output : DINT; END_VAR
        VAR why : STRING[2]; END_VAR
            IF input = 1 THEN
                __TRY
                    __RAISE('aé');
                __CATCH(why)
                __END_TRY;
                __RAISE(why);
            END_IF;
            output := input;
        END_PROGRAM

        {export}
        FUNCTION Refuse : DINT
        VAR_INPUT n : DINT; END_VAR
            IF n = 1 THEN
                __RAISE('ab$C3cd');
            END_IF;
            Refuse := n;
        END_FUNCTION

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
    let component = build(&mut with_db, source).expect("the module wraps");
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    assert_eq!(
        plc.run_task(0, &1i32.to_le_bytes()),
        Err(ScanError::Raised("a".to_string()))
    );
    assert_eq!(
        plc.run_task(0, &5i32.to_le_bytes()),
        Ok(5i32.to_le_bytes().to_vec())
    );
    assert_eq!(plc.call::<_, i32>("refuse", (1i32,)), Err("ab".to_string()));
    assert_eq!(plc.call("refuse", (2i32,)), Ok(2i32));
}

/// A test runs through the component in a debug build.
#[rstest]
fn a_component_runs_its_tests(mut with_db: db::RootDatabase) {
    let source = r#"
        {test}
        FUNCTION test_fails
            __RAISE('pump stuck');
        END_FUNCTION
    "#;
    let component = wrap(&compile_to_wasm_as_built(&mut with_db, source));
    let mut plc = Plc::load(&component.bytes);
    assert_eq!(
        plc.run_test(0),
        Err(TestError::Failed("pump stuck".to_string()))
    );
    assert_eq!(plc.run_test(1), Err(TestError::NoSuchTest));
}

/// The component is named after the project, as a file name: a character
/// a file name cannot hold becomes `_`, and a name with nothing left is
/// `plc`.
#[test]
fn the_component_is_named_after_the_project() {
    let built = std::path::Path::new("build");
    let debug =
        |project| rk::compiler::component_path(built, wasm_codegen::Profile::Debug, project);
    assert_eq!(debug("Plant_A"), built.join("debug").join("Plant_A.wasm"));
    assert_eq!(
        debug("line 2/east"),
        built.join("debug").join("line_2_east.wasm")
    );
    assert_eq!(debug(".."), built.join("debug").join("plc.wasm"));
    assert_eq!(
        rk::compiler::component_path(built, wasm_codegen::Profile::Release, "Plant_A"),
        built.join("release").join("Plant_A.wasm")
    );
    // `rk test` builds a module of its own, which lands beside them.
    assert_eq!(
        rk::compiler::test_component_path(built, None, "Plant_A"),
        built.join("test").join("Plant_A.wasm")
    );
    assert_eq!(
        rk::compiler::test_component_path(built, Some("z"), "Plant_A"),
        built.join("test-Oz").join("Plant_A.wasm")
    );
}

/// The world imports each WASI interface the module calls, as the standard
/// library's WIT folder declares it, and exports the control interface.
#[rstest]
fn the_world_imports_what_the_module_calls(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'wasi:clocks/monotonic-clock@0.3.0' 'now'}
        FUNCTION now : LINT
        END_FUNCTION

        {export}
        FUNCTION Stamp : LINT
            Stamp := now();
        END_FUNCTION
    "#;
    let component = built_with(&mut with_db, source, vec![stdlib_wit()]).expect("the module wraps");
    assert!(
        component
            .world
            .contains("import wasi:clocks/monotonic-clock@0.3.0;"),
        "{}",
        component.world
    );
    assert!(component.world.contains(&format!("export {CONTROL};")));

    let engine = engine();
    let loaded = Component::new(&engine, &component.bytes).expect("a valid component");
    let ty = loaded.component_type();
    let imports: Vec<&str> = ty.imports(&engine).map(|(name, _)| name).collect();
    assert_eq!(imports, ["wasi:clocks/monotonic-clock@0.3.0"]);
    let exports: Vec<&str> = ty.exports(&engine).map(|(name, _)| name).collect();
    assert_eq!(exports, [CONTROL, EXPORTS]);
}

/// A module whose import names an interface at a version no WIT folder
/// ships is refused, the interface named, and the version shipped: the
/// standard library's folder ships WASI's clocks at the release it imports.
#[rstest]
fn an_import_at_another_version_is_refused(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'wasi:clocks/monotonic-clock@0.2.6' 'now'}
        FUNCTION now : LINT
        END_FUNCTION

        {export}
        FUNCTION Stamp : LINT
            Stamp := now();
        END_FUNCTION
    "#;
    let refused = built_with(&mut with_db, source, vec![stdlib_wit()])
        .err()
        .expect("the module is refused");
    assert_eq!(
        refused,
        "the module imports `wasi:clocks/monotonic-clock@0.2.6`, and a WIT folder ships the \
         package as `wasi:clocks@0.3.0`, at another version"
    );
}

/// The files of a WIT package, written into the folder `dir`.
fn ship(dir: &std::path::Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).expect("a folder");
    for (name, text) in files {
        std::fs::write(dir.join(name), text).expect("a file");
    }
}

/// `source` built, wrapped with the WIT `folders` hold.
fn built_with(
    db: &mut db::RootDatabase,
    source: &str,
    folders: Vec<std::path::PathBuf>,
) -> Result<rk::component::Component, String> {
    let (mir, wasm) = compile_to_mir_and_wasm_as_built(db, source);
    let mut interfaces = rk::component::interfaces(db, &mir)?;
    interfaces.wit = folders;
    rk::component::wrap(&wasm, "plant", &interfaces)
}

/// A drive's package, as a library ships it.
const DRIVE: &str = "/// A drive.
package example:drive@0.1.0;

interface axis {
    /// Where the axis stands.
    position: func() -> u32;
}
";

/// A module that reads the drive's axis.
const READS_THE_AXIS: &str = r#"
    {extern 'example:drive/axis@0.1.0' 'position'}
    FUNCTION Position : UDINT
    END_FUNCTION

    {export}
    FUNCTION Where : UDINT
        Where := Position();
    END_FUNCTION
"#;

/// An import from a package a library ships in its `wit/` folder is typed
/// by that WIT, and not one written from the declaration. The folder's
/// other files, its license, are not read as WIT.
#[rstest]
fn a_library_s_wit_types_its_package(mut with_db: db::RootDatabase) {
    let library = tempfile::tempdir().expect("a library");
    let wit = library.path().join("wit");
    ship(
        &wit,
        &[("drive.wit", DRIVE), ("LICENSE", "The drive's terms.\n")],
    );
    let component = built_with(&mut with_db, READS_THE_AXIS, vec![wit]).expect("it wraps");
    assert!(
        component.world.contains("import example:drive/axis@0.1.0;"),
        "{}",
        component.world
    );
}

/// A library may ship the packages in its `deps/` alone, with no package of
/// its own, and two libraries may ship one package, written alike.
#[rstest]
fn libraries_ship_packages_in_their_deps(mut with_db: db::RootDatabase) {
    let first = tempfile::tempdir().expect("a library");
    let second = tempfile::tempdir().expect("another");
    for library in [&first, &second] {
        ship(
            &library.path().join("wit/deps/drive"),
            &[("drive.wit", DRIVE)],
        );
    }
    let folders = vec![first.path().join("wit"), second.path().join("wit")];
    let component = built_with(&mut with_db, READS_THE_AXIS, folders).expect("it wraps");
    assert!(
        component.world.contains("import example:drive/axis@0.1.0;"),
        "{}",
        component.world
    );
}

/// Two libraries may each ship a part of one package, the files that
/// declare what each imports: the build reads them as one package.
#[rstest]
fn the_parts_of_one_package_are_one_package(mut with_db: db::RootDatabase) {
    let first = tempfile::tempdir().expect("a library");
    let second = tempfile::tempdir().expect("another");
    ship(&first.path().join("wit"), &[("drive.wit", DRIVE)]);
    let belt = "package example:drive@0.1.0;\n\ninterface belt {\n    speed: func() -> u32;\n}\n";
    ship(&second.path().join("wit"), &[("belt.wit", belt)]);
    let source = r#"
        {extern 'example:drive/axis@0.1.0' 'position'}
        FUNCTION Position : UDINT
        END_FUNCTION

        {extern 'example:drive/belt@0.1.0' 'speed'}
        FUNCTION Speed : UDINT
        END_FUNCTION

        {export}
        FUNCTION Where : UDINT
            Where := Position() + Speed();
        END_FUNCTION
    "#;
    let folders = vec![first.path().join("wit"), second.path().join("wit")];
    let component = built_with(&mut with_db, source, folders).expect("it wraps");
    for interface in ["axis", "belt"] {
        assert!(
            component
                .world
                .contains(&format!("import example:drive/{interface}@0.1.0;")),
            "{}",
            component.world
        );
    }
}

/// One interface two libraries ship alike, each in a file of its own, is
/// one: the build reads each folder on its own, and merges two views of one
/// package.
#[rstest]
fn one_interface_two_libraries_ship_alike_is_one(mut with_db: db::RootDatabase) {
    let first = tempfile::tempdir().expect("a library");
    let second = tempfile::tempdir().expect("another");
    ship(&first.path().join("wit"), &[("drive.wit", DRIVE)]);
    let undocumented = DRIVE.replacen("/// A drive.\n", "", 1);
    ship(&second.path().join("wit"), &[("axis.wit", &undocumented)]);
    let folders = vec![first.path().join("wit"), second.path().join("wit")];
    let component = built_with(&mut with_db, READS_THE_AXIS, folders).expect("it wraps");
    assert!(
        component.world.contains("import example:drive/axis@0.1.0;"),
        "{}",
        component.world
    );
}

/// One interface two libraries ship written two ways is refused, both
/// folders named.
#[rstest]
fn one_interface_written_two_ways_is_refused(mut with_db: db::RootDatabase) {
    let first = tempfile::tempdir().expect("a library");
    let second = tempfile::tempdir().expect("another");
    ship(&first.path().join("wit"), &[("drive.wit", DRIVE)]);
    let other = DRIVE.replace("u32", "u64");
    ship(&second.path().join("wit"), &[("drive.wit", &other)]);
    let folders = vec![first.path().join("wit"), second.path().join("wit")];
    let refused = built_with(&mut with_db, READS_THE_AXIS, folders)
        .err()
        .expect("refused");
    assert_eq!(
        refused,
        format!(
            "`example:drive/axis@0.1.0` is written two ways, in `{}` and in `{}`: an interface \
             is written alike wherever it is shipped",
            first.path().join("wit").display(),
            second.path().join("wit").display()
        )
    );
}

/// A library's `wit/` may hold a package as a binary, in its `deps/`, as
/// WIT's tools allow: it types the imports of its interfaces as the text
/// does.
#[rstest]
fn a_binary_package_in_deps_types_its_interfaces(mut with_db: db::RootDatabase) {
    let library = tempfile::tempdir().expect("a library");
    let deps = library.path().join("wit").join("deps");
    std::fs::create_dir_all(&deps).expect("a folder");
    std::fs::write(deps.join("drive.wasm"), package_binary(DRIVE)).expect("a binary");
    let component = built_with(
        &mut with_db,
        READS_THE_AXIS,
        vec![library.path().join("wit")],
    )
    .expect("it wraps");
    assert!(
        component.world.contains("import example:drive/axis@0.1.0;"),
        "{}",
        component.world
    );
}

/// One package as text in one library's `wit/` and as a binary in another's
/// is one, written alike: a binary that takes a package in keeps neither
/// its docs nor all its attributes, which the comparison leaves aside.
#[rstest]
fn a_package_as_text_and_as_binary_is_one(mut with_db: db::RootDatabase) {
    let mut resolve = wit_parser::Resolve {
        // WASI's time zone is `@unstable(feature = clocks-timezone)`.
        all_features: true,
        ..Default::default()
    };
    resolve
        .push_dir(stdlib_wit().join("deps").join("wasi-clocks"))
        .expect("WASI's clocks");
    // A package of the library's own whose world takes WASI's clocks in.
    let own = resolve
        .push_str(
            "clocks.wit",
            "package acme:timing@1.0.0;\n\nworld timing {\n    \
             import wasi:clocks/monotonic-clock@0.3.0;\n}\n",
        )
        .expect("the world resolves");
    let library = tempfile::tempdir().expect("a library");
    let deps = library.path().join("wit").join("deps");
    std::fs::create_dir_all(&deps).expect("a folder");
    std::fs::write(
        deps.join("timing.wasm"),
        wit_component::encode(&resolve, own, false).expect("the package encodes"),
    )
    .expect("a binary");
    let source = r#"
        {extern 'wasi:clocks/monotonic-clock@0.3.0' 'now'}
        FUNCTION now : LINT
        END_FUNCTION

        {export}
        FUNCTION Stamp : LINT
            Stamp := now();
        END_FUNCTION
    "#;
    let folders = vec![stdlib_wit(), library.path().join("wit")];
    let component = built_with(&mut with_db, source, folders).expect("it wraps");
    assert!(
        component
            .world
            .contains("import wasi:clocks/monotonic-clock@0.3.0;"),
        "{}",
        component.world
    );
}

/// A library may ship more of a WASI package than the standard library
/// does, the files WASI writes beside the ones Std ships: the two are views
/// of one package, a checkout's line endings aside, and one written
/// otherwise is refused.
#[rstest]
fn a_wasi_file_a_library_writes_otherwise_is_refused(mut with_db: db::RootDatabase) {
    let library = tempfile::tempdir().expect("a library");
    let cli = crate::tests::utils::wasi_repository().join("proposals/cli/wit");
    let wasi_s = |name: &str| {
        std::fs::read_to_string(cli.join(name))
            .expect("WASI's file")
            .replace("\r\n", "\n")
    };
    let (stdio, exit) = (wasi_s("stdio.wit"), wasi_s("exit.wit"));
    let copy = library.path().join("wit").join("deps").join("cli");
    let header = "package wasi:cli@0.3.0;\n";
    ship(
        &copy,
        &[
            ("package.wit", header),
            ("stdio.wit", &stdio.replace('\n', "\r\n")),
            ("exit.wit", &exit),
        ],
    );
    let source = READS_THE_AXIS.replace("example:drive/axis@0.1.0", "host");
    let (mir, wasm) = compile_to_mir_and_wasm_as_built(&mut with_db, &source);
    let mut interfaces = rk::component::interfaces(&with_db, &mir).expect("typed interfaces");
    interfaces.wit = vec![stdlib_wit(), library.path().join("wit")];
    rk::component::wrap(&wasm, "plant", &interfaces).expect("WASI's own, in both");
    ship(&copy, &[("stdio.wit", &stdio.replacen("u8", "u16", 1))]);
    let refused = rk::component::wrap(&wasm, "plant", &interfaces)
        .err()
        .expect("refused");
    assert_eq!(
        refused,
        format!(
            "`wasi:cli/stdin@0.3.0` is written two ways, in `{}` and in `{}`: an interface is \
             written alike wherever it is shipped",
            stdlib_wit().display(),
            library.path().join("wit").display()
        )
    );
}

/// An import from a package a folder ships at another version is refused,
/// and rk writes no package of its own beside the one shipped.
#[rstest]
fn an_import_of_a_shipped_package_at_another_version_is_refused(mut with_db: db::RootDatabase) {
    let library = tempfile::tempdir().expect("a library");
    ship(&library.path().join("wit"), &[("drive.wit", DRIVE)]);
    let source = READS_THE_AXIS.replace("@0.1.0", "@0.2.0");
    let refused = built_with(&mut with_db, &source, vec![library.path().join("wit")])
        .err()
        .expect("refused");
    assert_eq!(
        refused,
        "the module imports `example:drive/axis@0.2.0`, and a WIT folder ships the package \
         as `example:drive@0.1.0`, at another version"
    );
}

/// A WIT folder that holds a package rk declares itself is refused: most
/// likely the WIT an earlier build wrote beside its component.
#[rstest]
fn a_wit_folder_holding_rk_s_own_package_is_refused(mut with_db: db::RootDatabase) {
    let library = tempfile::tempdir().expect("a library");
    let control = library.path().join("wit").join("deps").join("rk-plc");
    ship(
        &control,
        &[("control.wit", debug_format::wit::RK_PLC.files[0].1)],
    );
    let refused = built_with(
        &mut with_db,
        READS_THE_AXIS,
        vec![library.path().join("wit")],
    )
    .err()
    .expect("refused");
    assert_eq!(
        refused,
        format!(
            "`{}` holds `rk:plc@0.1.0`, which rk declares itself: a library's `wit/` holds \
             the packages it calls",
            library.path().join("wit").display()
        )
    );
}

/// `rk compile` writes the component alone, with no WIT beside it: the
/// component carries its types. So it may go anywhere, into the
/// workspace's root too.
#[test]
fn a_build_writes_the_component_alone() {
    super::disable_stdlib();
    let (_ws, root) = super::temp_workspace(&[("main.st", COUNTER)]);
    for output in [root.join("plc.wasm"), root.join("out").join("plc.wasm")] {
        compiled(&root, output.clone()).expect("it builds");
        let beside = output.parent().expect("a folder");
        assert!(output.is_file(), "{}", output.display());
        assert!(!beside.join("wit").exists(), "{}", beside.display());
    }
}

/// `rk compile` into `output`, in the workspace `root`.
fn compiled(root: &std::path::Path, output: std::path::PathBuf) -> rk::error::CliResult<()> {
    rk::run(
        root,
        false,
        rk::cli::OutputFormat::Concise,
        rk::cli::Command::Compile {
            output: Some(output),
            release: false,
            opt_level: None,
            debug: false,
            watch: false,
        },
    )
}

/// The host's display, as the workspace ships it in its own `wit/`.
const DISPLAY: &str = "package acme:display@1.0.0;

interface text {
  show: func(line: string) -> bool;
}
";

/// A program that writes to the console, through the standard library's
/// WASI, and calls the host's display and a plain module of its own.
const CALLS_EVERY_KIND: &str = r#"
    USING Std.Console;

    {extern 'acme:display/text@1.0.0' 'show'}
    FUNCTION Show : BOOL
    VAR_INPUT line : STRING; END_VAR
    END_FUNCTION

    {extern 'modbus' 'read-coils'}
    FUNCTION ReadCoils : UDINT
    VAR_INPUT start_address : UINT; END_VAR
    END_FUNCTION

    {export}
    FUNCTION Ping : BOOL
        Ping := Show(line := 'ping') AND ReadCoils(start_address := 1) > 0;
    END_FUNCTION

    PROGRAM P
    VAR out : STDOUT; END_VAR
        out(REQ := TRUE, IN := 'hello$N');
    END_PROGRAM

    CONFIGURATION Cfg
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A program that writes to the console through the standard library.
const WRITES_STDOUT: &str = r#"
    USING Std.Console;

    PROGRAM P
    VAR out : STDOUT; END_VAR
        out(REQ := TRUE, IN := 'hello$N');
    END_PROGRAM

    CONFIGURATION Cfg
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A debug build imports what its code calls, as a release build does: a
/// program that calls nothing of the standard library's imports nothing,
/// though Std declares WASI's console and clocks, and one that writes to
/// the console imports the console's output alone.
#[test]
fn a_build_imports_what_its_code_calls() {
    super::unset_stdlib();
    for (source, imports) in [
        (COUNTER, &[][..]),
        (
            WRITES_STDOUT,
            &["wasi:cli/stdout@0.3.0", "wasi:cli/types@0.3.0"][..],
        ),
    ] {
        let (_ws, root) = super::temp_workspace(&[("main.st", source)]);
        compiled(&root, root.join("out/plc.wasm")).expect("it builds");
        let bytes = std::fs::read(root.join("out/plc.wasm")).expect("the component");
        let wit_parser::decoding::DecodedWasm::Component(resolve, world) =
            wit_parser::decoding::decode(&bytes).expect("the binary's types")
        else {
            panic!("a component, not a WIT package");
        };
        let mut imported: Vec<String> = resolve.worlds[world]
            .imports
            .keys()
            .map(|key| resolve.name_world_key(key))
            .collect();
        imported.sort();
        assert_eq!(imported, imports);
    }
}

/// The component carries its world: the WIT a host's tools read from the
/// binary, as `wasm-tools component wit` does, names what the component
/// imports and exports: the standard library's WASI, the workspace's
/// package, a plain module, and the control interface.
#[test]
fn the_component_carries_its_world() {
    super::unset_stdlib();
    let (_ws, root) = super::temp_workspace(&[
        ("main.st", CALLS_EVERY_KIND),
        (
            "config.toml",
            "[project]\nname = \"T\"\nversion = \"0.0\"\n\n[dependencies]\n\
             display = { path = \"display\" }\n",
        ),
    ]);
    // The display's package, in the `wit/` of a library the program lists.
    let display = root.join("display");
    std::fs::create_dir_all(display.join("wit")).unwrap();
    std::fs::write(
        display.join("config.toml"),
        "[project]\nname = \"display\"\nversion = \"1.0.0\"\ntype = \"library\"\n",
    )
    .unwrap();
    std::fs::write(display.join("wit").join("display.wit"), DISPLAY).unwrap();
    compiled(&root, root.join("out/plc.wasm")).expect("it builds");
    let bytes = std::fs::read(root.join("out/plc.wasm")).expect("the component");

    let wit_parser::decoding::DecodedWasm::Component(resolve, world) =
        wit_parser::decoding::decode(&bytes).expect("the binary's types")
    else {
        panic!("a component, not a WIT package");
    };
    let names = |items: Vec<(&wit_parser::WorldKey, &wit_parser::WorldItem)>| {
        let mut names: Vec<String> = items
            .into_iter()
            .filter(|(_, item)| matches!(item, wit_parser::WorldItem::Interface { .. }))
            .map(|(key, _)| resolve.name_world_key(key))
            .collect();
        names.sort();
        names
    };
    let world = &resolve.worlds[world];
    let (imports, exports) = (
        names(world.imports.iter().collect()),
        names(world.exports.iter().collect()),
    );

    let engine = engine();
    let loaded = Component::new(&engine, &bytes).expect("a valid component");
    let ty = loaded.component_type();
    let mut component_imports: Vec<String> = ty
        .imports(&engine)
        .map(|(name, _)| name.to_string())
        .collect();
    component_imports.sort();
    let mut component_exports: Vec<String> = ty
        .exports(&engine)
        .map(|(name, _)| name.to_string())
        .collect();
    component_exports.sort();
    assert_eq!(imports, component_imports);
    assert_eq!(exports, component_exports);
    for import in ["acme:display/text@1.0.0", "modbus", "wasi:cli/stdout@0.3.0"] {
        assert!(
            imports.iter().any(|name| name == import),
            "{import} in {imports:?}"
        );
    }
    assert!(exports.iter().any(|name| name == CONTROL), "{exports:?}");
}

/// A task that calls the host's own interfaces: one named by a plain name,
/// one by an interface's name. Its input picks the text it shows.
const HOST_CALLS: &str = r#"
    {extern 'modbus' 'read-coils'}
    FUNCTION ReadCoils : UDINT
    VAR_INPUT start_address : UINT; count : UINT; END_VAR
    END_FUNCTION

    {extern 'acme:display/text@1.0.0' 'show'}
    FUNCTION Show : BOOL
    VAR_INPUT line : STRING; marker : CHAR; delay : TIME; END_VAR
    END_FUNCTION

    PROGRAM P
    VAR_EXTERNAL input : DINT; output : UDINT; END_VAR
    VAR shown : BOOL; END_VAR
        output := ReadCoils(start_address := 3, count := 8);
        IF input = 1 THEN
            shown := Show(line := 'café', marker := 'x', delay := T#1500ms);
        ELSIF input = 2 THEN
            shown := Show(line := 'caf$E9', marker := 'x', delay := T#0s);
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        input AT %ID0 : DINT;
        output AT %QD0 : UDINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// The world imports the host's own interfaces: a plain module's as its
/// `{extern}` FUNCTIONs type it, declared in the world itself, and a
/// package's as the WIT a folder ships types it.
#[rstest]
fn the_host_s_interfaces_are_typed_by_their_declarations_or_their_wit(
    mut with_db: db::RootDatabase,
) {
    let component = build(&mut with_db, HOST_CALLS).expect("the module wraps");
    assert_eq!(
        component.world,
        "package local:plant;

world plc {
  import acme:display/text@1.0.0;
  import modbus: interface {
    read-coils: func(start-address: u16, count: u16) -> u32;
  }
  export rk:plc/control@0.1.0;
}
"
    );
    let engine = engine();
    let loaded = Component::new(&engine, &component.bytes).expect("a valid component");
    let ty = loaded.component_type();
    let imports: Vec<&str> = ty.imports(&engine).map(|(name, _)| name).collect();
    assert_eq!(imports, ["acme:display/text@1.0.0", "modbus"]);
}

/// Only a plain module's functions are typed from their declarations: a
/// package's are typed by its WIT, which the build reads.
#[rstest]
fn only_a_plain_module_s_functions_are_typed_from_declarations(mut with_db: db::RootDatabase) {
    let (mir, _) = compile_to_mir_and_wasm_as_built(&mut with_db, HOST_CALLS);
    let interfaces = rk::component::interfaces(&with_db, &mir).expect("typed interfaces");
    let modules: Vec<&str> = interfaces
        .imports
        .iter()
        .map(|function| function.module.as_str())
        .collect();
    assert_eq!(modules, ["modbus"]);
}

/// An interface of a package is typed by the package's WIT, which rk does
/// not write: one no WIT folder ships is refused, and so is one whose
/// package is shipped without it.
#[rstest]
fn an_interface_of_a_package_no_folder_ships_is_refused(mut with_db: db::RootDatabase) {
    let (mir, wasm) = compile_to_mir_and_wasm_as_built(&mut with_db, HOST_CALLS);
    let mut interfaces = rk::component::interfaces(&with_db, &mir).expect("typed interfaces");
    let wasi = crate::tests::utils::wasi_wit();
    let mut wrapped = |wit: Vec<std::path::PathBuf>| {
        interfaces.wit = wit;
        rk::component::wrap(&wasm, "plant", &interfaces).err()
    };
    assert_eq!(
        wrapped(vec![wasi.path().join("wit")]),
        Some(
            "the module imports `acme:display/text@1.0.0`, which no library's `wit/` \
             describes, and no library's component exports"
                .to_string()
        )
    );
    let library = tempfile::tempdir().expect("a library");
    ship(
        &library.path().join("wit"),
        &[(
            "display.wit",
            "package acme:display@1.0.0;\n\ninterface lamp {\n    on: func() -> bool;\n}\n",
        )],
    );
    assert_eq!(
        wrapped(vec![library.path().join("wit")]),
        Some(
            "the module imports `acme:display/text@1.0.0`, and the WIT folders ship \
             `acme:display@1.0.0` without the interface `text`"
                .to_string()
        )
    );
}

/// An interface a package only uses from another package is none of its
/// own: the drive's axis uses WASI's clocks' `types`, which the library's
/// `wit/` holds in its `deps/`, and `types` of the drive is still refused.
#[rstest]
fn an_interface_a_package_uses_is_none_of_its_own(mut with_db: db::RootDatabase) {
    let library = crate::tests::utils::wasi_wit();
    ship(
        &library.path().join("wit"),
        &[(
            "drive.wit",
            "package acme:drive@1.0.0;\n\ninterface axis {\n    \
             use wasi:clocks/types@0.3.0.{duration};\n    settle: func() -> duration;\n}\n",
        )],
    );
    let source = r#"
        {extern 'acme:drive/types@1.0.0' 'now'}
        FUNCTION Now : DINT
        END_FUNCTION

        {export}
        FUNCTION When : DINT
            When := Now();
        END_FUNCTION
    "#;
    let folders = vec![library.path().join("wit")];
    assert_eq!(
        built_with(&mut with_db, source, folders).err(),
        Some(
            "the module imports `acme:drive/types@1.0.0`, and the WIT folders ship \
             `acme:drive@1.0.0` without the interface `types`"
                .to_string()
        )
    );
}

/// A host built on those types runs the component: what a call passes
/// arrives as WIT values, and what the host returns comes back. A STRING
/// that is not UTF-8 is an error of the scan, raised before the call, and
/// the next scan runs: nothing trapped, the store is not locked.
#[rstest]
fn a_host_runs_the_component_on_its_own_interfaces(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, HOST_CALLS).expect("the module wraps");
    type Shown = std::sync::Arc<std::sync::Mutex<Vec<(String, char, i32)>>>;
    let shown: Shown = Default::default();
    let host = shown.clone();
    let mut plc = Plc::load_with(&component.bytes, move |linker| {
        let mut modbus = linker.instance("modbus").unwrap();
        modbus
            .func_wrap("read-coils", |_, (start, count): (u16, u16)| {
                Ok((u32::from(start) * 100 + u32::from(count),))
            })
            .unwrap();
        let mut display = linker.instance("acme:display/text@1.0.0").unwrap();
        display
            .func_wrap(
                "show",
                move |_, (line, marker, delay): (String, char, i32)| {
                    host.lock().unwrap().push((line, marker, delay));
                    Ok((true,))
                },
            )
            .unwrap();
    });
    plc.init().unwrap();
    assert_eq!(
        plc.run_task(0, &1i32.to_le_bytes()),
        Ok(308u32.to_le_bytes().to_vec())
    );
    assert_eq!(
        plc.run_task(0, &2i32.to_le_bytes()),
        Err(ScanError::Raised(
            "a STRING passed to the host is not UTF-8".to_string()
        ))
    );
    assert_eq!(
        plc.run_task(0, &1i32.to_le_bytes()),
        Ok(308u32.to_le_bytes().to_vec())
    );
    assert_eq!(
        *shown.lock().unwrap(),
        [
            ("café".to_string(), 'x', 1500),
            ("café".to_string(), 'x', 1500)
        ]
    );
}

/// Two FUNCTIONs may import one function of the host when they type it
/// alike; typed two ways, the host could define it only one, and the build
/// is refused with both named.
#[rstest]
fn one_function_imported_with_two_signatures_is_refused(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'modbus' 'read'}
        FUNCTION ReadInt : INT
        VAR_INPUT address : UINT; END_VAR
        END_FUNCTION

        {extern 'modbus' 'read'}
        FUNCTION ReadWord : WORD
        VAR_INPUT address : UINT; END_VAR
        END_FUNCTION

        {extern 'modbus' 'write'}
        FUNCTION WriteOne : BOOL
        VAR_INPUT address : UINT; END_VAR
        END_FUNCTION

        {extern 'modbus' 'write'}
        FUNCTION WriteAgain : BOOL
        VAR_INPUT register : UINT; END_VAR
        END_FUNCTION

        PROGRAM P
        VAR i : INT; w : WORD; ok : BOOL; END_VAR
            i := ReadInt(address := 1);
            w := ReadWord(address := 1);
            ok := WriteOne(address := 1);
            ok := WriteAgain(register := 1);
        END_PROGRAM
    "#;
    assert_eq!(
        build(&mut with_db, source).err(),
        Some(
            "`ReadInt` and `ReadWord` import `read` from `modbus` with two signatures, \
             and the host has one function under that name"
                .to_string()
        )
    );
}

/// A name spelled like a WIT keyword is written after a `%` in the WIT rk
/// writes, wherever it stands, a shipped package's name in the world too,
/// and the host finds it under its own name.
#[rstest]
fn a_name_spelled_like_a_wit_keyword_is_escaped(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'acme:list/stream@1.0.0' 'type'}
        FUNCTION Kind : INT
        VAR_INPUT list : INT; END_VAR
        END_FUNCTION

        {extern 'record' 'use'}
        FUNCTION UseIt : INT
        END_FUNCTION

        PROGRAM P
        VAR n : INT; END_VAR
            n := Kind(list := 1) + UseIt();
        END_PROGRAM
    "#;
    let component = build(&mut with_db, source).expect("the module wraps");
    assert!(
        component.world.contains("import acme:%list/%stream@1.0.0;")
            && component.world.contains("import %record: interface {")
            && component.world.contains("%use: func() -> s16;"),
        "{}",
        component.world
    );
    let engine = engine();
    let loaded = Component::new(&engine, &component.bytes).expect("a valid component");
    let ty = loaded.component_type();
    let imports: Vec<&str> = ty.imports(&engine).map(|(name, _)| name).collect();
    assert_eq!(imports, ["acme:list/stream@1.0.0", "record"]);
}

/// FUNCTIONs a host calls.
const EXPORTED: &str = r#"
    TYPE Mode : (Off, Slow := 5, Fast); END_TYPE
    TYPE Percent : INT (0..100); END_TYPE

    {export}
    FUNCTION Scale : REAL
    VAR_INPUT raw : INT; gain : REAL; END_VAR
        Scale := raw * gain;
    END_FUNCTION

    {export}
    FUNCTION Divide : LINT
    VAR_INPUT a : LINT; b : LINT; END_VAR
        Divide := a / b;
    END_FUNCTION

    {export}
    FUNCTION Greet : STRING
    VAR_INPUT who : STRING[10]; times : USINT; END_VAR
        IF times = 0 THEN
            Greet := 'nobody';
        ELSE
            Greet := who;
        END_IF;
    END_FUNCTION

    {export}
    FUNCTION Pick : STRING
    VAR_INPUT left : STRING[4]; right : STRING[4]; END_VAR
        IF left = right THEN
            Pick := 'same';
        ELSE
            Pick := right;
        END_IF;
    END_FUNCTION

    {export}
    FUNCTION Latin : STRING
        Latin := 'caf$E9';
    END_FUNCTION

    {export}
    FUNCTION Half : Percent
    VAR_INPUT level : Percent; END_VAR
        Half := level / 2;
    END_FUNCTION

    {export 'next-mode'}
    FUNCTION Next : Mode
    VAR_INPUT mode : Mode; END_VAR
        CASE mode OF
            Mode#Off: Next := Mode#Slow;
            Mode#Slow: Next := Mode#Fast;
        ELSE
            Next := Mode#Off;
        END_CASE;
    END_FUNCTION

    {export}
    FUNCTION Is_Even : BOOL
    VAR_INPUT n : UDINT; END_VAR
        Is_Even := n MOD 2 = 0;
    END_FUNCTION

    {export}
    FUNCTION Upper : CHAR
    VAR_INPUT c : CHAR; END_VAR
        Upper := c;
        IF c = 'a' THEN
            Upper := 'A';
        END_IF;
    END_FUNCTION

    {export}
    FUNCTION Wide : LREAL
    VAR_INPUT x : LREAL; small : SINT; count : UINT; END_VAR
        Wide := x + small + count;
    END_FUNCTION

    {export}
    FUNCTION Mask : WORD
    VAR_INPUT bits : WORD; END_VAR
        Mask := bits AND 16#00FF;
    END_FUNCTION

    {export}
    FUNCTION Bump : INT
    VAR_INPUT start_value : INT; END_VAR
    VAR p : REF_TO INT; END_VAR
        p := REF(start_value);
        p^ := p^ + 1;
        Bump := start_value;
    END_FUNCTION

    NAMESPACE Motion.Axis
        {export}
        FUNCTION Stop
        END_FUNCTION

        {export}
        FUNCTION Halt
        VAR_INPUT why : STRING; END_VAR
            __RAISE(why);
        END_FUNCTION
    END_NAMESPACE
"#;

/// The world exports the `{export}` FUNCTIONs in one interface named after
/// the project, each under its WIT name, typed from its declaration, and
/// each a `result` of what it returns or of the message that stopped it.
#[rstest]
fn the_world_exports_the_functions_a_host_calls(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, EXPORTED).expect("the module wraps");
    assert_eq!(
        component.world,
        "package local:plant;

world plc {
  export rk:plc/control@0.1.0;
  export plc: interface {
    scale: func(raw: s16, gain: f32) -> result<f32, string>;
    divide: func(a: s64, b: s64) -> result<s64, string>;
    greet: func(who: string, times: u8) -> result<string, string>;
    pick: func(left: string, right: string) -> result<string, string>;
    latin: func() -> result<string, string>;
    half: func(level: s16) -> result<s16, string>;
    next-mode: func(mode: s32) -> result<s32, string>;
    is-even: func(n: u32) -> result<bool, string>;
    upper: func(c: char) -> result<char, string>;
    wide: func(x: f64, small: s8, count: u16) -> result<f64, string>;
    mask: func(bits: u16) -> result<u16, string>;
    bump: func(start-value: s16) -> result<s16, string>;
    motion-axis-stop: func() -> result<_, string>;
    motion-axis-halt: func(why: string) -> result<_, string>;
  }
}
"
    );
    let engine = engine();
    let loaded = Component::new(&engine, &component.bytes).expect("a valid component");
    let ty = loaded.component_type();
    let exports: Vec<&str> = ty.exports(&engine).map(|(name, _)| name).collect();
    assert_eq!(exports, [CONTROL, EXPORTS]);
}

/// A host calls each of them through the types the world gives: what it
/// passes arrives, and what the FUNCTION returns comes back, whatever its
/// width.
#[rstest]
fn a_host_calls_the_exported_functions(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, EXPORTED).expect("the module wraps");
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    assert_eq!(plc.call("scale", (-12i16, 0.5f32)), Ok(-6.0f32));
    assert_eq!(plc.call("divide", (1i64 << 40, 2i64)), Ok(1i64 << 39));
    assert_eq!(plc.call("greet", ("café", 2u8)), Ok("café".to_string()));
    assert_eq!(plc.call("greet", ("café", 0u8)), Ok("nobody".to_string()));
    assert_eq!(plc.call("pick", ("ab", "cdef")), Ok("cdef".to_string()));
    assert_eq!(plc.call("pick", ("ab", "ab")), Ok("same".to_string()));
    assert_eq!(plc.call("half", (90i16,)), Ok(45i16));
    assert_eq!(plc.call("next-mode", (5i32,)), Ok(6i32));
    assert_eq!(plc.call("next-mode", (77i32,)), Ok(0i32));
    assert_eq!(plc.call("is-even", (10u32,)), Ok(true));
    assert_eq!(plc.call("is-even", (u32::MAX,)), Ok(false));
    assert_eq!(plc.call("upper", ('a',)), Ok('A'));
    assert_eq!(plc.call("upper", ('é',)), Ok('é'));
    assert_eq!(plc.call("wide", (0.5f64, -3i8, 65535u16)), Ok(65532.5f64));
    assert_eq!(plc.call("mask", (0xABCDu16,)), Ok(0x00CDu16));
    assert_eq!(plc.call("bump", (-1i16,)), Ok(0i16));
    assert_eq!(plc.call::<_, ()>("motion-axis-stop", ()), Ok(()));
}

/// What stops a FUNCTION is the error of its result, and the next call
/// runs: an exception, a STRING longer than its parameter, by up to the
/// room the module keeps for what is too long (its largest STRING and a
/// page more), a value outside its subrange, and a STRING returned that is
/// not UTF-8. A STRING longer than that room traps, the memory being as
/// large as the module was built, and a trap locks the store: it comes
/// last.
#[rstest]
fn what_stops_an_exported_function_is_an_error(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, EXPORTED).expect("the module wraps");
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    let too_long = Err("a STRING passed by the host is longer than its parameter".to_string());

    assert_eq!(
        plc.call::<_, i64>("divide", (1i64, 0i64)),
        Err("division by zero".to_string())
    );
    assert_eq!(plc.call("divide", (9i64, 3i64)), Ok(3i64));
    assert_eq!(
        plc.call::<_, ()>("motion-axis-halt", ("pump stuck",)),
        Err("pump stuck".to_string())
    );

    // 10 bytes fit `who`, 11 do not: `é` is two.
    assert_eq!(
        plc.call("greet", ("abcdefghé", 1u8)),
        Ok("abcdefghé".to_string())
    );
    assert_eq!(
        plc.call::<_, String>("greet", ("abcdefghié", 1u8)),
        too_long
    );
    let long = "x".repeat(60_000);
    assert_eq!(
        plc.call::<_, String>("greet", (long.as_str(), 1u8)),
        too_long
    );
    assert_eq!(
        plc.call::<_, String>("pick", ("ab", long.as_str())),
        too_long
    );
    let half = "x".repeat(30_000);
    assert_eq!(
        plc.call::<_, String>("pick", (half.as_str(), half.as_str())),
        too_long
    );
    assert_eq!(plc.call("pick", ("ab", "cd")), Ok("cd".to_string()));

    assert_eq!(
        plc.call::<_, i16>("half", (101i16,)),
        Err("value out of subrange bounds".to_string())
    );
    assert_eq!(
        plc.call::<_, String>("latin", ()),
        Err("a STRING passed to the host is not UTF-8".to_string())
    );
    assert_eq!(plc.call("half", (100i16,)), Ok(50i16));

    let megabyte = "x".repeat(1 << 20);
    let greet = plc.function_of::<(&str, u8), (Result<String, String>,)>(EXPORTS, "greet");
    let trap = greet
        .call(&mut plc.store, (megabyte.as_str(), 1u8))
        .expect_err("a megabyte traps");
    assert!(format!("{trap:#}").contains("unreachable"), "{trap:#}");
}

/// Only the host calls an exported function, so the stack of recursive
/// calls starts empty at each call: the frames an exception left behind do
/// not add up until the stack is full.
#[rstest]
fn an_exported_function_starts_the_stack_over(mut with_db: db::RootDatabase) {
    let source = r#"
        {export}
        FUNCTION Dive : DINT
        VAR_INPUT depth : DINT; END_VAR
        VAR trail : ARRAY[0..15] OF DINT; END_VAR
            trail[0] := depth;
            IF depth = 0 THEN
                __RAISE('bottom');
            END_IF;
            Dive := Dive(depth - 1) + trail[0];
        END_FUNCTION
    "#;
    let component = build(&mut with_db, source).expect("the module wraps");
    let mut plc = Plc::load(&component.bytes);
    plc.init().unwrap();
    for call in 0..2_000 {
        assert_eq!(
            plc.call::<_, i32>("dive", (40i32,)),
            Err("bottom".to_string()),
            "call {call}"
        );
    }
}

/// A project named like a module it imports from has one name for two
/// interfaces of its world: the build says so.
#[rstest]
fn an_export_interface_named_like_an_import_is_refused(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'plc' 'read'}
        FUNCTION Read : INT
        END_FUNCTION

        {export}
        FUNCTION Twice : INT
            Twice := Read() * 2;
        END_FUNCTION
    "#;
    assert_eq!(
        build(&mut with_db, source).err(),
        Some(
            "the module imports from `plc`, and exports its FUNCTIONs in the interface `plc`, \
             named after the project"
                .to_string()
        )
    );
}

/// What a host returns for `read-register`: its VAR_OUTPUTs, and its
/// return value under the import's name.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct ReadRegisterOutputs {
    quality: i8,
    value: i64,
    #[component(name = "read-register")]
    read_register: bool,
}

/// What a host returns for `position`: one VAR_OUTPUT, no return value.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct PositionOutputs {
    counts: i32,
}

/// What `measure` returns: its VAR_OUTPUTs, a STRING among them, and its
/// return value under its own name.
#[derive(
    Clone,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct MeasureOutputs {
    unit: String,
    clamped: bool,
    peak: i64,
    mark: char,
    measure: f32,
}

/// What `twice` returns: one VAR_OUTPUT, no return value.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct TwiceOutputs {
    doubled: u16,
}

/// What `echo` returns.
#[derive(
    Clone,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct EchoOutputs {
    copy: String,
}

/// What `label` returns.
#[derive(
    Clone,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct LabelOutputs {
    text: String,
}

/// A task that reads the VAR_OUTPUTs of two imports, and FUNCTIONs a host
/// reads theirs from.
const OUTPUTS: &str = r#"
    {extern 'modbus' 'read-register'}
    FUNCTION ReadRegister : BOOL
    VAR_INPUT address : UINT; END_VAR
    VAR_OUTPUT quality : SINT; value : LINT; END_VAR
    END_FUNCTION

    {extern 'acme:drive/axis@1.0.0' 'position'}
    FUNCTION Position
    VAR_OUTPUT counts : DINT; END_VAR
    END_FUNCTION

    {export}
    FUNCTION Measure : REAL
    VAR_INPUT raw : INT; END_VAR
    VAR_OUTPUT unit : STRING[8]; clamped : BOOL; peak : LINT; mark : CHAR; END_VAR
        IF raw < 0 THEN
            __RAISE('negative');
        END_IF;
        unit := 'm³/h';
        clamped := raw > 100;
        peak := raw;
        peak := peak * 1000000000;
        mark := 'K';
        IF clamped THEN
            Measure := 100.0;
        ELSE
            Measure := raw;
        END_IF;
    END_FUNCTION

    {export}
    FUNCTION Twice
    VAR_INPUT n : USINT; END_VAR
    VAR_OUTPUT doubled : UINT; END_VAR
        doubled := n;
        doubled := doubled * 2;
    END_FUNCTION

    {export}
    FUNCTION Label
    VAR_OUTPUT text : STRING; END_VAR
        text := 'caf$E9';
    END_FUNCTION

    {export}
    FUNCTION Echo
    VAR_INPUT text : STRING[4]; END_VAR
    VAR_OUTPUT copy : STRING[4]; END_VAR
        copy := text;
    END_FUNCTION

    PROGRAM P
    VAR_EXTERNAL output : LINT; END_VAR
    VAR ok : BOOL; v : LINT; q : SINT; c : DINT; END_VAR
        ok := ReadRegister(address := 40, value => v, quality => q);
        Position(counts => c);
        output := v + q + c;
        IF ok THEN
            output := output + 1000;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        output AT %QL0 : LINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A function with VAR_OUTPUTs returns the record of them, its return value
/// last under its own name, typed in the interface the function is in: an
/// import's in the host's, an export's in the project's.
#[rstest]
fn a_function_with_outputs_returns_a_record(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, OUTPUTS).expect("the module wraps");
    assert_eq!(
        component.world,
        "package local:plant;

world plc {
  import acme:drive/axis@1.0.0;
  import modbus: interface {
    record read-register-outputs {
      quality: s8,
      value: s64,
      read-register: bool,
    }
    read-register: func(address: u16) -> read-register-outputs;
  }
  export rk:plc/control@0.1.0;
  export plc: interface {
    record measure-outputs {
      unit: string,
      clamped: bool,
      peak: s64,
      mark: char,
      measure: f32,
    }
    measure: func(raw: s16) -> result<measure-outputs, string>;
    record twice-outputs {
      doubled: u16,
    }
    twice: func(n: u8) -> result<twice-outputs, string>;
    record label-outputs {
      text: string,
    }
    label: func() -> result<label-outputs, string>;
    record echo-outputs {
      copy: string,
    }
    echo: func(text: string) -> result<echo-outputs, string>;
  }
}
"
    );
}

/// A host built on those types runs the component: the record it returns
/// for an import lands in the VAR_OUTPUTs, whatever each field's width and
/// place, `value` 8 bytes in past the padding after `quality`, and the
/// record an export returns holds the VAR_OUTPUTs it wrote,
/// a STRING checked for UTF-8 as a returned one is. What stops the
/// FUNCTION is the error of its result, and a record as large as
/// `measure`'s leaves the message of a STRING too long whole.
#[rstest]
fn a_host_exchanges_records_with_the_component(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, OUTPUTS).expect("the module wraps");
    let mut plc = Plc::load_with(&component.bytes, |linker| {
        let mut modbus = linker.instance("modbus").unwrap();
        modbus
            .func_wrap("read-register", |_, (address,): (u16,)| {
                Ok((ReadRegisterOutputs {
                    quality: -3,
                    value: i64::from(address) << 33,
                    read_register: true,
                },))
            })
            .unwrap();
        let mut axis = linker.instance("acme:drive/axis@1.0.0").unwrap();
        axis.func_wrap("position", |_, ()| Ok((PositionOutputs { counts: -7 },)))
            .unwrap();
    });
    plc.init().unwrap();
    let scanned = (40i64 << 33) - 3 - 7 + 1000;
    assert_eq!(plc.run_task(0, &[]), Ok(scanned.to_le_bytes().to_vec()));

    let measured = |clamped: bool, raw: i64, measure: f32| MeasureOutputs {
        unit: "m³/h".to_string(),
        clamped,
        peak: raw * 1_000_000_000,
        mark: 'K',
        measure,
    };
    assert_eq!(
        plc.call("measure", (150i16,)),
        Ok(measured(true, 150, 100.0))
    );
    assert_eq!(plc.call("measure", (42i16,)), Ok(measured(false, 42, 42.0)));
    assert_eq!(
        plc.call::<_, MeasureOutputs>("measure", (-1i16,)),
        Err("negative".to_string())
    );
    assert_eq!(
        plc.call("twice", (200u8,)),
        Ok(TwiceOutputs { doubled: 400 })
    );
    assert_eq!(
        plc.call::<_, LabelOutputs>("label", ()),
        Err("a STRING passed to the host is not UTF-8".to_string())
    );
    assert_eq!(plc.call("measure", (7i16,)), Ok(measured(false, 7, 7.0)));
    assert_eq!(
        plc.call("echo", ("ab³",)),
        Ok(EchoOutputs {
            copy: "ab³".to_string()
        })
    );
    assert_eq!(
        plc.call::<_, EchoOutputs>("echo", ("abcde",)),
        Err("a STRING passed by the host is longer than its parameter".to_string())
    );
}

/// A record and a function of one interface are two of its names, which
/// the component model compares without their `-`: a function whose record
/// is named as another function of the interface is refused at the build,
/// an export as an import.
#[rstest]
fn a_record_named_like_a_function_is_refused(mut with_db: db::RootDatabase) {
    let exported = r#"
        {export}
        FUNCTION Read : INT
        VAR_OUTPUT status : INT; END_VAR
            Read := 1;
        END_FUNCTION

        {export}
        FUNCTION ReadOutputs : INT
            ReadOutputs := 2;
        END_FUNCTION
    "#;
    assert_eq!(
        build(&mut with_db, exported).err(),
        Some(
            "`read` returns its VAR_OUTPUTs as the record `read-outputs`, which cannot be \
             told from the function `readoutputs` of `plc`"
                .to_string()
        )
    );

    let imported = r#"
        {extern 'modbus' 'read'}
        FUNCTION Read : INT
        VAR_OUTPUT status : INT; END_VAR
        END_FUNCTION

        {extern 'modbus' 'read-outputs'}
        FUNCTION ReadOutputs : INT
        END_FUNCTION

        {export}
        FUNCTION Both : INT
        VAR status : INT; END_VAR
            Both := Read(status => status) + ReadOutputs();
        END_FUNCTION
    "#;
    let mut db = db::RootDatabase::default();
    assert_eq!(
        build(&mut db, imported).err(),
        Some(
            "`read` returns its VAR_OUTPUTs as the record `read-outputs`, which cannot be \
             told from the function `read-outputs` of `modbus`"
                .to_string()
        )
    );
}

/// WASI's `instant`, as the system clock gives it and the zone takes it.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct Instant {
    seconds: i64,
    nanoseconds: u32,
}

/// The instant the system clock gives below: 2026-01-01 00:00:00.25 UTC.
const WALL: Instant = Instant {
    seconds: 1_767_225_600,
    nanoseconds: 250_000_000,
};

/// `Std.Timers` reading WASI's clocks through a component host: the
/// canonical ABI lifts and lowers them as WASI's WIT types them, the
/// records the system clock and the zone write where the module points
/// included.
const CLOCKS: &str = r#"
    USING Std.Timers;

    {test}
    FUNCTION test_monotonic
        IF PLC_LTIME() <> LT#42ns THEN
            __RAISE('the monotonic clock');
        END_IF;
    END_FUNCTION

    {test}
    FUNCTION test_wall
        IF WALL_LDT() <> LDT#2026-01-01-00:00:00.25 THEN
            __RAISE('the wall clock');
        END_IF;
    END_FUNCTION

    {test}
    FUNCTION test_offset
        IF LOCAL_OFFSET(IN := WALL_LDT()) <> LT#1h THEN
            __RAISE('the offset');
        END_IF;
    END_FUNCTION
"#;

#[rstest]
fn the_stdlib_reads_wasi_s_clocks_through_a_component(mut with_db: db::RootDatabase) {
    let wasm = compile_with_libraries(&mut with_db, STD_TIMERS, CLOCKS);
    let manifest =
        TestManifest::from_msgpack(expect_section(&wasm, TEST_MANIFEST_SECTION)).unwrap();
    let test = |name: &str| {
        manifest
            .tests
            .iter()
            .position(|entry| entry.path == name)
            .unwrap_or_else(|| panic!("{name} in the manifest")) as u32
    };
    let component = wrap(&wasm);
    for clock in ["monotonic-clock", "system-clock", "timezone"] {
        let import = format!("import wasi:clocks/{clock}@0.3.0;");
        assert!(component.world.contains(&import), "{}", component.world);
    }

    // A zone an hour east of UTC at the instant the wall clock gave, and
    // none anywhere else.
    fn an_hour_east(when: Instant) -> Option<i64> {
        (when == WALL).then_some(3_600 * 1_000_000_000)
    }
    fn no_zone(_: Instant) -> Option<i64> {
        None
    }
    let wire = |zone: fn(Instant) -> Option<i64>| {
        move |linker: &mut Linker<()>| {
            let mut clock = linker
                .instance("wasi:clocks/monotonic-clock@0.3.0")
                .unwrap();
            clock.func_wrap("now", |_, ()| Ok((42u64,))).unwrap();
            let mut clock = linker.instance("wasi:clocks/system-clock@0.3.0").unwrap();
            clock.func_wrap("now", |_, ()| Ok((WALL,))).unwrap();
            let mut timezone = linker.instance("wasi:clocks/timezone@0.3.0").unwrap();
            timezone
                .func_wrap("utc-offset", move |_, (when,): (Instant,)| {
                    Ok((zone(when),))
                })
                .unwrap();
        }
    };

    // Std's monotonic clock declares its waits, `{extern async}` blocks:
    // the component is called through the async API.
    let mut plc = AsyncPlc::load_with(&component.bytes, wire(an_hour_east));
    plc.init().unwrap();
    for name in ["test_monotonic", "test_wall", "test_offset"] {
        assert_eq!(plc.run_test(test(name)), Ok(TestState::Passed), "{name}");
    }

    let mut plc = AsyncPlc::load_with(&component.bytes, wire(no_zone));
    plc.init().unwrap();
    assert_eq!(
        plc.run_test(test("test_offset")),
        Err(TestError::Failed("the host has no time zone".to_string()))
    );
    assert_eq!(plc.run_test(test("test_wall")), Ok(TestState::Passed));
}

/// What `stamp` returns: its outputs, then the seconds under its own name.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct StampOutputs {
    calls: i32,
    nanoseconds: u32,
    stamp: i64,
}

/// A record of scalars a WASI function returns comes back in VAR_OUTPUT,
/// one for each of its fields in order: the system clock's `instant`, its
/// seconds then its nanoseconds, typed as WASI's WIT types `now`. What an
/// export wrote before it called the import is still there after.
#[rstest]
fn a_wasi_record_comes_back_in_outputs(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'wasi:clocks/system-clock@0.3.0' 'now'}
        FUNCTION Now
        VAR_OUTPUT seconds : LINT; nanoseconds : UDINT; END_VAR
        END_FUNCTION

        {export}
        FUNCTION Stamp : LINT
        VAR_OUTPUT calls : DINT; nanoseconds : UDINT; END_VAR
        VAR seconds : LINT; END_VAR
            calls := 1;
            Now(seconds => seconds, nanoseconds => nanoseconds);
            Stamp := seconds;
        END_FUNCTION
    "#;
    let component = build(&mut with_db, source).expect("the module wraps");
    assert!(
        component
            .world
            .contains("import wasi:clocks/system-clock@0.3.0;"),
        "{}",
        component.world
    );
    let mut plc = Plc::load_with(&component.bytes, |linker| {
        let mut clock = linker.instance("wasi:clocks/system-clock@0.3.0").unwrap();
        clock.func_wrap("now", |_, ()| Ok((WALL,))).unwrap();
    });
    plc.init().unwrap();
    assert_eq!(
        plc.call("stamp", ()),
        Ok(StampOutputs {
            calls: 1,
            nanoseconds: WALL.nanoseconds,
            stamp: WALL.seconds,
        })
    );
}

/// A component whose host defines async functions, or whose module lowers
/// an import async, as Std's generated `{extern async}` blocks are in a
/// debug build: wasmtime runs either through its async API only, each call
/// driven to its end here, the host's functions finishing when their test
/// opens a [`Gate`].
struct AsyncPlc {
    store: wasmtime::Store<()>,
    instance: Instance,
}

/// Polls `future` to its end on this thread: the futures these tests' hosts
/// make wait on a [`Gate`], never on a clock or a socket.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        std::thread::yield_now();
    }
}

impl AsyncPlc {
    fn load_with(bytes: &[u8], wire: impl FnOnce(&mut Linker<()>)) -> Self {
        let mut config = wasmtime::Config::new();
        config.wasm_exceptions(true);
        config.wasm_component_model_async(true);
        let engine = wasmtime::Engine::new(&config).expect("an engine");
        let component = Component::new(&engine, bytes).expect("a valid component");
        let mut linker = Linker::<()>::new(&engine);
        wire(&mut linker);
        linker
            .define_unknown_imports_as_traps(&component)
            .expect("its imports stubbed");
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = block_on(linker.instantiate_async(&mut store, &component))
            .expect("the component instantiates");
        Self { store, instance }
    }

    fn func<P, R>(&mut self, name: &str) -> TypedFunc<P, R>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower,
        R: wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        let control = self
            .instance
            .get_export_index(&mut self.store, None, CONTROL)
            .expect("the component exports its control interface");
        let func = self
            .instance
            .get_export_index(&mut self.store, Some(&control), name)
            .unwrap_or_else(|| panic!("the interface has `{name}`"));
        self.instance
            .get_typed_func::<P, R>(&mut self.store, &func)
            .unwrap_or_else(|e| panic!("`{name}`: {e}"))
    }

    fn init(&mut self) -> Result<(), String> {
        let init = self.func::<(), (Result<(), String>,)>("init");
        block_on(init.call_async(&mut self.store, ()))
            .expect("init returns")
            .0
    }

    /// The test at `test` in the manifest, one call of it.
    fn run_test(&mut self, test: u32) -> Result<TestState, TestError> {
        let run = self.func::<(u32,), (Result<TestState, TestError>,)>("run-test");
        block_on(run.call_async(&mut self.store, (test,)))
            .expect("run-test returns")
            .0
    }

    /// One scan of the task at `task`, its outputs as words.
    fn scan(&mut self, task: u32) -> Result<Vec<i32>, ScanError> {
        let run = self.func::<(u32, &[u8]), (Result<Vec<u8>, ScanError>,)>("run-task");
        let outputs = block_on(run.call_async(&mut self.store, (task, &[] as &[u8])))
            .expect("run-task returns")
            .0?;
        Ok(outputs
            .chunks(4)
            .map(|word| i32::from_le_bytes(word.try_into().unwrap()))
            .collect())
    }
}

/// What lets a host's async functions finish: opening it wakes each call
/// waiting on it, as finished I/O wakes the call it was for.
#[derive(Default)]
struct Gate {
    open: std::sync::atomic::AtomicBool,
    wakers: std::sync::Mutex<Vec<std::task::Waker>>,
}

impl Gate {
    fn open(&self) {
        self.open.store(true, std::sync::atomic::Ordering::SeqCst);
        for waker in self.wakers.lock().unwrap().drain(..) {
            waker.wake();
        }
    }

    /// A future that is ready once the gate is open, with `value`.
    fn wait<T: Send + 'static>(
        gate: std::sync::Arc<Gate>,
        value: T,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = wasmtime::Result<T>> + Send>> {
        let mut value = Some(value);
        Box::pin(std::future::poll_fn(move |cx| {
            if gate.open.load(std::sync::atomic::Ordering::SeqCst) {
                std::task::Poll::Ready(Ok(value.take().expect("polled once ready")))
            } else {
                gate.wakers.lock().unwrap().push(cx.waker().clone());
                std::task::Poll::Pending
            }
        }))
    }
}

/// A task that calls WASI's `wait-for` through a block at every scan, and
/// counts the scans and the calls that finished.
const WAITING: &str = r#"
    {extern async 'wasi:clocks/monotonic-clock@0.3.0' 'wait-for'}
    FUNCTION_BLOCK WAIT_FOR
    VAR_INPUT how_long : LTIME; END_VAR
    VAR_OUTPUT DONE : BOOL; END_VAR
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL finished : DINT; scans : DINT; END_VAR
    VAR wait : WAIT_FOR; END_VAR
        wait(how_long := LT#5ms);
        scans := scans + 1;
        IF wait.DONE THEN
            finished := finished + 1;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        finished AT %QD0 : DINT;
        scans AT %QD4 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A block's call is started by a scan and checked by the next ones, which
/// never wait: until the host finishes, DONE stays FALSE. The scan after
/// the host finished sees it, and a call the host finishes at once is DONE
/// in the scan that made it. The host gets the call's parameter.
#[rstest]
fn a_block_starts_its_call_and_checks_it_at_each_scan(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, WAITING).expect("the module wraps");
    let gate = std::sync::Arc::new(Gate::default());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (host, seen) = (gate.clone(), asked.clone());
    let mut plc = AsyncPlc::load_with(&component.bytes, move |linker| {
        let mut clock = linker
            .instance("wasi:clocks/monotonic-clock@0.3.0")
            .unwrap();
        clock
            .func_wrap_concurrent("wait-for", move |_, (how_long,): (u64,)| {
                seen.lock().unwrap().push(how_long);
                Gate::wait(host.clone(), ())
            })
            .unwrap();
    });
    plc.init().unwrap();
    for scan in 1..=3 {
        assert_eq!(plc.scan(0), Ok(vec![0, scan]), "the host has not finished");
    }
    assert_eq!(*asked.lock().unwrap(), [5_000_000], "one call, of 5 ms");
    gate.open();
    let finished: Vec<i32> = (0..3).map(|_| plc.scan(0).unwrap()[0]).collect();
    assert!(
        finished[0] <= 1 && finished[1] == 1,
        "the call is DONE once, within two scans of the host finishing: {finished:?}"
    );
    // The next calls the host finishes at once: DONE in the scan that made
    // each of them, one a scan.
    let before = plc.scan(0).unwrap()[0];
    assert_eq!(plc.scan(0).unwrap()[0], before + 1);
    assert_eq!(plc.scan(0).unwrap()[0], before + 2);
}

/// FUNCTIONs that move a block they do not hold: the PROGRAM's, handed as
/// VAR_IN_OUT, and a global's, reached through VAR_EXTERNAL.
const HANDED: &str = r#"
    {extern async 'wasi:clocks/monotonic-clock@0.3.0' 'wait-for'}
    FUNCTION_BLOCK WAIT_FOR
    VAR_INPUT how_long : LTIME; END_VAR
    VAR_OUTPUT DONE : BOOL; END_VAR
    END_FUNCTION_BLOCK

    FUNCTION Step : BOOL
    VAR_IN_OUT wait : WAIT_FOR; END_VAR
        wait(how_long := LT#5ms);
        Step := wait.DONE;
    END_FUNCTION

    FUNCTION StepShared : BOOL
    VAR_EXTERNAL shared : WAIT_FOR; END_VAR
        shared(how_long := LT#7ms);
        StepShared := shared.DONE;
    END_FUNCTION

    PROGRAM P
    VAR_EXTERNAL mine_done : DINT; shared_done : DINT; END_VAR
    VAR mine : WAIT_FOR; END_VAR
        IF Step(wait := mine) THEN
            mine_done := mine_done + 1;
        END_IF;
        IF StepShared() THEN
            shared_done := shared_done + 1;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        shared : WAIT_FOR;
        mine_done AT %QD0 : DINT;
        shared_done AT %QD4 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// A FUNCTION moves a block one step per call wherever the block lives: the
/// call is in the block's instance, not in the FUNCTION's frame, so it
/// starts in one scan and finishes at a later one, as when the PROGRAM calls
/// the block itself.
#[rstest]
fn a_function_moves_a_block_it_does_not_hold(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, HANDED).expect("the module wraps");
    let gate = std::sync::Arc::new(Gate::default());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (host, seen) = (gate.clone(), asked.clone());
    let mut plc = AsyncPlc::load_with(&component.bytes, move |linker| {
        let mut clock = linker
            .instance("wasi:clocks/monotonic-clock@0.3.0")
            .unwrap();
        clock
            .func_wrap_concurrent("wait-for", move |_, (how_long,): (u64,)| {
                seen.lock().unwrap().push(how_long);
                Gate::wait(host.clone(), ())
            })
            .unwrap();
    });
    plc.init().unwrap();
    for _ in 0..3 {
        assert_eq!(plc.scan(0), Ok(vec![0, 0]), "the host has not finished");
    }
    assert_eq!(
        *asked.lock().unwrap(),
        [5_000_000, 7_000_000],
        "one call each, from its own block"
    );
    gate.open();
    let finished = (0..3).map(|_| plc.scan(0).unwrap()).last().unwrap();
    assert!(
        finished[0] >= 1 && finished[1] >= 1,
        "both calls finished, each in its block: {finished:?}"
    );
    // The host now finishes each call at once: DONE in every scan.
    assert_eq!(plc.scan(0).unwrap(), vec![finished[0] + 1, finished[1] + 1]);
}

/// What `fetch` returns: the fields of its result, its DONE left out.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct FetchOutputs {
    value: u32,
    ok: bool,
}

/// Two blocks of one async import from a host's module, each its own call:
/// five values, a STRING among them, passed in memory, and a result of two
/// fields, written into each block's VAR_OUTPUTs.
const FETCHING: &str = r#"
    {extern async 'probe' 'fetch'}
    FUNCTION_BLOCK FETCH
    VAR_INPUT a : DINT; b : DINT; c : DINT; label : STRING[8]; END_VAR
    VAR_OUTPUT DONE : BOOL; value : UDINT; ok : BOOL; END_VAR
    END_FUNCTION_BLOCK

    PROGRAM P
    VAR_EXTERNAL first : UDINT; second : UDINT; END_VAR
    VAR one : FETCH; two : FETCH; END_VAR
        one(a := 1, b := 2, c := 3, label := 'ab');
        two(a := 10, b := 20, c := 30, label := 'xyz');
        IF one.DONE AND one.ok THEN
            first := one.value;
        END_IF;
        IF two.DONE AND two.ok THEN
            second := two.value;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        first AT %QD0 : UDINT;
        second AT %QD4 : UDINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// The world declares the host's async function an `async func`, its
/// result the record of the block's VAR_OUTPUTs but DONE.
#[rstest]
fn a_host_s_async_function_is_an_async_func(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, FETCHING).expect("the module wraps");
    assert!(
        component.world.contains(
            "  import probe: interface {
    record fetch-outputs {
      value: u32,
      ok: bool,
    }
    fetch: async func(a: s32, b: s32, c: s32, label: string) -> fetch-outputs;
  }"
        ),
        "{}",
        component.world
    );
}

/// Each block's call reaches the host with its own parameters, and its
/// result lands in that block once the host finished.
#[rstest]
fn each_block_gets_its_own_call_s_result(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, FETCHING).expect("the module wraps");
    let gate = std::sync::Arc::new(Gate::default());
    let labels = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (host, seen) = (gate.clone(), labels.clone());
    let mut plc = AsyncPlc::load_with(&component.bytes, move |linker| {
        let mut probe = linker.instance("probe").unwrap();
        probe
            .func_wrap_concurrent(
                "fetch",
                move |_, (a, b, c, label): (i32, i32, i32, String)| {
                    let value = (a + b + c) as u32 * 100 + label.len() as u32;
                    seen.lock().unwrap().push(label);
                    Gate::wait(host.clone(), (FetchOutputs { value, ok: true },))
                },
            )
            .unwrap();
    });
    plc.init().unwrap();
    assert_eq!(plc.scan(0), Ok(vec![0, 0]));
    assert_eq!(plc.scan(0), Ok(vec![0, 0]));
    assert_eq!(
        *labels.lock().unwrap(),
        ["ab", "xyz"],
        "one call each, so far"
    );
    gate.open();
    let outputs = (0..3).map(|_| plc.scan(0).unwrap()).last().unwrap();
    assert_eq!(outputs, vec![602, 6003]);
}

/// The declaration says whether a function is async, and the build checks
/// it against WASI's WIT: a block imports an `async func`, and a FUNCTION a
/// `func`. A scan never waits for a FUNCTION's call. The error names the
/// declaration.
#[rstest]
fn the_build_checks_async_against_wasi(mut with_db: db::RootDatabase) {
    let block_of_a_func = r#"
        {extern async 'wasi:clocks/monotonic-clock@0.3.0' 'now'}
        FUNCTION_BLOCK NOW
        VAR_OUTPUT DONE : BOOL; mark : ULINT; END_VAR
        END_FUNCTION_BLOCK

        PROGRAM P
        VAR now : NOW; END_VAR
            now();
        END_PROGRAM
    "#;
    assert_eq!(
        build(&mut with_db, block_of_a_func).err(),
        Some(
            "`NOW` imports `now` of `wasi:clocks/monotonic-clock@0.3.0` with {extern async}, \
             and its package's WIT declares it a `func`: import it with {extern} on a FUNCTION"
                .to_string()
        )
    );

    let function_of_an_async_func = r#"
        {extern 'wasi:clocks/monotonic-clock@0.3.0' 'wait-for'}
        FUNCTION WAIT_FOR
        VAR_INPUT how_long : LTIME; END_VAR
        END_FUNCTION

        {export}
        FUNCTION Pause
            WAIT_FOR(how_long := LT#1s);
        END_FUNCTION
    "#;
    let mut db = db::RootDatabase::default();
    assert_eq!(
        build(&mut db, function_of_an_async_func).err(),
        Some(
            "`WAIT_FOR` imports `wait-for` of `wasi:clocks/monotonic-clock@0.3.0` with \
             {extern}, and its package's WIT declares it an `async func`: import it with {extern \
             async} on a FUNCTION_BLOCK"
                .to_string()
        )
    );
}

/// An `{extern}` nothing calls is not imported, so the build does not check
/// it against its package's WIT either, as a linker checks only what it
/// links: a misspelled function of WASI's builds until something calls it.
#[rstest]
fn an_extern_nothing_calls_is_not_checked(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'wasi:clocks/monotonic-clock@0.3.0' 'nwo'}
        FUNCTION NOW : ULINT
        END_FUNCTION

        PROGRAM P
        VAR n : ULINT; END_VAR
            n := n + 1;
        END_PROGRAM
    "#;
    let component = build(&mut with_db, source).expect("nothing calls it");
    assert!(
        !component.world.contains("wasi:clocks"),
        "{}",
        component.world
    );
}

/// The build checks each WASI import against WASI's WIT, and names the
/// declaration: a function the interface has, and for a stream's or a
/// future's built-in, a number that names one of the function's streams and
/// futures, of the built-in's kind. wit-component refuses each of these too,
/// but names the import rather than the POU that declares it.
#[rstest]
#[case::number_past_the_last(
    "{extern 'wasi:cli/stdout@0.3.0' '[future-drop-readable-2]write-via-stream'}
     FUNCTION DROP_FUTURE
     VAR_INPUT future : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
         DROP_FUTURE(future := 1);
     END_PROGRAM",
    "`DROP_FUTURE` imports `[future-drop-readable-2]write-via-stream` of \
     `wasi:cli/stdout@0.3.0`, and the type of `write-via-stream` numbers its streams and \
     futures from 0 to 1"
)]
#[case::other_kind(
    "{extern 'wasi:cli/stdout@0.3.0' '[stream-drop-readable-1]write-via-stream'}
     FUNCTION DROP_READER
     VAR_INPUT stream : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
         DROP_READER(stream := 1);
     END_PROGRAM",
    "`DROP_READER` imports `[stream-drop-readable-1]write-via-stream` of \
     `wasi:cli/stdout@0.3.0`, and number 1 of the streams and futures of \
     `write-via-stream`'s type is a future"
)]
#[case::no_such_function(
    "{extern 'wasi:cli/stdout@0.3.0' '[stream-new-0]write-to-stream'}
     FUNCTION NEW_STREAM
     VAR_OUTPUT readable : UDINT; writable : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
     VAR r : UDINT; w : UDINT; END_VAR
         NEW_STREAM(readable => r, writable => w);
     END_PROGRAM",
    "`NEW_STREAM` imports `[stream-new-0]write-to-stream` of `wasi:cli/stdout@0.3.0`, and \
     its package's WIT declares no function `write-to-stream` there"
)]
#[case::misspelled(
    "{extern 'wasi:clocks/monotonic-clock@0.3.0' 'nwo'}
     FUNCTION NOW : ULINT
     END_FUNCTION

     PROGRAM P
     VAR n : ULINT; END_VAR
         n := NOW();
     END_PROGRAM",
    "`NOW` imports `nwo` of `wasi:clocks/monotonic-clock@0.3.0`, and its package's WIT declares no \
     function `nwo` there"
)]
#[case::no_such_method(
    "{extern 'wasi:filesystem/types@0.3.0' '[method]descriptor.read-via-pipe'}
     FUNCTION READ_VIA_PIPE
     VAR_INPUT dir : UDINT; offset : ULINT; END_VAR
     VAR_OUTPUT stream : UDINT; finished : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
     VAR s : UDINT; f : UDINT; END_VAR
         READ_VIA_PIPE(dir := 1, offset := 0, stream => s, finished => f);
     END_PROGRAM",
    "`READ_VIA_PIPE` imports `[method]descriptor.read-via-pipe` of \
     `wasi:filesystem/types@0.3.0`, and its package's WIT declares no function \
     `[method]descriptor.read-via-pipe` there"
)]
#[case::no_such_resource(
    "{extern 'wasi:filesystem/types@0.3.0' '[resource-drop]directory'}
     FUNCTION DROP_DIRECTORY
     VAR_INPUT handle : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
         DROP_DIRECTORY(handle := 1);
     END_PROGRAM",
    "`DROP_DIRECTORY` imports `[resource-drop]directory` of `wasi:filesystem/types@0.3.0`, \
     and its package's WIT declares no resource `directory` there"
)]
#[case::async_method_on_a_function(
    "{extern 'wasi:filesystem/types@0.3.0' '[method]descriptor.open-at'}
     FUNCTION OPEN_AT : UDINT
     VAR_INPUT dir : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
     VAR o : UDINT; END_VAR
         o := OPEN_AT(dir := 1);
     END_PROGRAM",
    "`OPEN_AT` imports `[method]descriptor.open-at` of `wasi:filesystem/types@0.3.0` with \
     {extern}, and its package's WIT declares it an `async func`: import it with {extern async} on \
     a FUNCTION_BLOCK"
)]
#[case::number_past_a_method_s_last(
    "{extern 'wasi:filesystem/types@0.3.0' '[future-drop-readable-2][method]descriptor.read-via-stream'}
     FUNCTION DROP_FUTURE
     VAR_INPUT future : UDINT; END_VAR
     END_FUNCTION

     PROGRAM P
         DROP_FUTURE(future := 1);
     END_PROGRAM",
    "`DROP_FUTURE` imports `[future-drop-readable-2][method]descriptor.read-via-stream` of \
     `wasi:filesystem/types@0.3.0`, and the type of `[method]descriptor.read-via-stream` \
     numbers its streams and futures from 0 to 1"
)]
fn the_build_checks_wasi_imports_against_wasi_s_wit(
    mut with_db: db::RootDatabase,
    #[case] source: &str,
    #[case] error: &str,
) {
    assert_eq!(build(&mut with_db, source).err().as_deref(), Some(error));
}

/// A stream's read or write moves what the stream carries, which the build
/// checks against WASI's WIT: bytes, in a STRING or an ARRAY OF BYTE, or a
/// resource's handles, which a read takes into an ARRAY OF UDINT. The host
/// writes each element at the stream's own width, which a buffer of other
/// elements does not hold. A stream of anything else no block moves yet.
#[rstest]
#[case::bytes_from_a_stream_of_handles(
    "{extern async 'wasi:sockets/types@0.3.0' '[stream-read-0][method]tcp-socket.listen'}
     FUNCTION_BLOCK ACCEPT
     VAR_INPUT stream : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; data : ARRAY[0..15] OF BYTE; read : UDINT; closed : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR accept : ACCEPT; END_VAR
         accept(stream := 1);
     END_PROGRAM",
    "`ACCEPT` imports `[stream-read-0][method]tcp-socket.listen` of \
     `wasi:sockets/types@0.3.0`, and number 0 of the streams and futures of \
     `[method]tcp-socket.listen`'s type carries a resource's handles, which an ARRAY OF \
     UDINT holds"
)]
#[case::text_from_a_stream_of_handles(
    "{extern async 'wasi:sockets/types@0.3.0' '[stream-read-0][method]tcp-socket.listen'}
     FUNCTION_BLOCK ACCEPT
     VAR_INPUT stream : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; data : STRING[16]; read : UDINT; closed : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR accept : ACCEPT; END_VAR
         accept(stream := 1);
     END_PROGRAM",
    "`ACCEPT` imports `[stream-read-0][method]tcp-socket.listen` of \
     `wasi:sockets/types@0.3.0`, and number 0 of the streams and futures of \
     `[method]tcp-socket.listen`'s type carries a resource's handles, which an ARRAY OF \
     UDINT holds"
)]
#[case::handles_from_a_stream_of_bytes(
    "{extern async 'wasi:cli/stdin@0.3.0' '[stream-read-0]read-via-stream'}
     FUNCTION_BLOCK READ_HANDLES
     VAR_INPUT stream : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; data : ARRAY[0..15] OF UDINT; read : UDINT; closed : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR read : READ_HANDLES; END_VAR
         read(stream := 1);
     END_PROGRAM",
    "`READ_HANDLES` imports `[stream-read-0]read-via-stream` of `wasi:cli/stdin@0.3.0`, \
     and number 0 of the streams and futures of `read-via-stream`'s type carries bytes, \
     which a STRING or an ARRAY OF BYTE holds"
)]
#[case::bytes_into_a_stream_of_handles(
    "{extern async 'wasi:sockets/types@0.3.0' '[stream-write-0][method]tcp-socket.listen'}
     FUNCTION_BLOCK HAND_OVER
     VAR_INPUT stream : UDINT; data : STRING[16]; END_VAR
     VAR_OUTPUT DONE : BOOL; written : UDINT; closed : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR hand_over : HAND_OVER; END_VAR
         hand_over(stream := 1, data := 'socket');
     END_PROGRAM",
    "`HAND_OVER` imports `[stream-write-0][method]tcp-socket.listen` of \
     `wasi:sockets/types@0.3.0`, and number 0 of the streams and futures of \
     `[method]tcp-socket.listen`'s type carries a resource's handles, which no block \
     writes yet"
)]
#[case::entries_of_a_directory(
    "{extern async 'wasi:filesystem/types@0.3.0' '[stream-read-0][method]descriptor.read-directory'}
     FUNCTION_BLOCK READ_ENTRIES
     VAR_INPUT stream : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; data : ARRAY[0..15] OF BYTE; read : UDINT; closed : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR read : READ_ENTRIES; END_VAR
         read(stream := 1);
     END_PROGRAM",
    "`READ_ENTRIES` imports `[stream-read-0][method]descriptor.read-directory` of \
     `wasi:filesystem/types@0.3.0`, and number 0 of the streams and futures of \
     `[method]descriptor.read-directory`'s type carries neither bytes nor handles, which \
     no block moves yet"
)]
fn the_build_checks_what_a_stream_s_read_or_write_moves(
    mut with_db: db::RootDatabase,
    #[case] source: &str,
    #[case] error: &str,
) {
    assert_eq!(build(&mut with_db, source).err().as_deref(), Some(error));
}

/// A declaration's outputs hold the whole result, or a future read's whole
/// value, which the build checks against WASI's WIT: one that is not passed
/// as values the host writes where the call points, past outputs that are
/// too few, over what follows. A sync call's record of two outputs takes 4
/// bytes of a result of an address or an error code, and one output 8 of
/// an instant; an async call's flag takes 1 of a result of flags or an error
/// code, and no output none of it; a future read that declares no output
/// takes nothing of the result stdin's future holds; a value returned as a
/// UDINT takes half of a `u64`.
#[rstest]
#[case::a_sync_call_s_record(
    "{extern 'wasi:sockets/types@0.3.0' '[method]tcp-socket.get-local-address'}
     FUNCTION LOCAL_ADDRESS
     VAR_INPUT self : UDINT; END_VAR
     VAR_OUTPUT failed : BOOL; port : UINT; END_VAR
     END_FUNCTION

     PROGRAM P
     VAR failed : BOOL; port : UINT; END_VAR
         LOCAL_ADDRESS(self := 1, failed => failed, port => port);
     END_PROGRAM",
    "`LOCAL_ADDRESS` imports `[method]tcp-socket.get-local-address` of \
     `wasi:sockets/types@0.3.0`, whose result takes 36 bytes, where its outputs take 4: \
     declare outputs for the whole result"
)]
#[case::a_sync_call_s_one_output(
    "{extern 'wasi:clocks/system-clock@0.3.0' 'now'}
     FUNCTION NOW
     VAR_OUTPUT seconds : LINT; END_VAR
     END_FUNCTION

     PROGRAM P
     VAR seconds : LINT; END_VAR
         NOW(seconds => seconds);
     END_PROGRAM",
    "`NOW` imports `now` of `wasi:clocks/system-clock@0.3.0`, whose result takes 16 bytes, \
     where its outputs take 8: declare outputs for the whole result"
)]
#[case::an_async_call_s_result(
    "{extern async 'wasi:filesystem/types@0.3.0' '[method]descriptor.get-flags'}
     FUNCTION_BLOCK GET_FLAGS
     VAR_INPUT self : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; failed : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR flags : GET_FLAGS; END_VAR
         flags(self := 1);
     END_PROGRAM",
    "`GET_FLAGS` imports `[method]descriptor.get-flags` of `wasi:filesystem/types@0.3.0`, \
     whose result takes 20 bytes, where its outputs take 1: declare outputs for the whole \
     result"
)]
#[case::an_async_call_with_no_output(
    "{extern async 'wasi:filesystem/types@0.3.0' '[method]descriptor.get-flags'}
     FUNCTION_BLOCK GET_FLAGS
     VAR_INPUT self : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR flags : GET_FLAGS; END_VAR
         flags(self := 1);
     END_PROGRAM",
    "`GET_FLAGS` imports `[method]descriptor.get-flags` of `wasi:filesystem/types@0.3.0`, \
     whose result takes 20 bytes, where its outputs take 0: declare outputs for the whole \
     result"
)]
#[case::a_future_s_value(
    "{extern async 'wasi:cli/stdin@0.3.0' '[future-read-1]read-via-stream'}
     FUNCTION_BLOCK READ_END
     VAR_INPUT future : UDINT; END_VAR
     VAR_OUTPUT DONE : BOOL; END_VAR
     END_FUNCTION_BLOCK

     PROGRAM P
     VAR ending : READ_END; END_VAR
         ending(future := 1);
     END_PROGRAM",
    "`READ_END` imports `[future-read-1]read-via-stream` of `wasi:cli/stdin@0.3.0`, whose \
     value takes 2 bytes, where its outputs take 0: declare outputs for the whole value"
)]
#[case::a_value_returned_narrower(
    "{extern 'wasi:random/random@0.3.0' 'get-random-u64'}
     FUNCTION RANDOM : UDINT
     END_FUNCTION

     PROGRAM P
     VAR x : UDINT; END_VAR
         x := RANDOM();
     END_PROGRAM",
    "`RANDOM` imports `get-random-u64` of `wasi:random/random@0.3.0`, whose result takes 8 \
     bytes, where its outputs take 4: declare outputs for the whole result"
)]
fn the_build_checks_that_a_result_fits_its_outputs(
    mut with_db: db::RootDatabase,
    #[case] source: &str,
    #[case] error: &str,
) {
    assert_eq!(build(&mut with_db, source).err().as_deref(), Some(error));
}

/// A resource's functions are imported under the names WIT gives them, and
/// wit-component takes their core forms: a method that returns its result
/// where the module points, an async method lowered async, the drop of a
/// handle, and a stream's built-in under a method's name. The component
/// imports the interface that declares the resource.
#[rstest]
fn a_resource_s_functions_build_into_a_component(mut with_db: db::RootDatabase) {
    let source = r#"
        {extern 'wasi:filesystem/types@0.3.0' '[method]descriptor.read-via-stream'}
        FUNCTION READ_VIA_STREAM
        VAR_INPUT dir : UDINT; offset : ULINT; END_VAR
        VAR_OUTPUT stream : UDINT; finished : UDINT; END_VAR
        END_FUNCTION

        {extern async 'wasi:filesystem/types@0.3.0' '[method]descriptor.open-at'}
        FUNCTION_BLOCK OPEN_AT
        VAR_INPUT
            dir : UDINT; path_flags : BYTE; path : STRING[255]; open_flags : BYTE; flags : BYTE;
        END_VAR
        // The error code, past `value`, lands in the words after it.
        VAR_OUTPUT DONE : BOOL; failed : BOOL; value : UDINT; w1 : LWORD; w2 : LWORD; END_VAR
        END_FUNCTION_BLOCK

        {extern 'wasi:filesystem/types@0.3.0' '[resource-drop]descriptor'}
        FUNCTION DROP_DESCRIPTOR
        VAR_INPUT handle : UDINT; END_VAR
        END_FUNCTION

        {extern 'wasi:filesystem/types@0.3.0' '[stream-drop-readable-0][method]descriptor.read-via-stream'}
        FUNCTION DROP_READER
        VAR_INPUT stream : UDINT; END_VAR
        END_FUNCTION

        PROGRAM Main
        VAR stream, finished : UDINT; open : OPEN_AT; END_VAR
            READ_VIA_STREAM(dir := 1, offset := 0, stream => stream, finished => finished);
            open(dir := 1, path_flags := 0, path := 'a.txt', open_flags := 0, flags := 1);
            DROP_READER(stream := stream);
            DROP_DESCRIPTOR(handle := 1);
        END_PROGRAM
    "#;
    let component = build(&mut with_db, source).expect("the component builds");
    assert!(
        component
            .world
            .contains("import wasi:filesystem/types@0.3.0;"),
        "{}",
        component.world
    );
}

/// A task that calls a host's async function through a block at every
/// scan, with an argument that changes at each, counted where it is
/// evaluated; its output says what the block's input holds.
const TAKING: &str = r#"
    {extern async 'probe' 'take'}
    FUNCTION_BLOCK TAKE
    VAR_INPUT n : DINT; END_VAR
    VAR_OUTPUT DONE : BOOL; got : DINT; END_VAR
    END_FUNCTION_BLOCK

    FUNCTION Count : DINT
    VAR_INPUT n : DINT; END_VAR
    VAR_EXTERNAL evaluated : DINT; END_VAR
        evaluated := evaluated + 1;
        Count := n;
    END_FUNCTION

    PROGRAM P
    VAR_EXTERNAL held : DINT; evaluated : DINT; got : DINT; END_VAR
    VAR taker : TAKE; scans : DINT; END_VAR
        scans := scans + 1;
        taker(n := Count(n := scans));
        held := taker.n;
        IF taker.DONE THEN
            got := taker.got;
        END_IF;
    END_PROGRAM

    CONFIGURATION Cfg
    VAR_GLOBAL
        held AT %QD0 : DINT;
        evaluated AT %QD4 : DINT;
        got AT %QD8 : DINT;
    END_VAR
        RESOURCE Res ON CPU
            TASK T(INTERVAL := T#10ms, PRIORITY := 1);
            PROGRAM Main WITH T : P;
        END_RESOURCE
    END_CONFIGURATION
"#;

/// What `take` returns: the record of the block's VAR_OUTPUTs but DONE.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    wasmtime::component::ComponentType,
    wasmtime::component::Lift,
    wasmtime::component::Lower,
)]
#[component(record)]
struct TakeOutputs {
    got: i32,
}

/// A call reads its inputs from the block's instance: while it runs, a call
/// of the block leaves them as they are, though it still evaluates what it
/// passes. The next call starts with what the scan that starts it passes.
#[rstest]
fn a_running_call_keeps_the_inputs_it_started_with(mut with_db: db::RootDatabase) {
    let component = build(&mut with_db, TAKING).expect("the module wraps");
    let gate = std::sync::Arc::new(Gate::default());
    let taken = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (host, seen) = (gate.clone(), taken.clone());
    let mut plc = AsyncPlc::load_with(&component.bytes, move |linker| {
        let mut probe = linker.instance("probe").unwrap();
        probe
            .func_wrap_concurrent("take", move |_, (n,): (i32,)| {
                seen.lock().unwrap().push(n);
                Gate::wait(host.clone(), (TakeOutputs { got: n * 10 },))
            })
            .unwrap();
    });
    plc.init().unwrap();
    let running: Vec<Vec<i32>> = (0..3).map(|_| plc.scan(0).unwrap()).collect();
    assert_eq!(
        running,
        [vec![1, 1, 0], vec![1, 2, 0], vec![1, 3, 0]],
        "the input the call started with, and each argument evaluated"
    );
    assert_eq!(*taken.lock().unwrap(), [1]);
    gate.open();
    let mut scans = 3;
    let finished = loop {
        let outputs = plc.scan(0).unwrap();
        scans += 1;
        if outputs[2] == 10 || scans == 6 {
            break outputs;
        }
        assert_eq!(outputs[0], 1, "still the call's input");
    };
    assert_eq!(finished[2], 10, "the call's result");
    let next = plc.scan(0).unwrap();
    assert_eq!(
        next[0],
        scans + 1,
        "the next call takes the scan's argument"
    );
    assert_eq!(*taken.lock().unwrap(), [1, scans + 1]);
}
