// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! What must hold of a module the compiler emitted: it validates, its custom
//! sections decode and agree with it, and it runs the way a host runs it.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock};

use debug_format::{LocatedArea, LocatedMap, RetainMap, ScheduleManifest};
use wasmparser::Payload;
use wasmtime::{
    Engine, ExternType, Func, Instance, Linker, Memory, Module, Store, Trap, Val, ValType,
};

use crate::Finding;

/// The module validates with the proposals rk's output may use, and no
/// others: what a build checks ([`wasm_codegen::validate`]).
pub(crate) fn validate(wasm: &[u8], profile: &str) -> Result<(), Finding> {
    wasm_codegen::validate(wasm)
        .map_err(|e| Finding::new("wasm-validate", format!("{profile} module: {e}")))
}

/// The bytes of the named custom section, if the module has one.
fn custom_section<'a>(wasm: &'a [u8], name: &str) -> Option<&'a [u8]> {
    wasmparser::Parser::new(0)
        .parse_all(wasm)
        .find_map(|payload| match payload {
            Ok(Payload::CustomSection(c)) if c.name() == name => Some(c.data()),
            _ => None,
        })
}

/// The export of the control interface that runs a test: the one function
/// whose body the profiles build differently. A debug build's calls the
/// wrapper of the test it is asked for; a release's runs none, so that the
/// optimizer can drop the tests (`control_run_test` in wasm_codegen).
fn run_test_export() -> String {
    format!("{}#run-test", debug_format::wit::CONTROL_INTERFACE)
}

/// A section's content with the section itself, for comparing two modules.
/// Custom sections are left out: they are what the profiles differ by. So
/// is the body of the function that runs a test ([`run_test_export`]),
/// though not its place: the code section is each body with its length, the
/// one of `run-test` empty.
fn code_and_data(wasm: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut sections = Vec::new();
    let mut imported = 0;
    let mut run_test = None;
    let mut bodies: Vec<&[u8]> = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        let Ok(payload) = payload else { continue };
        match payload {
            Payload::ImportSection(r) => {
                sections.push((2, wasm[r.range()].to_vec()));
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
                    .count();
            }
            Payload::GlobalSection(r) => sections.push((6, wasm[r.range()].to_vec())),
            Payload::ExportSection(r) => {
                run_test = r
                    .into_iter()
                    .flatten()
                    .find(|export| {
                        export.kind == wasmparser::ExternalKind::Func
                            && export.name == run_test_export()
                    })
                    .map(|export| export.index as usize);
            }
            Payload::CodeSectionEntry(body) => bodies.push(&wasm[body.range()]),
            Payload::DataSection(r) => sections.push((11, wasm[r.range()].to_vec())),
            _ => {}
        }
    }
    let skipped = run_test.and_then(|index| index.checked_sub(imported));
    let mut code = Vec::new();
    for (at, body) in bodies.into_iter().enumerate() {
        let body = if Some(at) == skipped { &[][..] } else { body };
        code.extend_from_slice(&(body.len() as u32).to_le_bytes());
        code.extend_from_slice(body);
    }
    sections.push((10, code));
    sections
}

/// "One loader, two profiles: only the sections differ" (`Profile` in
/// wasm_codegen), and the body of `run-test` ([`run_test_export`]). The
/// release keeps every function, test wrappers included, so the memory
/// layout, and therefore every address a monitor or a retain file holds,
/// is the debug build's.
pub(crate) fn same_program(debug: &[u8], release: &[u8]) -> Result<(), Finding> {
    let (d, r) = (code_and_data(debug), code_and_data(release));
    for (id, name) in [(2, "import"), (6, "global"), (10, "code"), (11, "data")] {
        let pick = |s: &[(u8, Vec<u8>)]| s.iter().find(|(i, _)| *i == id).map(|(_, b)| b.clone());
        if pick(&d) != pick(&r) {
            return Err(Finding::new(
                "profiles-diverge",
                format!("the debug and release modules have different {name} sections"),
            ));
        }
    }
    Ok(())
}

/// Every custom section this compiler writes decodes, at the version this
/// toolchain reads, and is internally consistent. A section that fails here
/// fails in the runtime, the debugger or `rk test`, on a module that built.
pub(crate) fn decode_sections(wasm: &[u8]) -> Result<Sections, Finding> {
    let bad =
        |section: &str, why: String| Finding::new("custom-section", format!("`{section}`: {why}"));

    let schedule = match custom_section(wasm, debug_format::SCHEDULE_SECTION) {
        None => None,
        Some(data) => {
            let m = ScheduleManifest::from_msgpack(data)
                .map_err(|e| bad(debug_format::SCHEDULE_SECTION, e.to_string()))?;
            if m.version != debug_format::SCHEDULE_VERSION {
                return Err(bad(
                    debug_format::SCHEDULE_SECTION,
                    format!("version {}", m.version),
                ));
            }
            if let Some(t) = m
                .tasks
                .iter()
                .find(|t| t.period_ticks == 0 && t.single.is_none())
            {
                return Err(bad(
                    debug_format::SCHEDULE_SECTION,
                    format!("task `{}` has neither a period nor a SINGLE", t.name),
                ));
            }
            Some(m)
        }
    };

    let retain = match custom_section(wasm, debug_format::RETAIN_MAP_SECTION) {
        None => None,
        Some(data) => {
            let m = RetainMap::from_msgpack(data)
                .map_err(|e| bad(debug_format::RETAIN_MAP_SECTION, e.to_string()))?;
            if m.version != debug_format::RETAIN_MAP_VERSION {
                return Err(bad(
                    debug_format::RETAIN_MAP_SECTION,
                    format!("version {}", m.version),
                ));
            }
            // The runtime compares the hash to decide whether a retain file
            // still fits: a stale one silently discards retained values.
            if RetainMap::new(m.ranges.clone(), m.size).layout_hash != m.layout_hash {
                return Err(bad(
                    debug_format::RETAIN_MAP_SECTION,
                    "layout_hash is not the hash of its own ranges".to_string(),
                ));
            }
            Some(m)
        }
    };

    let located = match custom_section(wasm, debug_format::LOCATED_MAP_SECTION) {
        None => None,
        Some(data) => {
            let m = LocatedMap::from_msgpack(data)
                .map_err(|e| bad(debug_format::LOCATED_MAP_SECTION, e.to_string()))?;
            if m.version != debug_format::LOCATED_MAP_VERSION {
                return Err(bad(
                    debug_format::LOCATED_MAP_SECTION,
                    format!("version {}", m.version),
                ));
            }
            if LocatedMap::new(m.entries.clone(), m.areas.clone()).layout_hash != m.layout_hash {
                return Err(bad(
                    debug_format::LOCATED_MAP_SECTION,
                    "layout_hash is not the hash of its own entries".to_string(),
                ));
            }
            Some(m)
        }
    };

    // What a host moves a program with: ranges it writes one by one, each
    // short enough for one call, which must not overlap, and the words it
    // waits on.
    if let Some(data) = custom_section(wasm, debug_format::MOVE_MAP_SECTION) {
        let m = debug_format::MoveMap::from_msgpack(data)
            .map_err(|e| bad(debug_format::MOVE_MAP_SECTION, e.to_string()))?;
        if m.version != debug_format::MOVE_MAP_VERSION {
            return Err(bad(
                debug_format::MOVE_MAP_SECTION,
                format!("version {}", m.version),
            ));
        }
        if let Some(pair) = m
            .kept
            .windows(2)
            .find(|pair| pair[0].addr + pair[0].size > pair[1].addr)
        {
            return Err(bad(
                debug_format::MOVE_MAP_SECTION,
                format!(
                    "kept ranges at {} and {} are out of order or overlap",
                    pair[0].addr, pair[1].addr
                ),
            ));
        }
        if let Some(range) = m
            .kept
            .iter()
            .find(|range| range.size == 0 || range.size > debug_format::MOVE_RANGE_MAX)
        {
            return Err(bad(
                debug_format::MOVE_MAP_SECTION,
                format!(
                    "the kept range at {} is {} bytes long",
                    range.addr, range.size
                ),
            ));
        }
        if let Some(word) = m.in_flight.iter().find(|word| {
            m.kept.iter().any(|range| {
                word.addr < range.addr + range.size && range.addr < word.addr + word.size
            })
        }) {
            return Err(bad(
                debug_format::MOVE_MAP_SECTION,
                format!("the word of `{}` is among the kept ranges", word.path),
            ));
        }
        // A resource's cells take the new instance's own handles: none is
        // among what is taken over, and the runs come in address order.
        for handed in &m.resources {
            if handed
                .runs
                .windows(2)
                .any(|pair| pair[0].addr > pair[1].addr)
            {
                return Err(bad(
                    debug_format::MOVE_MAP_SECTION,
                    format!("the runs of `{}` are out of order", handed.ty),
                ));
            }
            for run in &handed.runs {
                for k in 0..run.count {
                    let at = run.addr + k * run.stride;
                    if m.kept
                        .iter()
                        .any(|range| at < range.addr + range.size && range.addr < at + 4)
                    {
                        return Err(bad(
                            debug_format::MOVE_MAP_SECTION,
                            format!("a cell of `{}` at {at} is among the kept ranges", handed.ty),
                        ));
                    }
                }
            }
        }
    }

    macro_rules! decodes {
        ($section:expr, $ty:ty) => {
            if let Some(data) = custom_section(wasm, $section) {
                <$ty>::from_msgpack(data).map_err(|e| bad($section, e.to_string()))?;
            }
        };
    }
    decodes!(
        debug_format::DEBUG_FUNCTIONS_SECTION,
        debug_format::DebugFunctions
    );
    decodes!(debug_format::DEBUG_LINES_SECTION, debug_format::DebugLines);
    decodes!(
        debug_format::DEBUG_LOCALS_SECTION,
        debug_format::DebugLocals
    );
    decodes!(
        debug_format::DEBUG_SYMBOLS_SECTION,
        debug_format::DebugSymbols
    );
    decodes!(
        debug_format::test_manifest::TEST_MANIFEST_SECTION,
        debug_format::test_manifest::TestManifest
    );

    // What the debugger and the monitor load: a module this toolchain just
    // built has nothing for it to complain about.
    let info = debug_format::DebugInfo::from_wasm(wasm);
    if let Some(problem) = info.problems().first() {
        return Err(bad("debug-*", problem.clone()));
    }

    Ok(Sections {
        schedule,
        retain,
        located,
        info,
    })
}

impl Sections {
    /// What the monitor reads at `path` (a variable, an array element, a
    /// member) in `memory`; `None` when the symbols do not resolve it.
    pub(crate) fn value(&self, path: &str, memory: &[u8]) -> Option<debug_format::VarValue> {
        let loc = self.info.resolve(path)?;
        let start = loc.address as usize;
        let bytes = memory.get(start..start + loc.size as usize)?;
        Some(loc.decode(bytes))
    }

    pub(crate) fn info(&self) -> &debug_format::DebugInfo {
        &self.info
    }
}

pub(crate) struct Sections {
    schedule: Option<ScheduleManifest>,
    retain: Option<RetainMap>,
    located: Option<LocatedMap>,
    info: debug_format::DebugInfo,
}

/// One engine for every iteration: building one costs more than most runs.
static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let mut config = wasmtime::Config::new();
    // Every module that raises, asserts or subscripts an array carries the
    // `$rk_exception` tag, which the default config refuses to parse.
    config.wasm_exceptions(true);
    // A fuzzed program loops forever as easily as not.
    config.consume_fuel(true);
    Engine::new(&config).expect("wasmtime engine")
});

/// Per call. Enough for a few thousand loop iterations, little enough that
/// an endless WHILE costs the fuzzer milliseconds.
const FUEL: u64 = 2_000_000;

/// Larger modules are declared valid and not run: the host is not what is
/// under test, and a 1 GiB array is a legal program.
const MAX_PAGES: u64 = 1024;

/// Where the wall clock starts, in seconds since 1970: 2026-01-01 00:00:00 UTC.
const WALL_CLOCK_START: i64 = 1_767_225_600;

/// How far east of UTC the zone is, in nanoseconds: an hour.
const ZONE_OFFSET: i64 = 3_600 * 1_000_000_000;

/// How many scans a program gets. More than one, so a second scan starts
/// from the state the first left, which is where RETAIN and FB instances
/// keep their state.
const SCANS: u64 = 3;

/// Instantiate `wasm` as a host does and drive it: `__init`, then a few
/// scans (the task schedule, or every program body), then each `{test}` and
/// `{export}` function once. A trap the program can ask for (a division by
/// zero, a RAISE, running out of fuel) ends the run and is not a finding.
/// One no well-typed program can cause is.
pub(crate) fn execute(wasm: &[u8], sections: &Sections) -> Result<(), Finding> {
    let Some(mut host) = Host::new(wasm)? else {
        return Ok(());
    };
    check_bands(&mut host.store, &host.instance, host.memory, sections)?;
    if host.run(sections, SCANS)?.is_some() {
        return Ok(());
    }

    // What the monitor does after a scan: read every symbol back.
    let _ = sections.info.read_all_bytes(host.memory.data(&host.store));

    // The `{test}` functions and the `{export}` FUNCTIONs, with zero
    // arguments: the callers a module has besides its schedule.
    let Host {
        mut store,
        instance,
        module,
        ..
    } = host;
    let scans = scan_entries(&mut store, &instance, &module, sections)?;
    let scanned: Vec<&str> = scans
        .iter()
        .flat_map(|t| &t.entries)
        .map(|(n, ..)| n.as_str())
        .collect();
    let others: Vec<(String, Func)> = module
        .exports()
        .filter(|e| matches!(e.ty(), ExternType::Func(_)))
        .map(|e| e.name().to_string())
        .filter(|n| n != "__init" && !scanned.contains(&n.as_str()))
        .filter_map(|n| instance.get_func(&mut store, &n).map(|f| (n, f)))
        .collect();
    for (name, func) in others {
        let ty = func.ty(&store);
        let Some(args) = ty.params().map(|t| zero(&t)).collect::<Option<Vec<Val>>>() else {
            continue;
        };
        let Some(mut results) = ty.results().map(|t| zero(&t)).collect::<Option<Vec<Val>>>() else {
            continue;
        };
        store.set_fuel(FUEL).expect("fuel is enabled");
        if ended(func.call(&mut store, &args, &mut results), &name)?.is_some() {
            return Ok(());
        }
    }
    Ok(())
}

/// The linear memory after `__init` and `scans` scans, for reading the
/// program's variables back. The inner `Err` names the call that ended
/// the run early, the way a program may end.
pub(crate) fn memory_after(
    wasm: &[u8],
    sections: &Sections,
    scans: u64,
) -> Result<Result<Vec<u8>, String>, Finding> {
    let Some(mut host) = Host::new(wasm)? else {
        return Ok(Err(format!(
            "the module asks for more than {MAX_PAGES} pages"
        )));
    };
    Ok(match host.run(sections, scans)? {
        Some(unit) => Err(unit),
        None => Ok(host.memory.data(&host.store).to_vec()),
    })
}

/// A module instantiated the way a host does it: its memory provided, its
/// clock wired, its other imports trapping.
struct Host {
    store: Store<()>,
    instance: Instance,
    module: Module,
    memory: Memory,
}

impl Host {
    /// `None` when the module asks for more memory than [`MAX_PAGES`].
    fn new(wasm: &[u8]) -> Result<Option<Self>, Finding> {
        let engine = &*ENGINE;
        let module = Module::new(engine, wasm)
            .map_err(|e| Finding::new("wasmtime-compile", format!("{e:#}")))?;
        let mut store = Store::new(engine, ());

        let Some(min_pages) = module.exports().find_map(|e| match e.ty() {
            ExternType::Memory(m) => Some(m.minimum()),
            _ => None,
        }) else {
            return Err(Finding::new(
                "module-shape",
                "the module does not export its memory",
            ));
        };
        if min_pages > MAX_PAGES {
            return Ok(None);
        }

        let mut linker = Linker::new(engine);
        // The clock moves a millisecond a call, so timers run and the run
        // reproduces. The wall clock is the same count from a fixed instant,
        // and the zone is one hour east of UTC, so a program reading them
        // reproduces too.
        let clock = Arc::new(AtomicI64::new(0));
        for import in module.imports() {
            let (module_name, name) = (import.module(), import.name());
            let wired = if name == "now" && module_name.contains("monotonic-clock") {
                let clock = clock.clone();
                linker.func_wrap(module_name, name, move || {
                    clock.fetch_add(1_000_000, Ordering::Relaxed)
                })
            } else if name == "now" && module_name.contains("system-clock") {
                let clock = clock.clone();
                rk::test_host::wire_wall(&mut linker, module_name, move || {
                    let elapsed = clock.fetch_add(1_000_000, Ordering::Relaxed);
                    (
                        WALL_CLOCK_START + elapsed / 1_000_000_000,
                        (elapsed % 1_000_000_000) as u32,
                    )
                })
                .map_err(|e| Finding::new("module-shape", format!("{e:#}")))?;
                continue;
            } else if name == "utc-offset" && module_name.contains("timezone") {
                rk::test_host::wire_zone(&mut linker, module_name, |_, _| Some(ZONE_OFFSET))
                    .map_err(|e| Finding::new("module-shape", format!("{e:#}")))?;
                continue;
            } else {
                continue;
            };
            wired.map_err(|e| Finding::new("module-shape", format!("{e:#}")))?;
        }
        linker
            .define_unknown_imports_as_traps(&module)
            .map_err(|e| Finding::new("module-shape", format!("{e:#}")))?;

        // No code of the program runs during instantiation (there is no
        // start function), so a failure here is the module's own shape:
        // typically a data segment beyond the memory it asked for. Copying
        // the data segments is metered wasm since wasmtime 46, and a store
        // starts with no fuel; it is not what the budget bounds, which every
        // call sets again.
        store.set_fuel(u64::MAX).expect("fuel is enabled");
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| Finding::new("instantiate", format!("{e:#}")))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| Finding::new("module-shape", "the module does not export its memory"))?;
        Ok(Some(Self {
            store,
            instance,
            module,
            memory,
        }))
    }

    /// `why`, with the message of the IEC exception it left pending, if it
    /// left one: its payload is the `(ptr, len)` of a STRING in memory.
    fn message(&mut self, why: String) -> String {
        let Some(exn) = self.store.take_pending_exception() else {
            return why;
        };
        let (Ok(Val::I32(ptr)), Ok(Val::I32(len))) =
            (exn.field(&mut self.store, 0), exn.field(&mut self.store, 1))
        else {
            return why;
        };
        let start = ptr as u32 as usize;
        let text = self
            .memory
            .data(&self.store)
            .get(start..start.saturating_add(len as u32 as usize))
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        format!("{why}: {text}")
    }

    /// `__init`, then `scans` scans. `Some` says which call ended the run
    /// the way a program may end, and how.
    fn run(&mut self, sections: &Sections, scans: u64) -> Result<Option<String>, Finding> {
        if let Ok(init) = self
            .instance
            .get_typed_func::<(), ()>(&mut self.store, "__init")
        {
            self.store.set_fuel(FUEL).expect("fuel is enabled");
            if let Some(why) = ended(init.call(&mut self.store, ()), "__init")? {
                return Ok(Some(self.message(why)));
            }
        }
        let tasks = scan_entries(&mut self.store, &self.instance, &self.module, sections)?;
        // Each task's SINGLE at the last look, which starts at FALSE.
        let mut levels = vec![false; tasks.len()];
        for tick in 0..scans {
            for (task, last) in tasks.iter().zip(&mut levels) {
                // Read at the task's turn: a task ahead of it may have just
                // raised it.
                let level = task
                    .single
                    .and_then(|s| s.read(self.memory.data(&self.store)))
                    .unwrap_or(false);
                let previous = std::mem::replace(last, level);
                if !debug_format::task_due(task.period_ticks, tick, level, previous) {
                    continue;
                }
                for (name, func, this) in &task.entries {
                    self.store.set_fuel(FUEL).expect("fuel is enabled");
                    let args: Vec<Val> = this.iter().map(|a| Val::I32(*a)).collect();
                    if let Some(why) = ended(func.call(&mut self.store, &args, &mut []), name)? {
                        return Ok(Some(self.message(why)));
                    }
                }
            }
        }
        Ok(None)
    }
}

fn zero(ty: &ValType) -> Option<Val> {
    Some(match ty {
        ValType::I32 => Val::I32(0),
        ValType::I64 => Val::I64(0),
        ValType::F32 => Val::F32(0),
        ValType::F64 => Val::F64(0),
        _ => return None,
    })
}

/// A scan entry: its name, the function, and its `this` argument when it is
/// a program instance.
type ScanEntry = (String, Func, Option<i32>);

/// What runs together, and when: a task, or an export a module without a
/// CONFIGURATION runs at each scan.
struct ScanTask {
    period_ticks: u64,
    single: Option<debug_format::SingleBit>,
    entries: Vec<ScanEntry>,
}

/// What a scan runs: the tasks of the `rk.schedule` section, whose every
/// binding must resolve, or without one each `() -> ()` export, as a
/// module without a CONFIGURATION is run.
fn scan_entries(
    store: &mut Store<()>,
    instance: &Instance,
    module: &Module,
    sections: &Sections,
) -> Result<Vec<ScanTask>, Finding> {
    let mut tasks = Vec::new();
    if let Some(schedule) = &sections.schedule {
        for task in &schedule.tasks {
            let mut entries = Vec::new();
            for program in &task.programs {
                let func = instance
                    .get_typed_func::<i32, ()>(&mut *store, &program.export)
                    .map_err(|_| {
                        Finding::new(
                            "custom-section",
                            format!(
                                "`rk.schedule` binds `{}` to `{}`, which is not an (i32) -> () export",
                                program.instance, program.export
                            ),
                        )
                    })?;
                entries.push((
                    program.export.clone(),
                    *func.func(),
                    Some(program.instance_addr as i32),
                ));
            }
            tasks.push(ScanTask {
                period_ticks: task.period_ticks,
                single: task.single,
                entries,
            });
        }
        return Ok(tasks);
    }
    for export in module.exports() {
        if export.name() == "__init" {
            continue;
        }
        if let Ok(f) = instance.get_typed_func::<(), ()>(&mut *store, export.name()) {
            tasks.push(ScanTask {
                period_ticks: 1,
                single: None,
                entries: vec![(export.name().to_string(), *f.func(), None)],
            });
        }
    }
    Ok(tasks)
}

/// The retain and located maps name addresses in bands the module exports;
/// every one must lie inside its band, and every band inside the memory.
fn check_bands(
    store: &mut Store<()>,
    instance: &Instance,
    memory: Memory,
    sections: &Sections,
) -> Result<(), Finding> {
    let size = memory.data_size(&*store) as u64;
    let mut band = |base: &str, len: &str| -> Option<(u64, u64)> {
        let b = instance
            .get_global(&mut *store, base)?
            .get(&mut *store)
            .i32()? as u32 as u64;
        let l = instance
            .get_global(&mut *store, len)?
            .get(&mut *store)
            .i32()? as u32 as u64;
        Some((b, b + l))
    };
    let retain = band("retain_base", "retain_size");
    let input = band("input_base", "input_size");
    let output = band("output_base", "output_size");
    let marker = band("marker_base", "marker_size");
    let globals = band("globals_base", "globals_size");

    for (name, b) in [
        ("retain", retain),
        ("input", input),
        ("output", output),
        ("marker", marker),
        ("globals", globals),
    ] {
        if let Some((start, end)) = b
            && (start > end || end > size)
        {
            return Err(Finding::new(
                "memory-layout",
                format!("the {name} band [{start}, {end}) is outside the {size}-byte memory"),
            ));
        }
    }

    if let Some(map) = &sections.retain {
        let Some((start, end)) = retain else {
            return Err(Finding::new(
                "memory-layout",
                "the module has a retain map but exports no retain band",
            ));
        };
        // A component's host finds a range in the list `save-retain` returns
        // by its offset, and sizes that list by the map.
        if map.size.map(u64::from) != Some(end - start) {
            return Err(Finding::new(
                "memory-layout",
                format!(
                    "the retain map says the band is {:?} bytes, the module exports {}",
                    map.size,
                    end - start
                ),
            ));
        }
        for r in &map.ranges {
            let (a, z) = (r.addr as u64, r.addr as u64 + r.size as u64);
            if a < start || z > end {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "retained `{}` at [{a}, {z}) is outside the retain band [{start}, {end})",
                        r.path
                    ),
                ));
            }
            if r.offset.map(u64::from) != Some(a - start) {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "retained `{}` is {} bytes into the retain band, the map says {:?}",
                        r.path,
                        a - start,
                        r.offset
                    ),
                ));
            }
        }
    }

    if let Some(map) = &sections.located {
        for v in &map.entries {
            let (area, b) = match v.area {
                LocatedArea::Input => ("input", input),
                LocatedArea::Output => ("output", output),
                LocatedArea::Marker => ("marker", marker),
            };
            let Some((start, end)) = b else {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "`{}` is located in the {area} area, which the module does not export",
                        v.address
                    ),
                ));
            };
            let (a, z) = (v.addr as u64, v.addr as u64 + v.size as u64);
            if a < start || z > end {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "`{}` ({}) at [{a}, {z}) is outside the {area} band [{start}, {end})",
                        v.address, v.name
                    ),
                ));
            }
            // A component's host finds a cell in the lists `run-task` takes
            // and returns by its offset, and sizes them by the map.
            if v.offset.map(u64::from) != Some(a - start) {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "`{}` is {} bytes into the {area} band, the map says {:?}",
                        v.address,
                        a - start,
                        v.offset
                    ),
                ));
            }
            if map.area_size(v.area).map(u64::from) != Some(end - start) {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "the located map says the {area} band is {:?} bytes, the module exports {}",
                        map.area_size(v.area),
                        end - start
                    ),
                ));
            }
        }
    }

    if let Some(schedule) = &sections.schedule {
        for task in &schedule.tasks {
            for p in &task.programs {
                if p.instance_addr as u64 >= size {
                    return Err(Finding::new(
                        "memory-layout",
                        format!(
                            "program instance `{}` is at {}, beyond the {size}-byte memory",
                            p.instance, p.instance_addr
                        ),
                    ));
                }
            }
            if let Some(single) = task.single
                && (single.addr as u64 >= size || single.bit > 7)
            {
                return Err(Finding::new(
                    "memory-layout",
                    format!(
                        "task `{}` reads SINGLE at byte {} bit {}, beyond the {size}-byte memory",
                        task.name, single.addr, single.bit
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// `Ok(None)` when the call returned, `Ok(Some(why))` when it ended the
/// way a program may end (a trap it asked for, an IEC exception, no fuel
/// left), and a finding when it ended in a way no accepted program can.
fn ended(result: wasmtime::Result<()>, unit: &str) -> Result<Option<String>, Finding> {
    let Err(err) = result else {
        return Ok(None);
    };
    let Some(trap) = err.downcast_ref::<Trap>() else {
        // An uncaught `$rk_exception`: a RAISE, an assertion, a subscript
        // out of range. The program's own fault.
        return Ok(Some(format!("{unit}: uncaught IEC exception")));
    };
    let broken = match trap {
        // IEC has no pointer arithmetic, and every subscript is checked
        // before the access, so no address an accepted program computes
        // leaves the memory.
        Trap::MemoryOutOfBounds => Some("memory-bounds"),
        // The code generator only emits `unreachable` behind a `throw`, and
        // the grafted builtins behind a Rust panic.
        Trap::UnreachableCodeReached => Some("unreachable"),
        // Recursion is refused (E13xx), and nothing else nests this deep.
        Trap::StackOverflow => Some("stack-overflow"),
        _ => None,
    };
    match broken {
        Some(oracle) => Err(Finding::new(oracle, format!("{unit}: {trap}"))),
        None => Ok(Some(format!("{unit}: {trap}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_codegen::Profile;

    /// The debug and the release module of `source`.
    fn profiles(source: &str) -> (Vec<u8>, Vec<u8>) {
        let (db, file) = crate::session::load(source).expect("it parses");
        let mir = crate::session::lower(&db, file).expect("it lowers");
        let build = |profile| wasm_codegen::generate_wasm_profile(&db, &mir, profile).finish();
        (build(Profile::Debug), build(Profile::Release))
    }

    /// The range of each function body in `wasm`.
    fn bodies(wasm: &[u8]) -> Vec<std::ops::Range<usize>> {
        wasmparser::Parser::new(0)
            .parse_all(wasm)
            .filter_map(|payload| match payload.ok()? {
                Payload::CodeSectionEntry(body) => Some(body.range()),
                _ => None,
            })
            .collect()
    }

    /// A program with a test is one program in both profiles, though they
    /// build `run-test` differently; a byte changed in the body of any
    /// other function makes two. Exactly one body is left out, and the
    /// regression `profiles-diverge--a-test-function.st` says it is
    /// `run-test`'s.
    #[test]
    fn only_the_body_of_run_test_may_differ() {
        let (debug, release) = profiles("{test}\nFUNCTION t : INT\n    t := 7;\nEND_FUNCTION\n");
        same_program(&debug, &release).expect("the profiles are one program");
        let unnoticed: Vec<usize> = bodies(&release)
            .into_iter()
            .enumerate()
            .filter(|(_, range)| {
                let mut changed = release.clone();
                changed[range.start + range.len() / 2] ^= 0x01;
                same_program(&debug, &changed).is_ok()
            })
            .map(|(at, _)| at)
            .collect();
        assert_eq!(
            unnoticed.len(),
            1,
            "the bodies a change goes unnoticed in: {unnoticed:?}"
        );
    }
}
