// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

pub mod async_call;
pub mod debug_symbols;
pub mod expr;
pub mod function;
pub mod located;
pub mod memory;
pub mod raise_hook;
mod reach;
pub mod retain_map;
pub mod schedule;
pub mod stmt;
/// The `{test}` manifest lives in `debug_format`, the schema crate hosts read.
pub use debug_format::test_manifest;
pub mod types;

pub mod lower;

use hir::hir_def::interned::identifier::Ident;
use rustc_hash::FxHashMap;

use crate::debug_symbols::DebugSymbols;
use crate::function::{MirExternFunction, MirFunction};
use crate::memory::MirMemoryLayout;
use crate::test_manifest::TestManifest;
use crate::types::MirType;

/// A fully lowered MIR module, ready for backend consumption.
#[derive(Debug, Clone)]
pub struct MirModule {
    /// All functions (including monomorphized copies and lowered methods).
    pub functions: Vec<MirFunction>,

    /// Extern function declarations (imports).
    pub extern_functions: Vec<MirExternFunction>,

    /// Instance type layouts (FB and Class types used in the module).
    pub instance_types: Vec<MirInstanceType>,

    /// The instance types of the workspace's FUNCTION_BLOCKs, CLASSes and
    /// PROGRAMs, by the name of their struct, each with the configuration's
    /// globals whose name its code reads as something else (normally none),
    /// for the debug symbols: an instance reads a name it has no member of
    /// as its code does. A library's block has no entry: its code sees no
    /// global.
    pub workspace_instances: FxHashMap<Ident, Vec<Ident>>,

    /// Function name → function index (imports first, then locals).
    pub function_indices: FxHashMap<Ident, u32>,

    /// Type name → type index.
    pub type_indices: FxHashMap<Ident, u32>,

    /// Memory layout — fully resolved.
    pub memory_layout: MirMemoryLayout,

    /// String data section entries: (offset, bytes), a literal's `id` its
    /// index.
    pub string_data: Vec<(u32, Vec<u8>)>,

    /// Test manifest: metadata about test functions.
    pub test_manifest: TestManifest,

    /// Start of the contiguous RETAIN band the host snapshots and restores;
    /// `retain_size == 0` without `RETAIN` variables.
    pub retain_base: u32,
    pub retain_size: u32,

    /// Start and byte length of the contiguous GLOBALS band: every configuration
    /// `VAR_GLOBAL` as one host-visible region. RETAIN globals sit in its
    /// overlap with the retain band.
    pub globals_base: u32,
    pub globals_size: u32,

    /// The three located (`AT %…`) bands: `%I` written by the host before a
    /// scan, `%Q` read back after it, `%M` the program's own marker area.
    /// Each is contiguous, so a host copies one range per direction; all
    /// three are zero-sized when the workspace declares no located variable.
    pub input_base: u32,
    pub input_size: u32,
    pub output_base: u32,
    pub output_size: u32,
    pub marker_base: u32,
    pub marker_size: u32,

    /// Where the cells of the namespaces' constants start, past the
    /// variables and their bands: the end of what a host may write. The
    /// string literals come after them.
    pub constants_base: u32,

    /// The bytes of the other CONSTANTs, which lie among the variables: a
    /// configuration's `VAR_GLOBAL CONSTANT` and each member an instance's POU
    /// declares `CONSTANT`. `write-memory` refuses a write that touches one.
    /// Sorted and joined, `[start, end)` each, held as a table of `u32` pairs
    /// at [`Self::constant_ranges_at`], past the variables.
    pub constant_ranges: Vec<(u32, u32)>,
    pub constant_ranges_at: u32,

    /// What `restore-retain` writes back: the retain map's ranges, sorted
    /// and joined, `[from, to)` from the start of the retain band each. The
    /// rest of the band, what a retained instance holds that is not
    /// retained, keeps the value `__init` gave it. Held as a table of `u32`
    /// pairs at [`Self::retain_runs_at`], past the variables.
    pub retain_runs: Vec<(u32, u32)>,
    pub retain_runs_at: u32,

    /// Resolved task schedule of the module's CONFIGURATION; `None` without one.
    pub schedule: Option<schedule::MirSchedule>,

    /// The schedule as the module carries it (the `rk.schedule` section),
    /// built once instance addresses are final.
    pub schedule_manifest: Option<debug_format::ScheduleManifest>,

    /// Debug-symbol table: every debuggable variable at its absolute address,
    /// emitted as the `debug-symbols` section.
    pub debug_symbols: DebugSymbols,

    /// The call each async import's body makes, by the body's symbol: the
    /// body codegen emits for an `{extern}` FUNCTION_BLOCK.
    pub async_calls: FxHashMap<Ident, async_call::MirAsyncCall>,

    /// Per-field RETAIN map: which byte ranges of the retain band persist
    /// (see `retain_map`), emitted as the `retain-map` section.
    pub retain_map: debug_format::RetainMap,

    /// What a new instance of the component takes over from the one it
    /// replaces, and the words that tell when it may, emitted as the
    /// `move-map` section in every build.
    pub move_map: debug_format::MoveMap,

    /// The cells of each TYPE marked `{transient}` among the variables kept
    /// between scans, by the TYPE's name: where `rk.forget` looks for a
    /// handle the program gave up ([`stmt::MirStmt::Forget`]). Sorted by
    /// name; a TYPE no such variable holds has no entry.
    pub handle_cells: Vec<HandleCells>,

    /// Which located (`AT %…`) variable sits where inside the three bands,
    /// emitted as the `located-map` section. Empty when the workspace
    /// declares none, and the section is then not emitted at all.
    pub located_map: debug_format::LocatedMap,

    /// Source file URLs, indexed by `MirSourceLocation::file_id` and emitted
    /// as `DebugLines::files`.
    pub source_files: Vec<String>,

    /// The size of the stack recursive calls push their frames on, when
    /// `config.toml` sets one (`stack_size`). `None` gives the stack the
    /// largest frame and 64 KiB more. Lowering leaves it unset: the build
    /// reads the setting.
    pub stack_size: Option<u64>,

    /// For each import, by its place in [`Self::extern_functions`], the most
    /// elements any call of it passes an `ARRAY[*]` of: the longest list a
    /// call keeps of what the import gives. 0 for one that gives none.
    pub longest_lists: Vec<u32>,

    /// The capacity of the largest STRING the module declares, in a
    /// variable, a parameter, a field or an element: the longest string a
    /// host can write into a STRING a call passes.
    pub largest_string: u32,
}

/// The cells of one TYPE marked `{transient}` among the variables kept
/// between scans ([`MirModule::handle_cells`]): each of its values that a
/// global, a program, an instance or a STRUCT in them holds, an array's
/// elements included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleCells {
    /// The TYPE, by its path from the root and its name
    /// ([`hir::hir_ty::transient::handle_type_name`]).
    pub ty: compact_str::CompactString,
    /// The elementary type its values are stored as: how a cell is read.
    pub elementary: types::MirElementary,
    /// Where they are, in runs: `count` cells `stride` bytes apart from
    /// `addr`, in the order of their addresses.
    pub runs: Vec<CellRun>,
}

/// `count` cells, `stride` bytes apart, from `addr` ([`HandleCells`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRun {
    pub addr: u32,
    pub count: u32,
    pub stride: u32,
}

/// Instance type layout for a FUNCTION_BLOCK or CLASS.
/// Forms a recursive tree via `nested_instance` on fields.
#[derive(Debug, Clone)]
pub struct MirInstanceType {
    pub name: Ident,
    pub fields: Vec<MirInstanceField>,
    pub size: u32,
    pub align: u32,
}

/// A field within an instance type (FB/Class).
#[derive(Debug, Clone)]
pub struct MirInstanceField {
    pub name: Ident,
    pub ty: MirType,
    /// Byte offset within the instance.
    pub offset: u32,
    /// The instance type name when this field is itself an FB or class.
    pub nested_instance: Option<Ident>,
    /// Pre-computed initialization for this field.
    pub init: Option<MirFieldInit>,
}

/// Flat initialization data for an instance field.
#[derive(Debug, Clone)]
pub struct MirFieldInit {
    /// `(relative offset, value)` stores to run at initialization, nested FBs
    /// flattened.
    pub stores: Vec<MirInitStore>,
}

/// A single initialization store operation.
#[derive(Debug, Clone)]
pub struct MirInitStore {
    /// Relative offset from the field's base address.
    pub offset: u32,
    pub value: expr::MirConstant,
}

impl MirModule {
    /// Look up an instance type by name.
    pub fn find_instance_type(&self, name: Ident) -> Option<&MirInstanceType> {
        self.instance_types.iter().find(|it| it.name == name)
    }

    /// A function that can call itself again, following the calls lowering
    /// emitted, but has no frame. HIR's call graph decides which functions
    /// get one, and a call it missed would leave a recursive function's
    /// storage shared between its calls: lowering refuses such a module
    /// (`LowerTypeError::UnframedRecursion`). The cycles are found as the
    /// call graph finds them, in the calls lowering emitted.
    pub(crate) fn unframed_recursion(&self) -> Option<&MirFunction> {
        let index: FxHashMap<Ident, usize> = self
            .functions
            .iter()
            .enumerate()
            .map(|(i, func)| (func.name, i))
            .collect();
        let edges: Vec<Vec<usize>> = self
            .functions
            .iter()
            .map(|func| {
                let mut names = Vec::new();
                stmt::callees(&func.body, &mut names);
                names
                    .iter()
                    .filter_map(|name| index.get(name).copied())
                    .collect()
            })
            .collect();
        let cycles = hir::hir_ty::calls::cycles(&edges);
        self.functions
            .iter()
            .zip(cycles.recursive)
            .find(|(func, recursive)| *recursive && func.frame.is_none())
            .map(|(func, _)| func)
    }
}
