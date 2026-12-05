// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use compact_str::CompactString;
use hir::hir_def::interned::identifier::Ident;

use crate::expr::MirExpr;
use crate::stmt::MirStmt;
use crate::types::MirType;

/// A lowered function, ready for codegen.
#[derive(Debug, Clone)]
pub struct MirFunction {
    /// Unique function name. For methods: "FB1$Run".
    /// For monomorphized: "ABS.INT", "ABS.REAL", etc.
    pub name: Ident,

    /// Original function name before mangling/monomorphization.
    pub origin_name: Ident,

    /// Pre-assigned function index in the WASM module.
    pub index: u32,

    /// Function parameters.
    pub params: Vec<MirParam>,

    /// Return type (None = void).
    pub return_type: Option<MirType>,

    /// Local variables (non-parameter).
    pub locals: Vec<MirLocal>,

    /// Function body as a list of statements.
    pub body: Vec<MirStmt>,

    /// How this function should appear externally.
    pub linkage: MirLinkage,

    /// Whether this function is a test (marked with `{test}` pragma).
    pub is_test: bool,

    /// A test FUNCTION_BLOCK's `DONE`, read after each call of its test: the
    /// test is running until a call leaves it TRUE. `None` for a test
    /// FUNCTION, which passes when it returns, and for every other function.
    pub test_done: Option<MirExpr>,

    /// Optional qualified export name (e.g. "Std.Bits.Test.test_shl_byte").
    /// When set, WASM codegen uses this instead of `name` for the export.
    pub export_name: Option<CompactString>,

    /// The WIT name a host calls it by, for an `{export}` FUNCTION: the
    /// component exports it under that name, typed from its parameters and
    /// its return type.
    pub wit_export: Option<CompactString>,

    /// The frame each call pushes on the stack for a function that may call
    /// itself, directly or through others: its memory-resident storage is
    /// [`MirStorage::Frame`]. `None` for every other function, whose storage
    /// has static addresses.
    pub frame: Option<MirFrame>,

    /// Only the host calls it: a PROGRAM body, a connection wrapper,
    /// `__init`, a `{test}`. Nothing of the program runs when it starts, so
    /// the stack it gives recursive calls starts empty there, even after an
    /// exception left frames behind.
    pub host_entry: bool,

    /// Lowered from a library's code, which the debug tables name and
    /// describe no further: no line table and no locals. A module describes
    /// the workspace's code, and names no file of a library's.
    pub library: bool,
}

/// The stack frame of a recursive function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirFrame {
    /// Bytes, a multiple of [`FRAME_ALIGN`], so the next frame starts
    /// aligned as well.
    pub size: u32,
}

/// The alignment of every frame, and of every part of one.
pub const FRAME_ALIGN: u32 = hir::hir_ty::frame::FRAME_ALIGN;

/// An imported (extern) function declaration.
#[derive(Debug, Clone)]
pub struct MirExternFunction {
    pub name: Ident,
    /// Function index (imports come first in WASM).
    pub index: u32,
    /// Import module name.
    pub module: CompactString,
    /// Import field name.
    pub import_name: CompactString,
    /// The `VAR_INPUT`s, and what the host writes into: the STRING
    /// `VAR_IN_OUT` of an import that gives a string, the `ARRAY[*]`s of one
    /// that gives a list, the STRING `VAR_OUTPUT` of one that gives a text,
    /// which is cut to fit it. In declaration order.
    pub params: Vec<MirParam>,
    /// Scalar `VAR_OUTPUT` results, in declaration order. The import returns
    /// the record of these and `return_type` last: one value when it has one
    /// field, and otherwise written at an address the call passes.
    pub out_results: Vec<(Ident, MirType)>,
    pub return_type: Option<MirType>,
    /// Whether the import is re-exported under its name.
    pub linkage: MirLinkage,
    /// Whether the call is lowered async: it returns at once, its status
    /// and the call's handle in one word, the parameters in memory past 4
    /// values, and the result written at an address the call passes last
    /// when the host finishes ([`crate::async_call`]).
    pub asynchronous: bool,
    /// A stream's or a future's `new`, whose two outputs are the ends it
    /// makes: the import returns both in one 64-bit value, the reading end
    /// in its low half, which the call writes where a record of two outputs
    /// goes and reads back as one.
    pub ends: bool,
}

impl MirExternFunction {
    /// The parameters the import itself takes: every one but the
    /// `VAR_IN_OUT`s and the `VAR_OUTPUT` the host writes what it gives
    /// into, which a call passes to the import's wrapper alone.
    pub fn passed(&self) -> impl Iterator<Item = &MirParam> {
        self.params
            .iter()
            .filter(|param| param.kind == MirParamKind::Input)
    }

    /// The fields of what the import returns: its outputs, then the return
    /// type last.
    pub fn results(&self) -> impl Iterator<Item = &MirType> {
        self.out_results
            .iter()
            .map(|(_, ty)| ty)
            .chain(self.return_type.iter())
    }
}

#[derive(Debug, Clone)]
pub struct MirParam {
    pub name: Ident,
    pub ty: MirType,
    pub kind: MirParamKind,
}

impl MirParam {
    /// The name the declaration gives the parameter. An input with storage
    /// of its own, a STRING or one whose address the body takes, is
    /// `x$arg` as a parameter and `x` as the local it fills.
    pub fn declared_name<'db>(&self, db: &'db dyn db::WorkspaceDataBase) -> &'db str {
        let name = self.name.text(db).as_str();
        name.strip_suffix("$arg").unwrap_or(name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirParamKind {
    /// By-value input parameter.
    Input,
    /// By-reference parameter (VAR_IN_OUT).
    InOut,
    /// Output parameter (VAR_OUTPUT).
    Output,
    /// Implicit 'this' pointer for methods.
    This,
}

/// A local variable within a function.
#[derive(Debug, Clone)]
pub struct MirLocal {
    pub name: Ident,
    pub ty: MirType,
    /// Optional initializer expression.
    pub init: Option<MirExpr>,
    /// Pre-computed storage decision — *where* the value physically lives.
    pub storage: MirStorage,
    /// Storage duration: how long the value lives and who can see it.
    /// Orthogonal to `storage` (wasm local vs memory).
    pub var_storage: MirVariableStorage,
}

/// Storage duration of a variable, as the runtime sees it: `Automatic` is
/// fresh on every call or scan (FUNCTION locals, `VAR_TEMP`), `Static`
/// persists across scans, `Retain` across power cycles, `Global` is also
/// addressable by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirVariableStorage {
    Automatic,
    Static,
    Retain,
    Global,
}

/// Storage decision for a variable — computed by MIR, consumed by codegen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirStorage {
    /// Fits in a WASM local (scalars, enums, subranges, pointers).
    Scalar {
        /// WASM local index.
        local_index: u32,
    },
    /// Must be allocated in linear memory (structs, arrays, FBs, strings).
    Memory {
        /// Absolute address in linear memory.
        address: u32,
        size: u32,
        align: u32,
    },
    /// In linear memory, in the frame of the current call: the storage of a
    /// function with a [`MirFunction::frame`].
    Frame {
        /// Bytes from the start of the frame.
        offset: u32,
        size: u32,
        align: u32,
    },
}

/// Function linkage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirLinkage {
    /// Exported function (callable from host).
    Export,
    /// Internal function (only callable within the module).
    Internal,
}
