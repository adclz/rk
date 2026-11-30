// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! WebAssembly code generation for IEC 61131-3 programs.
//!
//! Uses the MIR pipeline: HIR → MIR → WASM (via `from_mir`).

pub mod emit_expr;
pub mod emit_stmt;
pub mod mir_cast;

mod async_call;
mod builtins;
pub mod canonical;
pub mod control;
mod exports;
mod graft;

use std::cell::Cell;

use db::WorkspaceDataBase;
use mir::{
    MirModule,
    expr::MirExpr,
    function::{MirExternFunction, MirFunction, MirLinkage, MirParam, MirParamKind, MirStorage},
    stmt::MirStmt,
    types::{MirElementary, MirType},
};
use rustc_hash::FxHashMap;
use wasm_encoder::{Instruction, ValType};

use self::emit_stmt::emit_stmts_with_return;

/// Collect every `Call` callee's Ident → text, for the unresolved-callee
/// panic.
fn walk_stmts_for_callees(
    stmts: &[MirStmt],
    db: &dyn WorkspaceDataBase,
    names: &mut FxHashMap<hir::hir_def::interned::identifier::Ident, String>,
) {
    mir::stmt::for_each_call(stmts, &mut |call| {
        names
            .entry(call.callee)
            .or_insert_with(|| call.callee.text(db).to_string());
    });
}

/// Allocate the per-`For` end/step snapshot locals a body needs (IEC:
/// evaluated once at entry), returning the index pairs in emitter order.
/// Lane-typed.
fn alloc_for_scratch(
    body: &[MirStmt],
    params_len: u32,
    extra_locals: &mut Vec<(u32, ValType)>,
) -> std::collections::VecDeque<(Option<u32>, Option<u32>)> {
    let mut next = params_len + extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
    crate::emit_stmt::for_scratch_requests(body)
        .into_iter()
        .map(|req| {
            let vt = if req.is_64 {
                ValType::I64
            } else {
                ValType::I32
            };
            let mut take = |need: bool| {
                need.then(|| {
                    let idx = next;
                    next += 1;
                    extra_locals.push((1, vt));
                    idx
                })
            };
            (take(req.need_end), take(req.need_step))
        })
        .collect()
}

/// The scratch pairs of the operators in `body` that read their operands twice
/// ([`crate::emit_expr::needs_operand_pair`]). A pack element keeps its position
/// in the first of the 64-bit pair.
fn alloc_pair_scratch(
    body: &[MirStmt],
    params_len: u32,
    extra_locals: &mut Vec<(u32, ValType)>,
) -> crate::emit_expr::PairScratch {
    let (mut int32, mut int64, mut float32, mut float64) = (false, false, false, false);
    for stmt in body {
        stmt.any_expr(&mut |e| {
            if matches!(e, MirExpr::PackElement { .. }) {
                int64 = true;
            }
            if crate::emit_expr::needs_operand_pair(e)
                && let MirExpr::BinOp { ty, .. } = e
            {
                match (ty.is_float(), ty.is_64bit()) {
                    (false, false) => int32 = true,
                    (false, true) => int64 = true,
                    (true, false) => float32 = true,
                    (true, true) => float64 = true,
                }
            }
            int32 && int64 && float32 && float64
        });
    }
    let mut take = |need: bool, vt: ValType| {
        need.then(|| {
            let idx = params_len + extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((2, vt));
            (idx, idx + 1)
        })
    };
    crate::emit_expr::PairScratch {
        i32: take(int32, ValType::I32),
        i64: take(int64, ValType::I64),
        f32: take(float32, ValType::F32),
        f64: take(float64, ValType::F64),
    }
}

/// A local for each value `body` shares ([`MirExpr::Shared`]), in the order
/// they come, by the address of the value: none of them computed yet.
fn alloc_shared_scratch(
    body: &[MirStmt],
    params_len: u32,
    extra_locals: &mut Vec<(u32, ValType)>,
) -> rustc_hash::FxHashMap<usize, (u32, bool)> {
    let mut shared = rustc_hash::FxHashMap::default();
    for stmt in body {
        stmt.any_expr(&mut |e| {
            if let MirExpr::Shared(value) = e
                && let Some(vt) = mir_type_to_val_type(&value.ty)
                && let std::collections::hash_map::Entry::Vacant(slot) =
                    shared.entry(std::sync::Arc::as_ptr(value) as usize)
            {
                let idx = params_len + extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
                extra_locals.push((1, vt));
                slot.insert((idx, false));
            }
            false
        });
    }
    shared
}

/// Whether any function assigns to a buffer-backed STRING field or global;
/// those need `rk.str_assign` grafted even without STRING locals.
fn module_assigns_static_string(module: &MirModule) -> bool {
    module
        .functions
        .iter()
        .any(|f| stmts_assign_static_string(&f.body))
}

fn stmts_assign_static_string(stmts: &[MirStmt]) -> bool {
    stmts.iter().any(stmt_assigns_static_string)
}

fn stmt_assigns_static_string(stmt: &MirStmt) -> bool {
    match stmt {
        MirStmt::Assign { target, .. } => place_is_static_string(target),
        // An FB call's STRING inputs and outputs route through `rk.str_assign`
        // too.
        MirStmt::FbCall {
            input_writes,
            output_reads,
            ..
        } => {
            input_writes
                .iter()
                .any(|(_, _, ty)| matches!(ty, MirType::String { .. }))
                || output_reads
                    .iter()
                    .any(|(_, _, ty, _)| matches!(ty, MirType::String { .. }))
        }
        MirStmt::If {
            then_body,
            else_ifs,
            else_body,
            ..
        } => {
            stmts_assign_static_string(then_body)
                || else_ifs.iter().any(|(_, b)| stmts_assign_static_string(b))
                || else_body
                    .as_ref()
                    .is_some_and(|b| stmts_assign_static_string(b))
        }
        MirStmt::Case {
            arms, else_body, ..
        } => {
            arms.iter().any(|a| stmts_assign_static_string(&a.body))
                || else_body
                    .as_ref()
                    .is_some_and(|b| stmts_assign_static_string(b))
        }
        MirStmt::For { body, .. } => stmts_assign_static_string(body),
        MirStmt::While { body, .. } | MirStmt::Repeat { body, .. } => {
            stmts_assign_static_string(body)
        }
        // The message a __CATCH takes is copied into its STRING the same way.
        MirStmt::Try {
            body,
            catch,
            finally,
        } => {
            stmts_assign_static_string(body)
                || catch.as_ref().is_some_and(|catch| {
                    catch.message.is_some() || stmts_assign_static_string(&catch.body)
                })
                || finally.as_deref().is_some_and(stmts_assign_static_string)
        }
        _ => false,
    }
}

/// A STRING param, possibly by reference (`Pointer(String)`): an
/// assignment target through `rk.str_assign`.
fn param_is_stringish(ty: &MirType) -> bool {
    match ty {
        MirType::String { .. } => true,
        MirType::Pointer(inner) => matches!(inner.as_ref(), MirType::String { .. }),
        _ => false,
    }
}

/// A STRING field/global/element place (not a `Local` — local strings are
/// covered by `any_string_local`).
fn place_is_static_string(place: &mir::expr::MirPlace) -> bool {
    use mir::expr::MirPlace;
    match place {
        MirPlace::ThisField { field_type, .. } | MirPlace::Field { field_type, .. } => {
            matches!(field_type, MirType::String { .. })
        }
        MirPlace::Global { ty, .. } => matches!(ty, MirType::String { .. }),
        MirPlace::Index { element_type, .. } => matches!(element_type, MirType::String { .. }),
        MirPlace::Deref { pointee_type, .. } => matches!(pointee_type, MirType::String { .. }),
        MirPlace::Local(_) => false,
    }
}

/// Returns `true` when any function in `module` contains a `MirStmt::Raise`
/// or a `MirStmt::Try`, triggering the codegen to declare the module-level
/// `$rk_exception` tag.
pub(crate) fn module_uses_raise(module: &MirModule) -> bool {
    module.functions.iter().any(|f| stmts_use_raise(&f.body))
}

/// Whether any function catches: its `try_table` lands in a block typed
/// `() -> (i32, i32)`, registered once per module.
fn module_uses_try(module: &MirModule) -> bool {
    module.functions.iter().any(|f| {
        let mut found = false;
        mir::stmt::for_each_stmt(&f.body, &mut |stmt| {
            found |= matches!(stmt, MirStmt::Try { .. });
        });
        found
    })
}

fn stmts_use_raise(stmts: &[MirStmt]) -> bool {
    stmts.iter().any(stmt_uses_raise)
}

fn stmt_uses_raise(stmt: &MirStmt) -> bool {
    match stmt {
        MirStmt::Raise { .. } | MirStmt::Try { .. } => true,
        MirStmt::If {
            then_body,
            else_ifs,
            else_body,
            ..
        } => {
            stmts_use_raise(then_body)
                || else_ifs.iter().any(|(_, b)| stmts_use_raise(b))
                || else_body.as_ref().is_some_and(|b| stmts_use_raise(b))
        }
        MirStmt::Case {
            arms, else_body, ..
        } => {
            arms.iter().any(|a| stmts_use_raise(&a.body))
                || else_body.as_ref().is_some_and(|b| stmts_use_raise(b))
        }
        MirStmt::For { body, .. } | MirStmt::While { body, .. } | MirStmt::Repeat { body, .. } => {
            stmts_use_raise(body)
        }
        _ => false,
    }
}

/// Which artifact this build is. One loader, two profiles: only the
/// sections differ. Debug carries the stepping tier
/// (`debug-functions`/`debug-lines`/`debug-locals`); Release omits it,
/// since optimization re-encodes bodies and would orphan the line table.
/// The monitoring tier and the load-bearing sections are in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    #[default]
    Debug,
    Release,
}

/// Generate a WASM module from a fully-lowered MirModule.
/// Needs the db to resolve Ident → string for export names.
pub fn generate_wasm(db: &dyn WorkspaceDataBase, module: &MirModule) -> wasm_encoder::Module {
    generate_wasm_profile(db, module, Profile::Debug)
}

/// As [`generate_wasm`], choosing which profile's sections to emit.
pub fn generate_wasm_profile(
    db: &dyn WorkspaceDataBase,
    module: &MirModule,
    profile: Profile,
) -> wasm_encoder::Module {
    let mut wasm_gen = WasmGen::new(db, module);
    wasm_gen.profile = profile;
    wasm_gen.emit_all();
    wasm_gen.emit_control(&control::control_area(module, tests_end(module)));
    wasm_gen.finish()
}

/// Maps a MIR local variable to its WASM representation.
#[derive(Debug, Clone)]
pub(crate) enum LocalInfo {
    /// Scalar held in a WASM local.
    Scalar { index: u32, elem: MirElementary },
    /// Memory-resident variable.
    Memory {
        address: MemAddr,
        elem: Option<MirElementary>,
    },
    /// Pointer (VAR_IN_OUT) - i32 local holding an address.
    Pointer {
        index: u32,
        pointee_elem: Option<MirElementary>,
    },
    /// String parameter - two consecutive i32 locals (ptr, len).
    StringParam { ptr_index: u32, len_index: u32 },
    /// STRING `VAR_IN_OUT`: the function may mutate the caller's buffer,
    /// writing the length to `*addr` and bytes to `addr + 4`; `cap_index`
    /// clamps writes.
    StringInOutParam { addr_index: u32, cap_index: u32 },
    /// String in memory at `address`: `len` (i32) then `capacity` bytes of
    /// buffer at `addr + 4`; assignment is a bounded copy via `rk.str_assign`.
    StringMemory { address: MemAddr, capacity: u32 },
}

/// Where a memory-resident local lives: at a static address, or, in a
/// recursive function, at an offset in the frame of the current call, whose
/// start a wasm local holds.
#[derive(Clone, Copy, Debug)]
pub(crate) enum MemAddr {
    Static(u32),
    Frame { base: u32, offset: u32 },
}

impl MemAddr {
    /// Push the address.
    pub(crate) fn emit(self, func: &mut wasm_encoder::Function) {
        match self {
            MemAddr::Static(address) => {
                func.instruction(&Instruction::I32Const(address as i32));
            }
            MemAddr::Frame { base, offset } => {
                func.instruction(&Instruction::LocalGet(base));
                if offset > 0 {
                    func.instruction(&Instruction::I32Const(offset as i32));
                    func.instruction(&Instruction::I32Add);
                }
            }
        }
    }

    /// The address `delta` bytes further.
    pub(crate) fn add(self, delta: u32) -> Self {
        match self {
            MemAddr::Static(address) => MemAddr::Static(address + delta),
            MemAddr::Frame { base, offset } => MemAddr::Frame {
                base,
                offset: offset + delta,
            },
        }
    }
}

/// Bytes of linear memory for the frames of recursive calls, past the
/// largest frame, when `config.toml` sets no `stack_size`: the stack holds
/// that frame and this much more, so every recursive function can be
/// called, and a call deeper than the stack raises `stack overflow`.
pub const STACK_HEADROOM: u32 = 64 * 1024;

/// The stack recursive calls push their frames on, when any function has
/// one: `[base, end)`, and the global holding its top.
#[derive(Clone, Copy)]
struct Stack {
    sp_global: u32,
    base: u32,
    end: u32,
}

struct WasmGen<'a> {
    db: &'a dyn WorkspaceDataBase,
    module: &'a MirModule,
    /// Which sections ride along; never changes what the code does.
    profile: Profile,
    type_section: wasm_encoder::TypeSection,
    import_section: wasm_encoder::ImportSection,
    fn_section: wasm_encoder::FunctionSection,
    global_section: wasm_encoder::GlobalSection,
    export_section: wasm_encoder::ExportSection,
    code_section: wasm_encoder::CodeSection,
    extra_data_section: wasm_encoder::DataSection,
    next_type_idx: u32,
    /// MIR function index → wasm index: wasm requires all imports first, MIR
    /// may interleave them.
    index_remap: FxHashMap<u32, u32>,
    /// Builtin name (`f32.sin`) → wasm index of the grafted implementation.
    builtin_indices: FxHashMap<String, u32>,
    /// Name → wasm index for every call, built once before the functions
    /// are emitted ([`Self::build_call_indices`]).
    call_indices: FxHashMap<hir::hir_def::interned::identifier::Ident, u32>,
    /// Tag index of `$rk_exception` (`(i32, i32) -> ()`, the raised STRING's
    /// `(ptr, len)`), `Some` when any function contains `Raise`.
    rk_exception_tag_idx: Option<u32>,
    /// Type index of `(i32, i32) -> ()`, for the `TagSection`.
    rk_exception_tag_type_idx: Option<u32>,
    /// Wasm index of the function each raise calls first, in the module
    /// `rk test` builds ([`mir::raise_hook`]).
    raise_hook: Option<u32>,
    /// Type index of `() -> (i32, i32)`, the `$on_catch` block signature of a
    /// `{test}` function: `catch $rk_exception` delivers `(ptr, len)` as its
    /// result.
    test_catch_block_type_idx: Option<u32>,
    /// Bump allocator for `{test}` functions' 12-byte result areas, past the
    /// MIR static layout.
    test_result_floor: Cell<u32>,
    /// Per-function `DebugTrap` records, for the `debug-lines` section.
    func_lines: FxHashMap<u32, Vec<(u32, mir::stmt::MirSourceLocation)>>,
    /// Per-function scalar locals `(wasm index, name, elem)`, for the
    /// `debug-locals` section.
    func_locals: FxHashMap<u32, Vec<(u32, String, MirElementary)>>,
    /// MIR func index → the wasm local holding its instance pointer, for the
    /// bodies that take one.
    func_this_slot: FxHashMap<u32, u32>,
    /// Per function: its memory-resident locals at static addresses, as the
    /// `debug-locals` section describes them.
    func_memory_locals: FxHashMap<u32, FrameTables>,
    /// Per recursive function: the wasm local holding the start of its
    /// frame, the frame's size, and its memory locals at offsets from it
    /// (`debug-locals` v5).
    func_frame_locals: FxHashMap<u32, (u32, u32, FrameTables)>,
    /// Per function: the pointers it holds in wasm locals (`debug-locals`
    /// v5).
    func_local_pointers: FxHashMap<u32, Vec<debug_format::LocalPointer>>,
    /// Type table shared by every frame's array descriptors (aggregate
    /// element layouts) — becomes `DebugLocals::types` (v3).
    local_type_table: mir::debug_symbols::TypeTable,
    /// `[base, end)` of the stack, when a function has a frame; its global
    /// is added once the graft has placed the bundle's.
    stack_bounds: Option<(u32, u32)>,
    stack: Option<Stack>,
    /// The global holding where the next block lands in the scratch
    /// ([`control::ControlArea::scratch`]), added after the stack's.
    arena: u32,
    /// The functions of the control interface, by index, for the `name`
    /// section ([`control`]).
    control_names: Vec<(u32, String)>,
    /// Each import a call reaches through a wrapper that checks what it
    /// passes ([`import_check`]): its place among the imports, and the
    /// wrapper's index.
    import_wrappers: Vec<(usize, u32)>,
}

/// A function's memory locals as `debug-locals` describes them: the leaves,
/// the array descriptors and the pointers, each sorted by path.
#[derive(Clone, Default)]
struct FrameTables {
    symbols: Vec<debug_format::Symbol>,
    arrays: Vec<debug_format::ArraySym>,
    pointers: Vec<debug_format::PointerSym>,
    containers: Vec<debug_format::ContainerSym>,
}

impl FrameTables {
    fn tables<'a>(
        &'a mut self,
        types: &'a mut mir::debug_symbols::TypeTable,
    ) -> mir::debug_symbols::Tables<'a> {
        mir::debug_symbols::Tables {
            symbols: &mut self.symbols,
            arrays: &mut self.arrays,
            pointers: &mut self.pointers,
            types,
        }
    }

    fn is_empty(&self) -> bool {
        self.symbols.is_empty()
            && self.arrays.is_empty()
            && self.pointers.is_empty()
            && self.containers.is_empty()
    }

    fn sort(&mut self) {
        self.symbols.sort_by(|a, b| a.path.cmp(&b.path));
        self.arrays.sort_by(|a, b| a.path.cmp(&b.path));
        self.pointers.sort_by(|a, b| a.path.cmp(&b.path));
        self.containers.sort_by(|a, b| a.path.cmp(&b.path));
    }
}

/// Size of the per-`{test}` canonical-ABI `result<unit, string>` area: an
/// i8 discriminant at 0, the string ptr at 4 and len at 8.
const TEST_RESULT_AREA_SIZE: u32 = 12;

/// Bytes a call of `func` pushes: MIR's storage for it. 0 without a frame,
/// or for a recursive function whose storage is all in wasm locals, which
/// then pushes nothing.
fn frame_bytes(func: &MirFunction) -> u32 {
    func.frame.map_or(0, |frame| frame.size)
}

/// The function with the largest frame, where the stack starts, past the
/// `{test}` result areas, and its size in bytes; `None` when no call pushes
/// a frame. The size is `stack_size` from `config.toml`, or else the largest
/// frame and [`STACK_HEADROOM`] more: a stack of a fixed size could not take
/// a frame bigger than itself, and that function raised `stack overflow` on
/// its first call.
fn stack_plan(module: &MirModule) -> Option<(&MirFunction, u64, u64)> {
    use mir::function::FRAME_ALIGN;
    let largest = module
        .functions
        .iter()
        .max_by_key(|func| frame_bytes(func))
        .filter(|func| frame_bytes(func) > 0)?;
    let base = results_end(module).next_multiple_of(u64::from(FRAME_ALIGN));
    let size = module
        .stack_size
        .unwrap_or(u64::from(frame_bytes(largest)) + u64::from(STACK_HEADROOM));
    Some((largest, base, size))
}

/// `[base, end)` of the stack for the frames of recursive calls; `None`
/// when no call pushes one. One that does not fit stops at the end of the
/// memory: a build refuses it before codegen ([`check_stack`]).
fn stack_bounds(module: &MirModule) -> Option<(u32, u32)> {
    let (_, base, size) = stack_plan(module)?;
    let narrow = |at: u64| u32::try_from(at).unwrap_or(u32::MAX);
    Some((narrow(base), narrow(base + size)))
}

/// Where the `{test}` result areas end, past the static data; each is
/// 4-aligned, from the first on.
fn tests_end(module: &MirModule) -> u32 {
    static_data_end(module).next_multiple_of(4) + module_test_count(module) * TEST_RESULT_AREA_SIZE
}

/// Where the reserved areas end: the `{test}` result areas, then the runtime
/// interface's ([`control::ControlArea`]). The stack starts past them.
fn results_end(module: &MirModule) -> u64 {
    u64::from(control::control_area(module, tests_end(module)).end)
}

/// A stack that ends past the last address of the memory, after the `base`
/// bytes before it, which a build reports instead of a module. A frame
/// larger than the stack is refused before that, by `rk check` (E1430).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackTooLarge {
    pub size: u64,
    pub base: u64,
}

/// Whether the stack fits. Codegen lays it out regardless, so a build asks
/// first.
pub fn check_stack(module: &MirModule) -> Result<(), StackTooLarge> {
    let Some((_, base, size)) = stack_plan(module) else {
        return Ok(());
    };
    if base + size > u64::from(u32::MAX) {
        return Err(StackTooLarge { size, base });
    }
    Ok(())
}

/// The proposals an emitted module may use, and no others: `rk compile -O`
/// enables the same ones in wasm-opt, which refuses a module using anything
/// it was not told about.
pub fn features() -> wasmparser::WasmFeatures {
    use wasmparser::WasmFeatures;
    WasmFeatures::WASM1
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::BULK_MEMORY_OPT
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::EXCEPTIONS
        | WasmFeatures::MULTI_VALUE
        | WasmFeatures::SATURATING_FLOAT_TO_INT
}

/// Whether `wasm` is a module a host can load, with no proposal but
/// [`features`]. A build validates what it emits: a fault of the code
/// generator stops the build instead of reaching a host.
pub fn validate(wasm: &[u8]) -> Result<(), wasmparser::BinaryReaderError> {
    wasmparser::Validator::new_with_features(features())
        .validate_all(wasm)
        .map(|_| ())
}

/// WASM page size.
const WASM_PAGE: u32 = 65536;

/// Number of `{test}` functions; one 12-byte result area is reserved per
/// test.
fn module_test_count(module: &MirModule) -> u32 {
    module.functions.iter().filter(|f| f.is_test).count() as u32
}

/// First byte past all MIR static memory: the layout plus the string-pool
/// data rebased past it. Test result areas go past this.
fn static_data_end(module: &MirModule) -> u32 {
    let layout_end = module.memory_layout.total_size();
    let strings_end = module
        .string_data
        .iter()
        .map(|(off, bytes)| off + bytes.len() as u32)
        .max()
        .unwrap_or(0);
    layout_end.max(strings_end)
}

pub(crate) fn core_memory_pages(module: &MirModule) -> u64 {
    let total = results_end(module).max(stack_bounds(module).map_or(0, |(_, end)| u64::from(end)));
    total.div_ceil(u64::from(WASM_PAGE)).max(1)
}

/// Name of the builtin that faults a null dereference.
pub(crate) const NULL_CHECK: &str = "rk.null_check";

/// Name of the builtin that raises when the string an import gave was
/// longer than the STRING the call passed for it.
const HOST_STRING_CHECK: &str = "rk.host_string_check";
/// Cuts the text an import gave to its STRING, when it was longer.
const HOST_TEXT_CUT: &str = "rk.host_text_cut";

impl<'a> WasmGen<'a> {
    fn new(db: &'a dyn WorkspaceDataBase, module: &'a MirModule) -> Self {
        // The module defines its own memory (`finish`): a component cannot
        // import one, so the host no longer supplies it.
        let import_section = wasm_encoder::ImportSection::new();

        // Test result areas start past the MIR static layout.
        let test_result_floor = Cell::new(static_data_end(module));

        Self {
            db,
            module,
            profile: Profile::Debug,
            type_section: Default::default(),
            import_section,
            fn_section: Default::default(),
            global_section: Default::default(),
            export_section: Default::default(),
            code_section: Default::default(),
            extra_data_section: Default::default(),
            next_type_idx: 0,
            index_remap: FxHashMap::default(),
            builtin_indices: FxHashMap::default(),
            call_indices: FxHashMap::default(),
            rk_exception_tag_idx: None,
            rk_exception_tag_type_idx: None,
            raise_hook: None,
            test_catch_block_type_idx: None,
            test_result_floor,
            func_lines: FxHashMap::default(),
            func_locals: FxHashMap::default(),
            func_this_slot: FxHashMap::default(),
            func_memory_locals: FxHashMap::default(),
            func_frame_locals: FxHashMap::default(),
            func_local_pointers: FxHashMap::default(),
            local_type_table: mir::debug_symbols::TypeTable::new(),
            stack_bounds: stack_bounds(module),
            stack: None,
            arena: 0,
            control_names: Vec::new(),
            import_wrappers: Vec::new(),
        }
    }

    /// Allocate a 12-byte `{test}` result area, 4-aligned; the function
    /// returns its address.
    fn alloc_test_result_area(&self) -> u32 {
        let raw = self.test_result_floor.get();
        let aligned = (raw + 3) & !3;
        self.test_result_floor.set(aligned + TEST_RESULT_AREA_SIZE);
        aligned
    }
    fn emit_all(&mut self) {
        // Where an import that returns a record has it written.
        crate::emit_expr::IMPORT_RECORD_AT.with(|at| {
            at.set(control::control_area(self.module, tests_end(self.module)).import_record)
        });
        // The imports that make a stream or a future.
        crate::emit_expr::ENDS_IMPORTS.with(|ends| {
            *ends.borrow_mut() = self
                .module
                .extern_functions
                .iter()
                .filter(|ext| ext.ends)
                .map(|ext| ext.name)
                .collect();
        });
        // Where each async import's block keeps its call's handle.
        crate::emit_stmt::ASYNC_HANDLE_AT.with(|at| {
            *at.borrow_mut() = self
                .module
                .async_calls
                .iter()
                .map(|(body, call)| (*body, call.state + mir::async_call::STATE_HANDLE))
                .collect();
        });

        // Where each string literal is, by the pool entry it names.
        crate::emit_expr::STRING_ADDRESSES.with(|cell| {
            *cell.borrow_mut() = self
                .module
                .string_data
                .iter()
                .map(|(address, _)| *address)
                .collect();
        });

        // The diagnostic reverse-lookup: every function Ident, call-site
        // callees included, to its text.
        crate::emit_expr::FN_NAMES_FOR_DIAGNOSTIC.with(|cell| {
            let mut names = cell.borrow_mut();
            names.clear();
            for ext in &self.module.extern_functions {
                names.insert(ext.name, ext.name.text(self.db).to_string());
            }
            for func in &self.module.functions {
                names.insert(func.name, func.name.text(self.db).to_string());
                walk_stmts_for_callees(&func.body, self.db, &mut names);
            }
        });

        // Pre-scan: which `wasm_builtins` exports any function references. The
        // graft goes between imports and user functions, so user indices skip
        // past it.
        let mut names_used = self.collect_builtin_names();

        // Index layout: [imports] [grafted builtins] [user functions]; the
        // grafted block may include a synthesized `__iec_raise` helper, which
        // `preflight_graft_count` accounts for.
        let n_imports = self.module.extern_functions.len() as u32;
        let needs_iec_raise_synth = self.preflight_needs_iec_raise(&names_used);
        // A module that can raise declares `$rk_exception`, and what a
        // function the host calls catches is handed over cut to its UTF-8
        // start. The cut raises nothing itself.
        let raises = module_uses_raise(self.module)
            || module_test_count(self.module) > 0
            || needs_iec_raise_synth;
        if raises && !names_used.iter().any(|name| name == control::UTF8_CUT) {
            names_used.push(control::UTF8_CUT.to_string());
            names_used.sort();
        }
        let n_builtins =
            self.preflight_graft_count(&names_used) + if needs_iec_raise_synth { 1 } else { 0 };

        let mut index_remap: FxHashMap<u32, u32> = FxHashMap::default();
        let mut wasm_idx: u32 = 0;

        // 1. Assign WASM indices for all imports.
        for ext_fn in &self.module.extern_functions {
            index_remap.insert(ext_fn.index, wasm_idx);
            wasm_idx += 1;
        }

        // 2. Reserve indices for grafted builtins; the graft runs after the
        //    imports.
        wasm_idx += n_builtins;

        // 3. Assign WASM indices for all local (user) functions.
        for func in &self.module.functions {
            index_remap.insert(func.index, wasm_idx);
            wasm_idx += 1;
        }
        // 3b. An import passed a STRING or a CHAR is called through a
        //     wrapper that checks them first, after the user functions,
        //     and so is one that gives a string, whose wrapper tells the
        //     host where to write it.
        // An async call's block checks them itself, before the call.
        for (at, ext_fn) in self.module.extern_functions.iter().enumerate() {
            let checked = ext_fn.params.iter().any(|p| import_check(&p.ty).is_some());
            let gives = control::gives_string(ext_fn) || !control::list_fields(ext_fn).is_empty();
            if !ext_fn.asynchronous && (checked || gives) {
                index_remap.insert(ext_fn.index, wasm_idx);
                self.import_wrappers.push((at, wasm_idx));
                wasm_idx += 1;
            }
        }
        let _ = n_imports;
        // An import with no parameter has no wrapper: the hook is called as
        // imported.
        self.raise_hook = mir::raise_hook::hook(self.module).map(|ext| index_remap[&ext.index]);
        self.index_remap = index_remap;

        // 4. Emit imports.
        for ext_fn in &self.module.extern_functions {
            self.emit_import(ext_fn);
        }

        // 5. Register the `$rk_exception` tag before grafting: the synth
        //    helper references it. Signature `(i32, i32) -> ()`, tag index 0.
        if raises {
            let tag_type_idx = self.next_type_idx;
            self.type_section.ty().function(
                vec![wasm_encoder::ValType::I32, wasm_encoder::ValType::I32],
                std::iter::empty(),
            );
            self.next_type_idx += 1;
            self.rk_exception_tag_idx = Some(0);
            // Stash the type idx for the `finish()` TagSection emission.
            self.rk_exception_tag_type_idx = Some(tag_type_idx);
        }

        // 6. Graft builtins into the reserved slot.
        if !names_used.is_empty() {
            let plan = crate::graft::graft_builtins(
                names_used.iter().map(String::as_str),
                &mut self.type_section,
                &mut self.fn_section,
                &mut self.code_section,
                &mut self.global_section,
                &mut self.extra_data_section,
                &mut self.next_type_idx,
                /* base_fn_idx = */ self.module.extern_functions.len() as u32,
                self.rk_exception_tag_idx,
                self.raise_hook,
            );
            self.builtin_indices = plan.name_to_wasm_idx;
        }

        // 7. With any `{test}` function or `__TRY`, register the `$on_catch`
        //    block type `() -> (i32, i32)`.
        if module_test_count(self.module) > 0 || module_uses_try(self.module) {
            let test_catch_ty = self.next_type_idx;
            self.type_section.ty().function(
                std::iter::empty::<wasm_encoder::ValType>(),
                vec![wasm_encoder::ValType::I32, wasm_encoder::ValType::I32],
            );
            self.next_type_idx += 1;
            self.test_catch_block_type_idx = Some(test_catch_ty);
        }

        // 7.5. The stack pointer of recursive calls, after the bundle's
        //      globals, which the graft places at the indices it compiled.
        if let Some((base, end)) = self.stack_bounds {
            let sp_global = self.global_section.len();
            self.global_section.global(
                wasm_encoder::GlobalType {
                    val_type: ValType::I32,
                    mutable: true,
                    shared: false,
                },
                &wasm_encoder::ConstExpr::i32_const(base as i32),
            );
            self.stack = Some(Stack {
                sp_global,
                base,
                end,
            });
        }

        // 7.6. Where the next block lands in the scratch: each function a
        //      host calls starts it over, and so does each import call the
        //      host writes a string or a list for.
        self.arena = self.global_section.len();
        self.global_section.global(
            wasm_encoder::GlobalType {
                val_type: ValType::I32,
                mutable: true,
                shared: false,
            },
            &wasm_encoder::ConstExpr::i32_const(
                control::control_area(self.module, tests_end(self.module)).scratch as i32,
            ),
        );

        // 8. Emit user functions. The call indices are the same for each:
        //    rebuilt per function, they cost functions × functions.
        let call_indices = self.build_call_indices();
        self.publish_builtin_indices(&call_indices);
        self.call_indices = call_indices;
        for func in &self.module.functions {
            self.emit_function(func);
        }

        // 9. The import wrappers, at the indices step 3b gave them.
        for (at, index) in self.import_wrappers.clone() {
            self.emit_import_wrapper(at, index);
        }
    }

    /// Name → wasm index for `emit_call`: user functions remapped past imports
    /// and grafted builtins, plus the builtins themselves (expression lowering
    /// calls `str_byte_cmp` by name).
    fn build_call_indices(&self) -> FxHashMap<hir::hir_def::interned::identifier::Ident, u32> {
        let mut map: FxHashMap<_, _> = self
            .module
            .function_indices
            .iter()
            .map(|(name, &mir_idx)| {
                let wasm_idx = self.index_remap.get(&mir_idx).copied().unwrap_or(mir_idx);
                (*name, wasm_idx)
            })
            .collect();
        for (name, &idx) in &self.builtin_indices {
            let ident = hir::hir_def::interned::identifier::Ident::new(
                self.db,
                compact_str::CompactString::from(name.as_str()),
            );
            map.entry(ident).or_insert(idx);
        }
        map
    }

    /// Hand the emit layer the null-check and STRING-copy builtins'
    /// indices, or `None`.
    fn publish_builtin_indices(
        &self,
        fn_indices: &rustc_hash::FxHashMap<hir::hir_def::interned::identifier::Ident, u32>,
    ) {
        let ident = hir::hir_def::interned::identifier::Ident::new(
            self.db,
            compact_str::CompactString::from(NULL_CHECK),
        );
        let idx = fn_indices.get(&ident).copied();
        crate::emit_expr::NULL_CHECK_IDX.with(|cell| *cell.borrow_mut() = idx);
        let str_assign = self.builtin_indices.get("rk.str_assign").copied();
        crate::emit_expr::STR_ASSIGN_IDX.with(|cell| cell.set(str_assign));
    }

    fn collect_builtin_names(&self) -> Vec<String> {
        use mir::expr::{MirExpr, MirPlace};
        use mir::stmt::MirStmt;
        let db = self.db;
        let mut found = rustc_hash::FxHashSet::default();

        // Builtins are also called from expression position, so every
        // expression is walked.
        fn walk_place(
            db: &dyn db::WorkspaceDataBase,
            place: &MirPlace,
            found: &mut rustc_hash::FxHashSet<String>,
        ) {
            match place {
                MirPlace::Index { base, index, .. } => {
                    walk_place(db, base, found);
                    walk_expr(db, index, found);
                }
                MirPlace::Deref { base, checked, .. } => {
                    // A user-written `^` is null-checked, so the builtin has
                    // to be grafted even though no MirExpr::Call names it.
                    if *checked && crate::builtins::lookup(NULL_CHECK).is_some() {
                        found.insert(NULL_CHECK.to_string());
                    }
                    walk_place(db, base, found)
                }
                MirPlace::Field { base, .. } => walk_place(db, base, found),
                MirPlace::Local(_) | MirPlace::ThisField { .. } | MirPlace::Global { .. } => {}
            }
        }
        fn walk_expr(
            db: &dyn db::WorkspaceDataBase,
            expr: &MirExpr,
            found: &mut rustc_hash::FxHashSet<String>,
        ) {
            match expr {
                MirExpr::Call(call) => {
                    let name = call.callee.text(db);
                    if crate::builtins::lookup(name).is_some() {
                        found.insert(name.to_string());
                    }
                    for arg in &call.args {
                        walk_expr(db, &arg.value, found);
                    }
                }
                MirExpr::BinOp { lhs, rhs, .. } => {
                    walk_expr(db, lhs, found);
                    walk_expr(db, rhs, found);
                }
                MirExpr::UnaryOp { expr, .. }
                | MirExpr::Cast { expr, .. }
                | MirExpr::PackElement { index: expr, .. } => walk_expr(db, expr, found),
                MirExpr::Load(place, _)
                | MirExpr::AddrOf(place)
                | MirExpr::StringCapacity(place) => walk_place(db, place, found),
                // `src` may be an aggregate-returning Call, whose args can
                // reach builtins — recurse rather than walk a place.
                MirExpr::CopyIntoScratch { src, .. } | MirExpr::StringSnapshot { src, .. } => {
                    walk_expr(db, src, found)
                }
                // A constant: no call, no place.
                MirExpr::Shared(_) | MirExpr::Constant(_) | MirExpr::StringLiteral { .. } => {}
            }
        }
        fn walk(
            db: &dyn db::WorkspaceDataBase,
            stmts: &[MirStmt],
            found: &mut rustc_hash::FxHashSet<String>,
        ) {
            for stmt in stmts {
                match stmt {
                    MirStmt::WasmIntrinsic { instruction, .. } => {
                        if crate::builtins::lookup(instruction.as_str()).is_some() {
                            found.insert(instruction.to_string());
                        }
                    }
                    MirStmt::Assign { target, value } => {
                        walk_place(db, target, found);
                        walk_expr(db, value, found);
                    }
                    MirStmt::Call(call) => {
                        let name = call.callee.text(db);
                        if crate::builtins::lookup(name).is_some() {
                            found.insert(name.to_string());
                        }
                        for arg in &call.args {
                            walk_expr(db, &arg.value, found);
                        }
                    }
                    MirStmt::FbCall {
                        instance,
                        input_writes,
                        output_reads,
                        ..
                    } => {
                        walk_place(db, instance, found);
                        for (_, value, _) in input_writes {
                            walk_expr(db, value, found);
                        }
                        for (_, place, _, _) in output_reads {
                            walk_place(db, place, found);
                        }
                    }
                    MirStmt::If {
                        condition,
                        then_body,
                        else_ifs,
                        else_body,
                    } => {
                        walk_expr(db, condition, found);
                        walk(db, then_body, found);
                        for (cond, body) in else_ifs {
                            walk_expr(db, cond, found);
                            walk(db, body, found);
                        }
                        if let Some(b) = else_body {
                            walk(db, b, found);
                        }
                    }
                    MirStmt::Case {
                        selector,
                        arms,
                        else_body,
                        ..
                    } => {
                        walk_expr(db, selector, found);
                        for arm in arms {
                            // A STRING label's test is a `str.byte_cmp` call;
                            // the graft only pulls in builtins this scan sees.
                            for pattern in &arm.patterns {
                                if let mir::stmt::MirCasePattern::Test(test) = pattern {
                                    walk_expr(db, test, found);
                                }
                            }
                            walk(db, &arm.body, found);
                        }
                        if let Some(b) = else_body {
                            walk(db, b, found);
                        }
                    }
                    MirStmt::For {
                        start,
                        end,
                        step,
                        body,
                        ..
                    } => {
                        walk_expr(db, start, found);
                        walk_expr(db, end, found);
                        walk_expr(db, step, found);
                        walk(db, body, found);
                    }
                    MirStmt::While { condition, body } | MirStmt::Repeat { condition, body } => {
                        walk_expr(db, condition, found);
                        walk(db, body, found);
                    }
                    MirStmt::Raise { message } => walk_expr(db, message, found),
                    MirStmt::Try {
                        body,
                        catch,
                        finally,
                    } => {
                        walk(db, body, found);
                        if let Some(catch) = catch {
                            if let Some(message) = &catch.message {
                                walk_place(db, message, found);
                            }
                            walk(db, &catch.body, found);
                        }
                        if let Some(finally) = finally {
                            walk(db, finally, found);
                        }
                    }
                    _ => {}
                }
            }
        }
        for func in &self.module.functions {
            walk(db, &func.body, &mut found);
        }

        // `rk.str_assign` is grafted whenever a function has a STRING local,
        // the copy of a nested STRING call's result included.
        let any_string_local = self.module.functions.iter().any(|f| {
            f.locals
                .iter()
                .any(|l| matches!(l.ty, MirType::String { .. }))
                // STRING params too: a `VAR_IN_OUT`/`VAR_OUTPUT` string (lowered
                // to `Pointer(String)`) is assigned via rk.str_assign.
                || f.params.iter().any(|p| param_is_stringish(&p.ty))
        });
        // Also force-include when a STRING field/global is assigned: those route
        // through rk.str_assign too, but live outside `f.locals`.
        let any_static_string = module_assigns_static_string(self.module);
        if (any_string_local || any_static_string)
            && crate::builtins::lookup("rk.str_assign").is_some()
        {
            found.insert("rk.str_assign".to_string());
        }
        // A recursive function checks its frame against the stack's end.
        if self.stack_bounds.is_some() && crate::builtins::lookup("rk.stack_check").is_some() {
            found.insert("rk.stack_check".to_string());
        }
        // An export checks what a host passes it and what it hands back.
        for check in crate::exports::builtins(self.module) {
            found.insert(check.to_string());
        }
        // An import's wrapper checks what a STRING or a CHAR passes, and
        // the length of the string the import gave.
        for ext_fn in &self.module.extern_functions {
            for param in &ext_fn.params {
                if let Some(check) = import_check(&param.ty) {
                    found.insert(check.to_string());
                }
            }
            if control::gives_string(ext_fn) {
                found.insert(match control::cuts_text(ext_fn) {
                    true => HOST_TEXT_CUT.to_string(),
                    false => HOST_STRING_CHECK.to_string(),
                });
            }
            // An import that gives a list: the bundle places its blocks,
            // then checks and spreads them.
            if !control::list_fields(ext_fn).is_empty() {
                for name in [control::LIST_BLOCK, control::LIST_PLACED, control::LIST_END] {
                    found.insert(name.to_string());
                }
            }
        }

        let mut v: Vec<String> = found.into_iter().collect();
        v.sort();
        v
    }

    /// How many bundle functions a graft of `names` would pull in, excluding
    /// the synthesized helper ([`preflight_needs_iec_raise`]).
    fn preflight_graft_count(&self, names: &[String]) -> u32 {
        if names.is_empty() {
            return 0;
        }
        let mut seen = rustc_hash::FxHashSet::default();
        for name in names {
            if let Some(root) = crate::builtins::lookup(name) {
                for idx in crate::builtins::transitive_closure(root) {
                    seen.insert(idx);
                }
            }
        }
        seen.len() as u32
    }

    /// Whether the graft of `names` reaches the `__iec_raise` import, which
    /// needs a synthesized helper and its index slot.
    fn preflight_needs_iec_raise(&self, names: &[String]) -> bool {
        if names.is_empty() {
            return false;
        }
        let mut closure: Vec<u32> = Vec::new();
        let mut seen = rustc_hash::FxHashSet::default();
        for name in names {
            if let Some(root) = crate::builtins::lookup(name) {
                for idx in crate::builtins::transitive_closure(root) {
                    if seen.insert(idx) {
                        closure.push(idx);
                    }
                }
            }
        }
        crate::builtins::closure_uses_import(&closure, "__iec_raise")
    }

    /// An import's wasm signature. Params from the declaration; the result
    /// is the record of the scalar VAR_OUTPUTs and the return type last,
    /// which the canonical ABI returns as one value when it has one field,
    /// and otherwise writes in memory at the address the call passes last
    /// ([`canonical`]).
    fn import_signature(&self, ext_fn: &MirExternFunction) -> (Vec<ValType>, Vec<ValType>) {
        let passed: Vec<MirParam> = ext_fn.passed().cloned().collect();
        let (mut params, _) = build_signature(&passed, &None);
        // Lowered async: the parameters, or past 4 values the address of a
        // tuple of them, the address the result is written at, and the
        // call's status and handle back.
        if ext_fn.asynchronous {
            if params.len() > hir::hir_ty::async_import::MAX_FLAT_ASYNC_PARAMS {
                params = vec![ValType::I32];
            }
            if ext_fn.results().next().is_some() {
                params.push(ValType::I32);
            }
            return (params, vec![ValType::I32]);
        }
        // A stream's or a future's `new`: both ends in one value.
        if ext_fn.ends {
            return (params, vec![ValType::I64]);
        }
        let results: Vec<ValType> = ext_fn
            .results()
            .map(|ty| {
                mir_type_to_val_type(ty).unwrap_or_else(|| {
                    panic!(
                        "internal compiler error: extern result of `{}` is not scalar \
                         (E1502 admits scalars only): {ty:?}",
                        ext_fn.name.text(self.db)
                    )
                })
            })
            .collect();
        if results.len() > 1 {
            params.push(ValType::I32);
            return (params, Vec::new());
        }
        (params, results)
    }

    /// The function a call to the import at `at` among the imports goes
    /// through: it checks each STRING passed for UTF-8 and each CHAR for a
    /// character, raising where the component model would trap and stop
    /// the PLC, then calls the import with the same values and returns
    /// what it returns.
    ///
    /// An import that gives a string takes the STRING for it here, as its
    /// address and how many bytes it holds, which the import itself does
    /// not: the wrapper makes it the place of the host's next string
    /// ([`control::ControlArea::host_string`]) for the call alone, once
    /// the checks have passed, and raises after the call when the string
    /// was longer than the STRING. One that gives a text, an error's or a
    /// case's, does the same with its STRING `VAR_OUTPUT`, and cuts the
    /// text to it instead of raising.
    ///
    /// One that gives a list takes each `ARRAY[*]` it goes into as its
    /// address, how many elements it has, the bytes from one to the next
    /// and a STRING element's capacity: the wrapper describes them in the
    /// state the builtin bundle reads ([`control::ControlArea::host_list`]),
    /// with how the canonical ABI lays out an element, and after the call
    /// lets the bundle check what came and copy the scalar fields.
    fn emit_import_wrapper(&mut self, at: usize, index: u32) {
        let ext_fn = &self.module.extern_functions[at];
        let (import_params, results) = self.import_signature(ext_fn);
        let builtin = |name: &str| {
            self.builtin_indices
                .get(name)
                .copied()
                .unwrap_or_else(|| panic!("internal compiler error: `{name}` was not grafted"))
        };
        let mut f = wasm_encoder::Function::new([]);
        // The wrapper's own parameters, the locals it passes on, the
        // STRING's two and each array's four.
        let mut params = Vec::new();
        let mut passed = Vec::new();
        let mut string = None;
        let mut lists = Vec::new();
        let mut local = 0;
        for param in &ext_fn.params {
            // The STRING `VAR_OUTPUT` a text goes into, the only output an
            // import takes, comes as the STRING `VAR_IN_OUT` does.
            if matches!(param.kind, MirParamKind::InOut | MirParamKind::Output) {
                match &param.ty {
                    MirType::Pointer(inner) if matches!(inner.as_ref(), MirType::Array(_)) => {
                        let MirType::Array(array) = inner.as_ref() else {
                            unreachable!()
                        };
                        lists.push((array.element_type.as_ref().clone(), local));
                        params.extend([ValType::I32; 4]);
                        local += 4;
                    }
                    _ => {
                        string = Some((local, local + 1));
                        params.extend([ValType::I32; 2]);
                        local += 2;
                    }
                }
                continue;
            }
            let (lanes_of, _) = build_signature(std::slice::from_ref(param), &None);
            params.extend(lanes_of.iter().copied());
            let lanes = lanes_of.len() as u32;
            if let Some(check) = import_check(&param.ty) {
                for lane in 0..lanes {
                    f.instruction(&Instruction::LocalGet(local + lane));
                }
                f.instruction(&Instruction::Call(builtin(check)));
            }
            passed.extend(local..local + lanes);
            local += lanes;
        }
        // What the call passes past the declared parameters: the address
        // a record comes back at.
        for extra in &import_params[passed.len()..] {
            passed.push(params.len() as u32);
            params.push(*extra);
        }
        let area = control::control_area(self.module, tests_end(self.module));
        let host_string = string.map(|locals| {
            let at = area.host_string.expect(
                "internal compiler error: an import gives a string, and the module has no place \
                 for it",
            );
            (locals, at as i32)
        });
        if let Some(((address, capacity), at)) = host_string {
            for (offset, value) in [
                (control::HOST_STRING_AT, Some(address)),
                (control::HOST_STRING_CAPACITY, Some(capacity)),
                (control::HOST_STRING_LANDED, None),
            ] {
                f.instruction(&Instruction::I32Const(at));
                match value {
                    Some(local) => f.instruction(&Instruction::LocalGet(local)),
                    None => f.instruction(&Instruction::I32Const(0)),
                };
                f.instruction(&Instruction::I32Store(emit_expr::mem_arg(offset, 2)));
            }
            // Empty until the host writes one: an option that is none
            // brings no string.
            f.instruction(&Instruction::LocalGet(address));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Store(emit_expr::mem_arg(0, 2)));
        }
        let host_list = (!lists.is_empty()).then(|| {
            let state = area.host_list.expect(
                "internal compiler error: an import gives a list, and the module has no place \
                 for it",
            ) as i32;
            let store = |f: &mut wasm_encoder::Function, word: u32, value: Result<i32, u32>| {
                f.instruction(&Instruction::I32Const(state));
                match value {
                    Ok(constant) => f.instruction(&Instruction::I32Const(constant)),
                    Err(local) => f.instruction(&Instruction::LocalGet(local)),
                };
                f.instruction(&Instruction::I32Store(emit_expr::mem_arg(
                    4 * u64::from(word),
                    2,
                )));
            };
            let (fields, offsets, element_size) = control::list_layout(ext_fn)
                .expect("internal compiler error: an import with an ARRAY[*] gives a list");
            let strings = fields
                .iter()
                .filter(|field| field.elementary.is_none())
                .count();
            store(&mut f, control::LIST_ARMED, Ok(1));
            store(&mut f, control::LIST_ELEMENT_SIZE, Ok(element_size as i32));
            store(&mut f, control::LIST_FIELDS, Ok(fields.len() as i32));
            store(&mut f, control::LIST_STRINGS, Ok(strings as i32));
            for word in control::LIST_STRINGS + 1..control::LIST_REFUSED_AT {
                store(&mut f, word, Ok(0));
            }
            store(&mut f, control::LIST_REFUSED_AT, Ok(area.refused as i32));
            store(
                &mut f,
                control::LIST_REFUSED_SIZE,
                Ok(area.refused_size as i32),
            );
            for (index, ((field, offset), (_, locals))) in
                fields.iter().zip(&offsets).zip(&lists).enumerate()
            {
                let at = control::LIST_HEADER + control::LIST_FIELD * index as u32;
                let (base, length, stride, capacity) =
                    (*locals, locals + 1, locals + 2, locals + 3);
                store(&mut f, at, Ok(i32::from(field.elementary.is_none())));
                store(&mut f, at + 1, Ok(*offset as i32));
                store(&mut f, at + 2, Ok(field.size as i32));
                store(&mut f, at + 3, Err(base));
                store(&mut f, at + 4, Err(stride));
                store(&mut f, at + 5, Err(capacity));
                store(&mut f, at + 6, Err(length));
            }
            state
        });
        for local in &passed {
            f.instruction(&Instruction::LocalGet(*local));
        }
        f.instruction(&Instruction::Call(at as u32));
        // What the host wrote landed from the start of the scratch, where
        // nothing was in use: a function a host calls has copied what it
        // takes by the time its body runs. Once the host returns, before
        // what came is checked, which may raise, the scratch starts over:
        // the next call of an import, and whatever a host passes next, land
        // from its start again.
        if host_string.is_some() || host_list.is_some() {
            f.instruction(&Instruction::I32Const(area.scratch as i32));
            f.instruction(&Instruction::GlobalSet(self.arena));
        }
        if let Some(state) = host_list {
            f.instruction(&Instruction::I32Const(state));
            f.instruction(&Instruction::Call(builtin(control::LIST_END)));
        }
        if let Some(((address, capacity), at)) = host_string {
            // The host's next string is no longer this one's, whatever
            // came.
            f.instruction(&Instruction::I32Const(at));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Store(emit_expr::mem_arg(
                control::HOST_STRING_AT,
                2,
            )));
            f.instruction(&Instruction::I32Const(at));
            f.instruction(&Instruction::I32Load(emit_expr::mem_arg(
                control::HOST_STRING_LANDED,
                2,
            )));
            match control::cuts_text(ext_fn) {
                // A text longer than its STRING: its first bytes, from
                // where it landed.
                true => {
                    f.instruction(&Instruction::I32Const(at));
                    f.instruction(&Instruction::I32Load(emit_expr::mem_arg(
                        control::HOST_STRING_LENGTH,
                        2,
                    )));
                    f.instruction(&Instruction::LocalGet(address));
                    f.instruction(&Instruction::LocalGet(capacity));
                    f.instruction(&Instruction::I32Const(area.refused as i32));
                    f.instruction(&Instruction::Call(builtin(HOST_TEXT_CUT)));
                }
                false => {
                    f.instruction(&Instruction::Call(builtin(HOST_STRING_CHECK)));
                }
            }
        }
        f.instruction(&Instruction::End);

        let type_idx = self.next_type_idx;
        self.type_section.ty().function(params, results);
        self.next_type_idx += 1;
        debug_assert_eq!(
            index,
            self.module.extern_functions.len() as u32 + self.fn_section.len(),
            "the wrapper lands where step 3b placed it"
        );
        self.fn_section.function(type_idx);
        self.code_section.function(&f);
    }

    fn emit_import(&mut self, ext_fn: &MirExternFunction) {
        let (params, results) = self.import_signature(ext_fn);

        let type_idx = self.next_type_idx;
        self.type_section
            .ty()
            .function(params.iter().copied(), results.iter().copied());
        self.next_type_idx += 1;

        self.import_section.import(
            ext_fn.module.as_str(),
            ext_fn.import_name.as_str(),
            wasm_encoder::EntityType::Function(type_idx),
        );

        // Re-exported when the MIR asks, which only the test harness does, to
        // call an import by name. See `MirExternFunction::linkage`.
        if ext_fn.linkage != MirLinkage::Export {
            return;
        }
        let export_name = ext_fn.name.text(self.db).to_string();
        let wasm_idx = self
            .index_remap
            .get(&ext_fn.index)
            .copied()
            .unwrap_or(ext_fn.index);
        self.export_section
            .export(&export_name, wasm_encoder::ExportKind::Func, wasm_idx);
    }

    /// What a function does before its body with frames in the module: a
    /// host entry starts the stack over, since an exception may have left
    /// frames behind; a recursive function pushes its frame, checked against
    /// the stack's end, zeroed like any automatic storage.
    fn emit_entry(
        &self,
        wasm_func: &mut wasm_encoder::Function,
        func: &MirFunction,
        frame_base: Option<u32>,
        frame_size: Option<u32>,
    ) {
        let Some(stack) = self.stack else {
            return;
        };
        if func.host_entry {
            wasm_func.instruction(&Instruction::I32Const(stack.base as i32));
            wasm_func.instruction(&Instruction::GlobalSet(stack.sp_global));
        }
        let (Some(base), Some(size)) = (frame_base, frame_size) else {
            return;
        };
        let check = self
            .builtin_indices
            .get("rk.stack_check")
            .copied()
            .expect("rk.stack_check is grafted whenever a function has a frame");
        wasm_func.instruction(&Instruction::GlobalGet(stack.sp_global));
        wasm_func.instruction(&Instruction::LocalTee(base));
        wasm_func.instruction(&Instruction::I32Const(size as i32));
        wasm_func.instruction(&Instruction::I32Add);
        wasm_func.instruction(&Instruction::I32Const(stack.end as i32));
        wasm_func.instruction(&Instruction::Call(check));
        wasm_func.instruction(&Instruction::GlobalSet(stack.sp_global));
        wasm_func.instruction(&Instruction::LocalGet(base));
        wasm_func.instruction(&Instruction::I32Const(0));
        wasm_func.instruction(&Instruction::I32Const(size as i32));
        wasm_func.instruction(&Instruction::MemoryFill(0));
    }

    fn emit_function(&mut self, func: &MirFunction) {
        // An async import's block: its body is the call's.
        if let Some(call) = self.module.async_calls.get(&func.name).cloned() {
            self.emit_async_body(func, &call);
            return;
        }
        if func.is_test {
            self.emit_test_function(func);
            return;
        }

        // The diagnostic marker naming the containing function, restored on
        // exit.
        crate::emit_expr::CURRENT_EMIT_FN
            .with(|c| c.replace(Some(func.name.text(self.db).to_string())));

        let (params, results) = build_signature(&func.params, &func.return_type);

        // Register type
        let type_idx = self.next_type_idx;
        self.type_section
            .ty()
            .function(params.iter().copied(), results.iter().copied());
        self.next_type_idx += 1;

        // Register function
        self.fn_section.function(type_idx);

        // Exported when the MIR says so: an `{export}` FUNCTION, a PROGRAM
        // body, `__init`.
        if func.linkage == MirLinkage::Export {
            let export_name = func
                .export_name
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_else(|| func.name.text(self.db).to_string());
            let wasm_idx = self
                .index_remap
                .get(&func.index)
                .copied()
                .unwrap_or(func.index);
            self.export_section
                .export(&export_name, wasm_encoder::ExportKind::Func, wasm_idx);
        }

        // Build local map from params + locals.
        let frame_base = frame_base_local(func, params.len() as u32);
        let local_map = build_local_map(func, frame_base);

        // Collect scalar locals (params + VARs held in wasm locals) for the
        // `debug-locals` table, so a debugger can label `FrameHandle::local(i)`.
        // A `REF_TO` is an i32 to the local map, and was listed as an INT: it
        // is a pointer, listed with the pointers below.
        let pointer_names: rustc_hash::FxHashSet<_> = func
            .params
            .iter()
            .map(|p| (p.name, &p.ty))
            .chain(func.locals.iter().map(|l| (l.name, &l.ty)))
            .filter(|(_, ty)| matches!(ty, MirType::Pointer(_)))
            .map(|(name, _)| name)
            .collect();
        let mut scalar_locals: Vec<(u32, String, MirElementary)> = local_map
            .iter()
            .filter(|(name, _)| !pointer_names.contains(name))
            .filter_map(|(name, info)| match info {
                LocalInfo::Scalar { index, elem } => {
                    Some((*index, name.text(self.db).to_string(), *elem))
                }
                _ => None,
            })
            .collect();
        scalar_locals.sort_by_key(|(idx, _, _)| *idx);
        if !scalar_locals.is_empty() {
            self.func_locals.insert(func.index, scalar_locals);
        }

        // The instance pointer's slot, from the MIR parameter kind.
        if let Some(index) = func
            .params
            .iter()
            .find(|p| matches!(p.kind, mir::function::MirParamKind::This))
            .and_then(|p| match local_map.get(&p.name) {
                Some(LocalInfo::Pointer { index, .. }) => Some(*index),
                _ => None,
            })
        {
            self.func_this_slot.insert(func.index, index);
        }

        // Memory-resident locals, leaf-walked like module symbols with
        // frame-relative paths: at static addresses, or, in a recursive
        // function, at offsets in the frame of each call.
        let mut memory = FrameTables::default();
        let mut frame = FrameTables::default();
        for local in &func.locals {
            let (into, address) = match local.storage {
                MirStorage::Memory { address, .. } => (&mut memory, address),
                MirStorage::Frame { offset, .. } => (&mut frame, offset),
                MirStorage::Scalar { .. } => continue,
            };
            mir::debug_symbols::collect_root(
                self.db,
                local.name.text(self.db).as_ref(),
                address,
                &local.ty,
                false,
                false,
                &mut into.tables(&mut self.local_type_table),
            );
            mir::debug_symbols::collect_containers(
                self.db,
                local.name.text(self.db).as_ref(),
                address,
                &local.ty,
                false,
                &mut into.containers,
            );
        }
        if !memory.is_empty() {
            memory.sort();
            self.func_memory_locals.insert(func.index, memory);
        }
        if let Some(slot) = frame_base
            && !frame.is_empty()
        {
            frame.sort();
            self.func_frame_locals
                .insert(func.index, (slot, frame_bytes(func), frame));
        }

        // The pointers in wasm locals: a parameter by reference, an aggregate
        // input (the address of its call-entry copy, read through as the
        // input itself), a `REF_TO` input or local. A STRING by reference is
        // two locals, the address first.
        let mut local_pointers = Vec::new();
        for param in &func.params {
            let MirType::Pointer(pointee) = &param.ty else {
                continue;
            };
            // The instance pointer is `this_slot`.
            if matches!(param.kind, MirParamKind::This) {
                continue;
            }
            let wasm_index = match local_map.get(&param.name) {
                Some(LocalInfo::Pointer { index, .. } | LocalInfo::Scalar { index, .. }) => *index,
                Some(LocalInfo::StringInOutParam { addr_index, .. }) => *addr_index,
                _ => continue,
            };
            local_pointers.push(debug_format::LocalPointer {
                wasm_index,
                name: param.name.text(self.db).to_string(),
                target: self.local_type_table.target(self.db, pointee, &[]),
                by_ref: !matches!(&**pointee, MirType::RefTarget(_)),
            });
        }
        for local in &func.locals {
            let (MirStorage::Scalar { local_index }, MirType::Pointer(pointee)) =
                (&local.storage, &local.ty)
            else {
                continue;
            };
            local_pointers.push(debug_format::LocalPointer {
                wasm_index: *local_index,
                name: local.name.text(self.db).to_string(),
                target: self.local_type_table.target(self.db, pointee, &[]),
                by_ref: false,
            });
        }
        if !local_pointers.is_empty() {
            local_pointers.sort_by_key(|p| p.wasm_index);
            self.func_local_pointers.insert(func.index, local_pointers);
        }

        // Extra (non-parameter) wasm locals. The scalar return slot is not
        // declared here: MIR allocated it in `func.locals` with a real
        // `local_index`.
        let mut extra_locals: Vec<(u32, ValType)> = Vec::new();
        // Local variables that are scalars (includes the return slot).
        for local in &func.locals {
            if let MirStorage::Scalar { .. } = local.storage
                && let Some(vt) = mir_type_to_val_type(&local.ty)
            {
                extra_locals.push((1, vt));
            }
        }
        // Then the start of a recursive function's frame.
        if let Some(base) = frame_base {
            debug_assert_eq!(
                base,
                params.len() as u32 + extra_locals.iter().map(|(c, _)| *c).sum::<u32>()
            );
            extra_locals.push((1, ValType::I32));
        }

        // One i32 scratch for a runtime-computed `FbCall` receiver address,
        // appended after the existing locals.
        let fb_recv_tmp = if crate::emit_stmt::stmts_need_dynamic_fb_base(&func.body, &local_map) {
            let idx = (params.len() as u32) + extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((1, ValType::I32));
            Some(idx)
        } else {
            None
        };

        // Per-FOR scratch locals snapshotting each loop's end/step at entry
        // (IEC: evaluated once). Appended last, so no existing index moves.
        let for_scratch = alloc_for_scratch(&func.body, params.len() as u32, &mut extra_locals);

        // One i64 scratch for the calendar floor-division casts, which need
        // their dividend twice.
        let datetime_floor_tmp = if crate::mir_cast::body_needs_datetime_floor_tmp(&func.body) {
            let idx = (params.len() as u32) + extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((1, ValType::I64));
            Some(idx)
        } else {
            None
        };

        // One i32 scratch for a STRING header's address (`STR_ADDR_TMP`).
        let str_addr_tmp = if func.body.iter().any(MirStmt::reaches_place_with_call) {
            let idx = (params.len() as u32) + extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((1, ValType::I32));
            Some(idx)
        } else {
            None
        };

        // The scratch pairs of the operators reading their operands twice (`PAIR_TMP`).
        let pair_tmp = alloc_pair_scratch(&func.body, params.len() as u32, &mut extra_locals);

        // A local for each shared value (`SHARED_TMP`).
        let shared_tmp = alloc_shared_scratch(&func.body, params.len() as u32, &mut extra_locals);

        // What a `__CATCH` lands with, and the stack pointer it puts back.
        let try_scratch = crate::emit_stmt::alloc_try_scratch(
            &func.body,
            params.len() as u32,
            &mut extra_locals,
            self.stack.map(|stack| stack.sp_global),
        );

        // Where `rk.forget` walks the cells of a handle's TYPE.
        let forget_scratch = crate::emit_stmt::alloc_forget_scratch(
            &func.body,
            params.len() as u32,
            &mut extra_locals,
        );

        let frame_size = frame_base.map(|_| frame_bytes(func));

        // Emit function body
        let mut wasm_func = wasm_encoder::Function::new(extra_locals);
        self.emit_entry(&mut wasm_func, func, frame_base, frame_size);

        // The return slot, by `origin_name`: methods store it under the bare
        // method name.
        let return_value: Option<crate::emit_stmt::ReturnValue> = if func.return_type.is_some() {
            use crate::emit_stmt::ReturnValue;
            local_map
                .get(&func.origin_name)
                .and_then(|info| match info {
                    LocalInfo::Scalar { index, .. } => Some(ReturnValue::ScalarLocal(*index)),
                    LocalInfo::StringMemory { address, .. } => {
                        Some(ReturnValue::StringMem(*address))
                    }
                    // A scalar is in memory because its address is taken.
                    LocalInfo::Memory {
                        address,
                        elem: Some(elem),
                    } => Some(ReturnValue::ScalarMem(*address, *elem)),
                    // Otherwise it is an aggregate; its address IS the return
                    // value.
                    LocalInfo::Memory { address, .. } => Some(ReturnValue::AggregateMem(*address)),
                    _ => None,
                })
        } else {
            None
        };

        let prev_floor_tmp =
            crate::mir_cast::DATETIME_FLOOR_TMP.with(|cell| cell.replace(datetime_floor_tmp));
        let prev_addr_tmp = crate::emit_expr::STR_ADDR_TMP.with(|cell| cell.replace(str_addr_tmp));
        let prev_pair_tmp = crate::emit_expr::PAIR_TMP.with(|cell| cell.replace(pair_tmp));
        let prev_shared_tmp = crate::emit_expr::SHARED_TMP.with(|cell| cell.replace(shared_tmp));
        let frame = frame_base.zip(self.stack.map(|stack| stack.sp_global));
        let prev_frame = crate::emit_stmt::FRAME.with(|cell| cell.replace(frame));

        // Automatic storage is fresh at every invocation: wasm locals are zeroed
        // by the engine, but an aggregate at a fixed address must be reset
        // before the body, so initializers lowered into it win.
        for local in &func.locals {
            if local.var_storage == mir::function::MirVariableStorage::Automatic
                && let MirStorage::Memory { address, size, .. } = local.storage
                && size > 0
            {
                wasm_func.instruction(&Instruction::I32Const(address as i32));
                wasm_func.instruction(&Instruction::I32Const(0));
                wasm_func.instruction(&Instruction::I32Const(size as i32));
                wasm_func.instruction(&Instruction::MemoryFill(0));
            }
        }
        // An output starts over too, though its storage is the caller's
        // variable or a scratch: nothing of the value it held is visible.
        for param in &func.params {
            let (MirParamKind::Output, MirType::Pointer(pointee)) = (param.kind, &param.ty) else {
                continue;
            };
            match local_map.get(&param.name) {
                // The empty STRING: its length prefix at 0.
                Some(LocalInfo::StringInOutParam { addr_index, .. }) => {
                    wasm_func.instruction(&Instruction::LocalGet(*addr_index));
                    wasm_func.instruction(&Instruction::I32Const(0));
                    wasm_func.instruction(&Instruction::I32Store(wasm_encoder::MemArg {
                        offset: 0,
                        align: 2,
                        memory_index: 0,
                    }));
                }
                Some(LocalInfo::Pointer { index, .. }) if pointee.size_bytes() > 0 => {
                    wasm_func.instruction(&Instruction::LocalGet(*index));
                    wasm_func.instruction(&Instruction::I32Const(0));
                    wasm_func.instruction(&Instruction::I32Const(pointee.size_bytes() as i32));
                    wasm_func.instruction(&Instruction::MemoryFill(0));
                }
                _ => {}
            }
        }

        // Emit statements
        let lines = emit_stmts_with_return(
            &mut wasm_func,
            &func.body,
            &local_map,
            &self.call_indices,
            &self.builtin_indices,
            return_value,
            self.rk_exception_tag_idx,
            self.raise_hook,
            fb_recv_tmp,
            for_scratch,
            crate::emit_stmt::Catching {
                scratch: try_scratch,
                block_type_idx: self.test_catch_block_type_idx,
            },
            crate::emit_stmt::Forgetting {
                cells: &self.module.handle_cells,
                scratch: forget_scratch,
            },
        );
        if !lines.is_empty() {
            self.func_lines.insert(func.index, lines);
        }

        // Restore the prior context.
        crate::mir_cast::DATETIME_FLOOR_TMP.with(|cell| cell.replace(prev_floor_tmp));
        crate::emit_expr::STR_ADDR_TMP.with(|cell| cell.replace(prev_addr_tmp));
        crate::emit_expr::PAIR_TMP.with(|cell| cell.replace(prev_pair_tmp));
        crate::emit_expr::SHARED_TMP.with(|cell| cell.replace(prev_shared_tmp));
        crate::emit_stmt::FRAME.with(|cell| cell.replace(prev_frame));

        // Push return value at function end — the same shapes a mid-body
        // RETURN pushes, from one implementation — then pop the frame.
        if let Some(ret) = return_value {
            crate::emit_stmt::emit_return_value(&mut wasm_func, ret);
        }
        if let Some((base, sp_global)) = frame {
            crate::emit_stmt::emit_frame_pop(&mut wasm_func, base, sp_global);
        }

        // End function
        wasm_func.instruction(&Instruction::End);
        self.code_section.function(&wasm_func);
    }

    /// Emit a `{test}` function: `() -> i32`, returning the address of a
    /// 12-byte canonical-ABI `result<unit, string>` area. The body is wrapped
    /// in `try_table (catch $rk_exception)`: a `__RAISE` lands in the catch
    /// handler, which writes the Err discriminant and the `(ptr, len)`
    /// payload; normal completion leaves the zeroed Ok.
    fn emit_test_function(&mut self, func: &MirFunction) {
        // The diagnostic marker, as in `emit_function`.
        crate::emit_expr::CURRENT_EMIT_FN
            .with(|c| c.replace(Some(func.name.text(self.db).to_string())));

        // Test functions always have signature `() -> i32` regardless of
        // their MIR-declared params/return (which is `()` for `{test}`).
        let type_idx = self.next_type_idx;
        self.type_section
            .ty()
            .function(std::iter::empty::<ValType>(), vec![ValType::I32]);
        self.next_type_idx += 1;
        self.fn_section.function(type_idx);

        // Exported under the test's name, in a debug build. A release is what
        // a plant runs: unexported there, the tests and their wrappers are
        // unreachable and the optimizer removes them. They are still lowered,
        // so the memory layout stays the same in both profiles.
        if func.linkage == MirLinkage::Export && self.profile != Profile::Release {
            let export_name = func
                .export_name
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_else(|| func.name.text(self.db).to_string());
            let wasm_idx = self
                .index_remap
                .get(&func.index)
                .copied()
                .unwrap_or(func.index);
            self.export_section
                .export(&export_name, wasm_encoder::ExportKind::Func, wasm_idx);
        }

        // Per-test 12-byte canonical-ABI result area.
        let result_area = self.alloc_test_result_area();

        // Build local map + extra locals (mirrors `emit_function`); the
        // wrapper takes no params.
        let frame_base = frame_base_local(func, 0);
        let local_map = build_local_map(func, frame_base);
        let mut extra_locals: Vec<(u32, ValType)> = Vec::new();
        for local in &func.locals {
            if let MirStorage::Scalar { .. } = local.storage
                && let Some(vt) = mir_type_to_val_type(&local.ty)
            {
                extra_locals.push((1, vt));
            }
        }
        if frame_base.is_some() {
            extra_locals.push((1, ValType::I32));
        }

        // Two i32 scratch locals for the catch handler to stash `(ptr, len)`.
        let scratch_base: u32 = extra_locals.iter().map(|(c, _)| *c).sum();
        extra_locals.push((2, ValType::I32));
        let ptr_tmp = scratch_base;
        let len_tmp = scratch_base + 1;

        // Receiver scratch, as in `emit_function`; the wrapper takes no params,
        // so `scratch_base` omits them.
        let fb_recv_tmp = if crate::emit_stmt::stmts_need_dynamic_fb_base(&func.body, &local_map) {
            let idx = extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((1, ValType::I32));
            Some(idx)
        } else {
            None
        };

        // Per-FOR end/step snapshots, as in `emit_function`. The test
        // wrapper takes no params, hence the 0.
        let for_scratch = alloc_for_scratch(&func.body, 0, &mut extra_locals);

        // Calendar floor-division scratch, as in `emit_function` (no params).
        let datetime_floor_tmp = if crate::mir_cast::body_needs_datetime_floor_tmp(&func.body) {
            let idx = extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((1, ValType::I64));
            Some(idx)
        } else {
            None
        };

        // STRING header address scratch, as in `emit_function` (no params).
        let str_addr_tmp = if func.body.iter().any(MirStmt::reaches_place_with_call) {
            let idx = extra_locals.iter().map(|(c, _)| *c).sum::<u32>();
            extra_locals.push((1, ValType::I32));
            Some(idx)
        } else {
            None
        };

        // Wrapping division scratch, as in `emit_function` (no params).
        let pair_tmp = alloc_pair_scratch(&func.body, 0, &mut extra_locals);

        // Shared values, as in `emit_function` (no params).
        let shared_tmp = alloc_shared_scratch(&func.body, 0, &mut extra_locals);

        let frame_size = frame_base.map(|_| frame_bytes(func));

        // A `__TRY` of the test's own: what its `__CATCH` lands with.
        let try_scratch = crate::emit_stmt::alloc_try_scratch(
            &func.body,
            0,
            &mut extra_locals,
            self.stack.map(|stack| stack.sp_global),
        );
        // Where `rk.forget` walks the cells of a handle's TYPE.
        let forget_scratch =
            crate::emit_stmt::alloc_forget_scratch(&func.body, 0, &mut extra_locals);
        let mut wasm_func = wasm_encoder::Function::new(extra_locals);
        self.emit_entry(&mut wasm_func, func, frame_base, frame_size);

        let prev_floor_tmp =
            crate::mir_cast::DATETIME_FLOOR_TMP.with(|cell| cell.replace(datetime_floor_tmp));
        let prev_addr_tmp = crate::emit_expr::STR_ADDR_TMP.with(|cell| cell.replace(str_addr_tmp));
        let prev_pair_tmp = crate::emit_expr::PAIR_TMP.with(|cell| cell.replace(pair_tmp));
        let prev_shared_tmp = crate::emit_expr::SHARED_TMP.with(|cell| cell.replace(shared_tmp));
        // A RETURN in a test leaves the wrapper, whose next call starts the
        // stack over: no frame to pop.
        let prev_frame = crate::emit_stmt::FRAME.with(|cell| cell.replace(None));

        let tag_idx = self.rk_exception_tag_idx.expect(
            "rk_exception_tag_idx must be set whenever any function (including tests) is emitted: \
             the test wrapper always uses the tag for `try_table (catch $rk_exception)`",
        );
        let catch_block_ty = self
            .test_catch_block_type_idx
            .expect("test_catch_block_type_idx must be set when emitting a {test} function");

        // block $on_catch (result i32 i32)
        wasm_func.instruction(&Instruction::Block(wasm_encoder::BlockType::FunctionType(
            catch_block_ty,
        )));
        //   try_table (catch $rk_exception 0)
        wasm_func.instruction(&Instruction::TryTable(
            wasm_encoder::BlockType::Empty,
            std::borrow::Cow::Owned(vec![wasm_encoder::Catch::One {
                tag: tag_idx,
                label: 0, // -> $on_catch (outer scope of try_table)
            }]),
        ));

        // A RETURN leaves with what normal completion leaves: the result area,
        // its Ok still in place. The test's own result is a local of the test.
        let lines = emit_stmts_with_return(
            &mut wasm_func,
            &func.body,
            &local_map,
            &self.call_indices,
            &self.builtin_indices,
            Some(crate::emit_stmt::ReturnValue::AggregateMem(
                MemAddr::Static(result_area),
            )),
            self.rk_exception_tag_idx,
            self.raise_hook,
            fb_recv_tmp,
            for_scratch,
            crate::emit_stmt::Catching {
                scratch: try_scratch,
                block_type_idx: self.test_catch_block_type_idx,
            },
            crate::emit_stmt::Forgetting {
                cells: &self.module.handle_cells,
                scratch: forget_scratch,
            },
        );
        if !lines.is_empty() {
            self.func_lines.insert(func.index, lines);
        }

        crate::mir_cast::DATETIME_FLOOR_TMP.with(|cell| cell.replace(prev_floor_tmp));
        crate::emit_expr::STR_ADDR_TMP.with(|cell| cell.replace(prev_addr_tmp));
        crate::emit_expr::PAIR_TMP.with(|cell| cell.replace(prev_pair_tmp));
        crate::emit_expr::SHARED_TMP.with(|cell| cell.replace(prev_shared_tmp));
        crate::emit_stmt::FRAME.with(|cell| cell.replace(prev_frame));

        // end try_table — only reached on the success (no-throw) path.
        wasm_func.instruction(&Instruction::End);

        // Success: Ok, written so that a test run again in the same instance
        // (`run-test`) does not read the Err of a run before, with the
        // test's `test-state` 4 bytes on: `passed` (0) for a FUNCTION, and
        // for a FUNCTION_BLOCK `running` (1) until a cycle leaves its DONE
        // TRUE. The area's address as the i32 result, returned early.
        wasm_func.instruction(&Instruction::I32Const(result_area as i32));
        wasm_func.instruction(&Instruction::I32Const(0));
        wasm_func.instruction(&Instruction::I32Store8(wasm_encoder::MemArg {
            offset: 0,
            align: 0,
            memory_index: 0,
        }));
        wasm_func.instruction(&Instruction::I32Const(result_area as i32));
        match &func.test_done {
            Some(done) => {
                crate::emit_expr::emit_expr(&mut wasm_func, done, &local_map, &self.call_indices);
                wasm_func.instruction(&Instruction::I32Eqz);
            }
            None => {
                wasm_func.instruction(&Instruction::I32Const(0));
            }
        }
        wasm_func.instruction(&Instruction::I32Store8(wasm_encoder::MemArg {
            offset: 4,
            align: 0,
            memory_index: 0,
        }));
        wasm_func.instruction(&Instruction::I32Const(result_area as i32));
        wasm_func.instruction(&Instruction::Return);

        // end $on_catch — entered only via the catch branch with
        // `(msg_ptr, msg_len)` on the stack as the block's result.
        wasm_func.instruction(&Instruction::End);

        // Catch handler: stash, cut to what the host can read, then write
        // Err variant into the area.
        wasm_func.instruction(&Instruction::LocalSet(len_tmp));
        wasm_func.instruction(&Instruction::LocalSet(ptr_tmp));
        crate::control::cut_message(&mut wasm_func, self.utf8_cut(), ptr_tmp, len_tmp);
        // discriminant = 1 (Err) at offset 0
        wasm_func.instruction(&Instruction::I32Const(result_area as i32));
        wasm_func.instruction(&Instruction::I32Const(1));
        wasm_func.instruction(&Instruction::I32Store8(wasm_encoder::MemArg {
            offset: 0,
            align: 0,
            memory_index: 0,
        }));
        // string ptr at offset 4
        wasm_func.instruction(&Instruction::I32Const((result_area + 4) as i32));
        wasm_func.instruction(&Instruction::LocalGet(ptr_tmp));
        wasm_func.instruction(&Instruction::I32Store(wasm_encoder::MemArg {
            offset: 0,
            align: 2,
            memory_index: 0,
        }));
        // string len at offset 8
        wasm_func.instruction(&Instruction::I32Const((result_area + 8) as i32));
        wasm_func.instruction(&Instruction::LocalGet(len_tmp));
        wasm_func.instruction(&Instruction::I32Store(wasm_encoder::MemArg {
            offset: 0,
            align: 2,
            memory_index: 0,
        }));
        // Push the area's address as the i32 result.
        wasm_func.instruction(&Instruction::I32Const(result_area as i32));

        // End function — i32 on stack.
        wasm_func.instruction(&Instruction::End);
        self.code_section.function(&wasm_func);
    }

    fn finish(mut self) -> wasm_encoder::Module {
        // The module's own memory, exported for the host to read and write.
        self.export_section
            .export("memory", wasm_encoder::ExportKind::Memory, 0);

        // The RETAIN band bounds as two immutable i32 globals, appended after
        // any grafted globals; `retain_size == 0` means no retained variables.
        let retain_global = |value: u32| {
            (
                wasm_encoder::GlobalType {
                    val_type: wasm_encoder::ValType::I32,
                    mutable: false,
                    shared: false,
                },
                wasm_encoder::ConstExpr::i32_const(value as i32),
            )
        };
        let retain_base_idx = self.global_section.len();
        let (ty, init) = retain_global(self.module.retain_base);
        self.global_section.global(ty, &init);
        let retain_size_idx = self.global_section.len();
        let (ty, init) = retain_global(self.module.retain_size);
        self.global_section.global(ty, &init);
        self.export_section.export(
            "retain_base",
            wasm_encoder::ExportKind::Global,
            retain_base_idx,
        );
        self.export_section.export(
            "retain_size",
            wasm_encoder::ExportKind::Global,
            retain_size_idx,
        );

        // The host-visible GLOBALS band, same two-integer contract; RETAIN
        // globals appear in both bands.
        let globals_base_idx = self.global_section.len();
        let (ty, init) = retain_global(self.module.globals_base);
        self.global_section.global(ty, &init);
        let globals_size_idx = self.global_section.len();
        let (ty, init) = retain_global(self.module.globals_size);
        self.global_section.global(ty, &init);
        self.export_section.export(
            "globals_base",
            wasm_encoder::ExportKind::Global,
            globals_base_idx,
        );
        self.export_section.export(
            "globals_size",
            wasm_encoder::ExportKind::Global,
            globals_size_idx,
        );

        // The three located bands, on the same two-integer contract. Emitted
        // only for an area the workspace actually declares something in: an
        // export is a root the optimizer cannot remove, so a module with no
        // I/O must not pay for six of them. A host looks a band up rather
        // than assuming it is there, exactly as it does for `__init`.
        for (base_name, size_name, base, size) in [
            (
                "input_base",
                "input_size",
                self.module.input_base,
                self.module.input_size,
            ),
            (
                "output_base",
                "output_size",
                self.module.output_base,
                self.module.output_size,
            ),
            (
                "marker_base",
                "marker_size",
                self.module.marker_base,
                self.module.marker_size,
            ),
        ] {
            if size == 0 {
                continue;
            }
            let base_idx = self.global_section.len();
            let (ty, init) = retain_global(base);
            self.global_section.global(ty, &init);
            let size_idx = self.global_section.len();
            let (ty, init) = retain_global(size);
            self.global_section.global(ty, &init);
            self.export_section
                .export(base_name, wasm_encoder::ExportKind::Global, base_idx);
            self.export_section
                .export(size_name, wasm_encoder::ExportKind::Global, size_idx);
        }

        let mut module = wasm_encoder::Module::new();
        module.section(&self.type_section);
        module.section(&self.import_section);
        module.section(&self.fn_section);
        // The one memory, as large as the layout needs, and never larger:
        // what a host passes lands in the scratch, or traps.
        let pages = core_memory_pages(self.module);
        let mut memories = wasm_encoder::MemorySection::new();
        memories.memory(wasm_encoder::MemoryType {
            minimum: pages,
            maximum: Some(pages),
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        module.section(&memories);
        // Tag section (per the exception-handling proposal, between Memory
        // and Global). Only emitted when the module actually `__RAISE`s.
        if let Some(type_idx) = self.rk_exception_tag_type_idx {
            let mut tags = wasm_encoder::TagSection::new();
            tags.tag(wasm_encoder::TagType {
                kind: wasm_encoder::TagKind::Exception,
                func_type_idx: type_idx,
            });
            module.section(&tags);
        }
        // The global section always carries the two RETAIN-band globals;
        // grafted globals precede them.
        module.section(&self.global_section);
        module.section(&self.export_section);
        module.section(&self.code_section);

        // IEC string data, grafted data segments and the control interface's
        // messages all target memory 0 and never overlap (the IEC layout
        // starts at `BUILTIN_RESERVED_FLOOR`, the control area past it).
        let mut data_section = self.extra_data_section;
        for (offset, bytes) in &self.module.string_data {
            data_section.active(
                0,
                &wasm_encoder::ConstExpr::i32_const(*offset as i32),
                bytes.iter().copied(),
            );
        }
        // The constants among the variables, which `write-memory` refuses,
        // and the runs of the retain band `restore-retain` writes back.
        for (pairs, at) in [
            (&self.module.constant_ranges, self.module.constant_ranges_at),
            (&self.module.retain_runs, self.module.retain_runs_at),
        ] {
            if pairs.is_empty() {
                continue;
            }
            let table: Vec<u8> = pairs
                .iter()
                .flat_map(|(start, end)| [start.to_le_bytes(), end.to_le_bytes()])
                .flatten()
                .collect();
            data_section.active(0, &wasm_encoder::ConstExpr::i32_const(at as i32), table);
        }
        if !data_section.is_empty() {
            module.section(&data_section);
        }

        // The wasm `name` section: every function by its final index, for
        // backtraces and tooling.
        let n_func_imports = self.module.extern_functions.len() as u32;
        let mut named: Vec<(u32, String)> = Vec::new();
        // An import is first among the functions, at its place; a call
        // reaches its wrapper, if it has one, under the index remapped.
        for (at, ext) in self.module.extern_functions.iter().enumerate() {
            named.push((at as u32, ext.name.text(self.db).to_string()));
        }
        for &(at, idx) in &self.import_wrappers {
            let ext = &self.module.extern_functions[at];
            named.push((idx, format!("{}$checked", ext.name.text(self.db))));
        }
        for func in &self.module.functions {
            if let Some(&idx) = self.index_remap.get(&func.index) {
                named.push((idx, func.name.text(self.db).to_string()));
            }
        }
        named.extend(self.control_names.iter().cloned());
        named.sort_by_key(|(idx, _)| *idx);
        let mut fn_names = wasm_encoder::NameMap::new();
        for (idx, name) in &named {
            fn_names.append(*idx, name);
        }
        let mut name_section = wasm_encoder::NameSection::new();
        name_section.functions(&fn_names);
        module.section(&name_section);

        // The stepping tier rides only in a Debug artifact: optimization
        // re-encodes bodies and would orphan these tables.
        if self.profile == Profile::Debug {
            // `debug-functions`: DefinedFuncIndex → IEC name, keyed as `FrameHandle`
            // reports it (imports excluded).
            // A test FUNCTION_BLOCK's test is the runner's, and nothing in
            // the source: a backtrace ends at the block's body, as a test
            // FUNCTION's ends at the FUNCTION.
            let mut func_entries: Vec<debug_format::FuncEntry> = self
                .module
                .functions
                .iter()
                .filter(|func| func.test_done.is_none())
                .filter_map(|func| {
                    self.index_remap
                        .get(&func.index)
                        .map(|&widx| debug_format::FuncEntry {
                            defined_index: widx - n_func_imports,
                            name: func.name.text(self.db).to_string(),
                        })
                })
                .collect();
            func_entries.sort_by_key(|e| e.defined_index);
            let debug_functions = debug_format::DebugFunctions {
                version: debug_format::DEBUG_FUNCTIONS_VERSION,
                functions: func_entries,
            };
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(debug_format::DEBUG_FUNCTIONS_SECTION),
                data: std::borrow::Cow::Owned(debug_functions.to_msgpack()),
            });

            // `debug-lines`: per-function (within-body offset → source position) by
            // DefinedFuncIndex, each statement's file resolved to its index in the
            // module's file table.
            let file_index: FxHashMap<&str, u32> = self
                .module
                .source_files
                .iter()
                .enumerate()
                .map(|(i, f)| (f.as_str(), i as u32))
                .collect();
            let mut func_line_tables: Vec<debug_format::FuncLines> = self
                .func_lines
                .iter()
                .filter_map(|(mir_idx, recs)| {
                    let widx = *self.index_remap.get(mir_idx)?;
                    let mut lines: Vec<debug_format::LineEntry> = recs
                        .iter()
                        .map(|(offset, loc)| debug_format::LineEntry {
                            offset: *offset,
                            file: file_index.get(loc.file_url.as_str()).copied().unwrap_or(0),
                            line: loc.line,
                            col: loc.column,
                        })
                        .collect();
                    lines.sort_by_key(|e| e.offset);
                    Some(debug_format::FuncLines {
                        defined_index: widx - n_func_imports,
                        lines,
                    })
                })
                .collect();
            func_line_tables.sort_by_key(|f| f.defined_index);
            let debug_lines = debug_format::DebugLines {
                version: debug_format::DEBUG_LINES_VERSION,
                files: self.module.source_files.clone(),
                functions: func_line_tables,
            };
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(debug_format::DEBUG_LINES_SECTION),
                data: std::borrow::Cow::Owned(debug_lines.to_msgpack()),
            });

            // `debug-locals`: per-function scalar-local labels and the
            // instance-pointer slot, by DefinedFuncIndex. Every function gets a
            // table, even one with no locals.
            let all_indices: std::collections::BTreeSet<u32> = self
                .func_locals
                .keys()
                .chain(self.func_memory_locals.keys())
                .chain(self.func_frame_locals.keys())
                .chain(self.func_local_pointers.keys())
                .chain(self.func_this_slot.keys())
                .copied()
                .collect();
            let mut func_local_tables: Vec<debug_format::FuncLocals> = all_indices
                .into_iter()
                .filter_map(|mir_idx| {
                    let widx = *self.index_remap.get(&mir_idx)?;
                    let mut vars: Vec<debug_format::LocalVar> = self
                        .func_locals
                        .get(&mir_idx)
                        .map(|locals| {
                            locals
                                .iter()
                                .map(|(wasm_index, name, elem)| debug_format::LocalVar {
                                    wasm_index: *wasm_index,
                                    name: name.clone(),
                                    ty: mir::debug_symbols::sym_type_of(*elem),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    vars.sort_by_key(|v| v.wasm_index);
                    let memory = self
                        .func_memory_locals
                        .get(&mir_idx)
                        .cloned()
                        .unwrap_or_default();
                    let frame = self.func_frame_locals.get(&mir_idx).cloned().map(
                        |(slot, size, tables)| debug_format::FrameLocals {
                            slot,
                            memory: tables.symbols,
                            arrays: tables.arrays,
                            pointers: tables.pointers,
                            size,
                            containers: tables.containers,
                        },
                    );
                    Some(debug_format::FuncLocals {
                        defined_index: widx - n_func_imports,
                        locals: vars,
                        memory: memory.symbols,
                        arrays: memory.arrays,
                        this_slot: self.func_this_slot.get(&mir_idx).copied(),
                        pointers: memory.pointers,
                        local_pointers: self
                            .func_local_pointers
                            .get(&mir_idx)
                            .cloned()
                            .unwrap_or_default(),
                        frame,
                        containers: memory.containers,
                    })
                })
                .collect();
            func_local_tables.sort_by_key(|f| f.defined_index);
            let debug_locals = debug_format::DebugLocals {
                version: debug_format::DEBUG_LOCALS_VERSION,
                functions: func_local_tables,
                types: std::mem::take(&mut self.local_type_table).into_entries(),
            };
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(debug_format::DEBUG_LOCALS_SECTION),
                data: std::borrow::Cow::Owned(debug_locals.to_msgpack()),
            });
        }

        // The debug-symbol table (`debug-symbols`), for by-name monitoring;
        // strippable.
        // The stack's region is placed here, past what MIR laid out.
        let mut symbols = self.module.debug_symbols.clone();
        symbols.stack = self.stack_bounds;
        let debug_bytes = symbols.to_msgpack();
        module.section(&wasm_encoder::CustomSection {
            name: std::borrow::Cow::Borrowed(mir::debug_symbols::DEBUG_SYMBOLS_SECTION),
            data: std::borrow::Cow::Owned(debug_bytes),
        });

        // The retain map is load-bearing: the runtime restores only these
        // ranges. Release optimization must keep it.
        if !self.module.retain_map.ranges.is_empty() {
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(debug_format::RETAIN_MAP_SECTION),
                data: std::borrow::Cow::Owned(self.module.retain_map.to_msgpack()),
            });
        }

        // What a new instance takes over from the one it replaces, in every
        // build, empty or not: a module without it is one a host cannot move
        // a program out of.
        module.section(&wasm_encoder::CustomSection {
            name: std::borrow::Cow::Borrowed(debug_format::MOVE_MAP_SECTION),
            data: std::borrow::Cow::Owned(self.module.move_map.to_msgpack()),
        });

        // Which located variable is which cell. Load-bearing: without it the
        // band exports give a host three ranges and no way to bind a channel
        // to one variable inside them.
        if !self.module.located_map.entries.is_empty() {
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(debug_format::LOCATED_MAP_SECTION),
                data: std::borrow::Cow::Owned(self.module.located_map.to_msgpack()),
            });
        }

        // The schedule, load-bearing too: policy as data, so a task keeps its
        // name, priority and RESOURCE.
        if let Some(manifest) = &self.module.schedule_manifest {
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(debug_format::SCHEDULE_SECTION),
                data: std::borrow::Cow::Owned(manifest.to_msgpack()),
            });
        }

        // The `{test}` manifest, load-bearing for `rk test`, which builds the
        // debug profile and optimizes that. A release lists no test because
        // it exports none.
        if self.profile != Profile::Release && !self.module.test_manifest.tests.is_empty() {
            module.section(&wasm_encoder::CustomSection {
                name: std::borrow::Cow::Borrowed(
                    debug_format::test_manifest::TEST_MANIFEST_SECTION,
                ),
                data: std::borrow::Cow::Owned(self.module.test_manifest.to_msgpack()),
            });
        }

        module
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// Build WASM function signature from MIR params and return type.
/// The builtin that checks a value of `ty` the module passes to an import,
/// before the call: a STRING for UTF-8 and a CHAR for a character, as WIT's
/// `string` and `char` must be, or the component model traps.
fn import_check(ty: &MirType) -> Option<&'static str> {
    match ty {
        MirType::String { .. } => Some("rk.utf8_check"),
        MirType::Elementary(MirElementary::Char) => Some("rk.char_check"),
        _ => None,
    }
}

fn build_signature(
    params: &[MirParam],
    return_type: &Option<MirType>,
) -> (Vec<ValType>, Vec<ValType>) {
    let mut wasm_params = Vec::new();
    for param in params {
        match param.kind {
            MirParamKind::InOut | MirParamKind::Output if matches!(&param.ty, MirType::Pointer(inner) if matches!(inner.as_ref(), MirType::String { .. })) =>
            {
                // STRING `VAR_IN_OUT` / `VAR_OUTPUT` is (addr, cap), so mutators
                // can clamp writes.
                wasm_params.push(ValType::I32); // addr
                wasm_params.push(ValType::I32); // cap
            }
            MirParamKind::This | MirParamKind::InOut | MirParamKind::Output => {
                wasm_params.push(ValType::I32); // pointer
            }
            MirParamKind::Input => {
                match &param.ty {
                    MirType::String { .. } => {
                        wasm_params.push(ValType::I32); // ptr
                        wasm_params.push(ValType::I32); // len
                    }
                    ty => {
                        if let Some(vt) = mir_type_to_val_type(ty) {
                            wasm_params.push(vt);
                        } else {
                            wasm_params.push(ValType::I32); // pointer for memory-resident
                        }
                    }
                }
            }
        }
    }

    let results = match return_type {
        // A STRING return is (ptr, len), pushed in that order at the epilogue.
        Some(MirType::String { .. }) => vec![ValType::I32, ValType::I32],
        // An aggregate returns the address of the callee's static return slot;
        // the caller copies out of it.
        Some(MirType::Struct(_)) | Some(MirType::Array(_)) => vec![ValType::I32],
        Some(ty) => mir_type_to_val_type(ty)
            .map(|vt| vec![vt])
            .unwrap_or_default(),
        None => Vec::new(),
    };

    (wasm_params, results)
}

/// Build LocalInfo map from a MirFunction's params and locals.
/// The wasm local holding the start of a recursive function's frame, when
/// it pushes one: the first after its `param_count` parameters and MIR's
/// scalar locals, which the emitter declares first.
fn frame_base_local(func: &MirFunction, param_count: u32) -> Option<u32> {
    if frame_bytes(func) == 0 {
        return None;
    }
    let scalars = func
        .locals
        .iter()
        .filter(|local| {
            matches!(local.storage, MirStorage::Scalar { .. })
                && mir_type_to_val_type(&local.ty).is_some()
        })
        .count() as u32;
    Some(param_count + scalars)
}

pub(crate) fn build_local_map(
    func: &MirFunction,
    frame_base: Option<u32>,
) -> FxHashMap<hir::hir_def::interned::identifier::Ident, LocalInfo> {
    let mut map = FxHashMap::default();
    let mut param_idx: u32 = 0;

    // Parameters - mapped by their position in the WASM signature
    for param in &func.params {
        match param.kind {
            MirParamKind::This => {
                map.insert(
                    param.name,
                    LocalInfo::Pointer {
                        index: param_idx,
                        pointee_elem: None,
                    },
                );
                param_idx += 1;
            }
            MirParamKind::InOut | MirParamKind::Output => {
                // STRING `VAR_IN_OUT` / `VAR_OUTPUT` flatten to (addr, cap) (see
                // `build_signature`).
                if let MirType::Pointer(inner) = &param.ty
                    && matches!(inner.as_ref(), MirType::String { .. })
                {
                    map.insert(
                        param.name,
                        LocalInfo::StringInOutParam {
                            addr_index: param_idx,
                            cap_index: param_idx + 1,
                        },
                    );
                    param_idx += 2;
                    continue;
                }

                // For InOut/Output, the pointee is the actual type (unwrap
                // Pointer wrapper). An enum or a subrange is read and written
                // at its storage's width, as a variable of its type is: the
                // value after it is another.
                let scalar = |ty: &MirType| match ty {
                    MirType::Elementary(e) => Some(*e),
                    MirType::Enum(e) => Some(e.storage),
                    MirType::Subrange(s) => Some(s.base),
                    _ => None,
                };
                let pointee_elem = match &param.ty {
                    MirType::Pointer(inner) => scalar(inner),
                    ty => scalar(ty),
                };
                map.insert(
                    param.name,
                    LocalInfo::Pointer {
                        index: param_idx,
                        pointee_elem,
                    },
                );
                param_idx += 1;
            }
            MirParamKind::Input => {
                match &param.ty {
                    MirType::String { .. } => {
                        // String params take 2 WASM params (ptr, len)
                        map.insert(
                            param.name,
                            LocalInfo::StringParam {
                                ptr_index: param_idx,
                                len_index: param_idx + 1,
                            },
                        );
                        param_idx += 2;
                    }
                    // Aggregate VAR_INPUT: a pointer to the caller's call-entry
                    // snapshot, dereferenced like an InOut param.
                    MirType::Pointer(inner)
                        if matches!(inner.as_ref(), MirType::Struct(_) | MirType::Array(_)) =>
                    {
                        map.insert(
                            param.name,
                            LocalInfo::Pointer {
                                index: param_idx,
                                pointee_elem: None,
                            },
                        );
                        param_idx += 1;
                    }
                    // A REF_TO VAR_INPUT is a value param: only a written `^`
                    // dereferences it.
                    MirType::Pointer(_) => {
                        map.insert(
                            param.name,
                            LocalInfo::Scalar {
                                index: param_idx,
                                elem: MirElementary::DInt,
                            },
                        );
                        param_idx += 1;
                    }
                    ty => {
                        let elem = match ty {
                            MirType::Elementary(e) => *e,
                            _ => MirElementary::Int,
                        };
                        map.insert(
                            param.name,
                            LocalInfo::Scalar {
                                index: param_idx,
                                elem,
                            },
                        );
                        param_idx += 1;
                    }
                }
            }
        }
    }

    // Locals
    for local in &func.locals {
        match local.storage {
            MirStorage::Scalar { local_index } => {
                let elem = match &local.ty {
                    MirType::Elementary(e) => *e,
                    _ => MirElementary::Int,
                };
                map.insert(
                    local.name,
                    LocalInfo::Scalar {
                        index: local_index,
                        elem,
                    },
                );
            }
            MirStorage::Memory { .. } | MirStorage::Frame { .. } => {
                let address = match local.storage {
                    MirStorage::Frame { offset, .. } => MemAddr::Frame {
                        base: frame_base.expect("a frame local in a function without a frame"),
                        offset,
                    },
                    MirStorage::Memory { address, .. } => MemAddr::Static(address),
                    MirStorage::Scalar { .. } => unreachable!(),
                };
                match &local.ty {
                    MirType::String { capacity } => {
                        map.insert(
                            local.name,
                            LocalInfo::StringMemory {
                                address,
                                capacity: *capacity,
                            },
                        );
                    }
                    ty => {
                        // An enum and a subrange load and store at their lane,
                        // as `emit_typed_mem_load` has them.
                        let elem = match ty {
                            MirType::Elementary(e) => Some(*e),
                            MirType::Enum(e) => Some(e.storage),
                            MirType::Subrange(s) => Some(s.base),
                            _ => None,
                        };
                        map.insert(local.name, LocalInfo::Memory { address, elem });
                    }
                }
            }
        }
    }

    map
}

/// Map MirType to a WASM ValType (None for memory-resident types).
pub(crate) fn mir_type_to_val_type(ty: &MirType) -> Option<ValType> {
    match ty {
        MirType::Elementary(e) => Some(mir_elementary_to_val_type(*e)),
        // An enum's lane is its declared storage, a subrange's its base.
        MirType::Enum(e) => Some(mir_elementary_to_val_type(e.storage)),
        MirType::Subrange(s) => Some(mir_elementary_to_val_type(s.base)),
        MirType::Pointer(_) => Some(ValType::I32),
        _ => None, // Memory-resident types don't have a single ValType
    }
}

/// Map MirElementary to WASM ValType.
pub(crate) fn mir_elementary_to_val_type(elem: MirElementary) -> ValType {
    if elem.is_float() {
        if elem.is_64bit() {
            ValType::F64
        } else {
            ValType::F32
        }
    } else if elem.is_64bit() {
        ValType::I64
    } else {
        ValType::I32
    }
}
