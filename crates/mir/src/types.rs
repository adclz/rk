// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use compact_str::CompactString;
use hir::hir_def::{expressions::spec::ElementarySpec, interned::identifier::Ident};
use hir::hir_ty::layout;

pub use hir::hir_ty::infer::normalize::DEFAULT_STRING_CAPACITY;

/// A fully resolved, concrete type with known size and alignment.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MirType {
    /// Primitive scalar type (bool, integers, reals, time types).
    Elementary(MirElementary),

    /// Fixed-size UTF-8 string in linear memory: a 4-byte length prefix then
    /// `capacity` bytes of buffer; writes go through `rk.str_assign`, a
    /// capacity-bounded copy.
    String { capacity: u32 },

    /// Struct with known field layout.
    Struct(MirStructType),

    /// Array with known element type and dimensions.
    Array(MirArrayType),

    /// Enum (stored as the underlying integer type).
    Enum(MirEnumType),

    /// Subrange (stored as the underlying integer type, bounds for validation).
    Subrange(MirSubrangeType),

    /// Pointer to another type (used for REF_TO, VAR_IN_OUT).
    Pointer(Box<MirType>),

    /// Void (for functions with no return value).
    Void,

    /// What a `REF_TO` points at, for the debug tables. Never the type of a
    /// value: it is only the pointee of a [`MirType::Pointer`], where
    /// lowering reads it as it reads `Void`, an address typed where it is
    /// dereferenced.
    RefTarget(MirRefTarget),
}

/// The target of a `REF_TO`, or of a VAR_IN_OUT member lowering does not
/// type, as the debug tables describe it.
///
/// Any two compare equal and hash alike. Lowering never typed a `REF_TO`'s
/// pointee, so every `REF_TO` was one type to it, and the code it emits
/// must not come to depend on what a debugger is told.
#[derive(Debug, Clone)]
pub enum MirRefTarget {
    Type(Box<MirType>),
    /// A named type or an instance that was being lowered when the reference
    /// to it was (`next : REF_TO Node`, in `Node`), by its name: lowering it
    /// again would not end. The debug tables have no entry for one that is no
    /// STRUCT's or instance's, and show the address alone.
    Enclosing(Ident),
    /// What an `ARRAY[*]` VAR_IN_OUT member is bound to: an array of this
    /// many dimensions and this element, whose bounds each copy of the body
    /// has as constants and the instance does not keep.
    Conformand {
        rank: u32,
        element: Box<MirType>,
    },
    /// A target lowering has no type for.
    Unknown,
}

impl PartialEq for MirRefTarget {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for MirRefTarget {}

impl std::hash::Hash for MirRefTarget {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// Concrete elementary types  every ANY_* has been resolved to one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MirElementary {
    Bool,
    SInt,
    Int,
    DInt,
    LInt,
    USInt,
    UInt,
    UDInt,
    ULInt,
    Byte,
    Word,
    DWord,
    LWord,
    Real,
    LReal,
    Char,
    Time,
    LTime,
    Date,
    LDate,
    Tod,
    LTod,
    DateAndTime,
    LDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirStructType {
    /// Unique name for the struct type.
    pub name: Ident,
    /// Fields in declaration order.
    pub fields: Vec<MirStructField>,
    /// Total size in bytes (with padding).
    pub size: u32,
    /// Maximum field alignment.
    pub align: u32,
}

/// A VAR_EXTERNAL of an instance's POU ([`crate::MirModule::instance_externals`]):
/// its name as declared, and the key of the global it stands for in the
/// module's global table, which names that global's debug symbols.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirExternal {
    pub name_with_case: Ident,
    pub global: Ident,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirStructField {
    /// The member's name as the author wrote it, for the debug symbols.
    /// Lowering matches [`Self::name`]. A member the compiler adds has a `$`
    /// in it, which no identifier can ([`Self::is_hidden`]).
    pub name_with_case: Ident,
    pub ty: MirType,
    pub offset: u32,
    /// A `Pointer` that is transparently dereferenced on access: a
    /// `VAR_IN_OUT` field holding the caller's l-value. An explicit `REF_TO`
    /// field is not.
    pub by_ref: bool,
    /// A member the instance's POU declares `CONSTANT`: no host writes its
    /// bytes ([`crate::MirModule::constant_ranges`]).
    pub constant: bool,
    /// A member declared `{transient}`, or of a TYPE marked so: what it holds
    /// belongs to the instance of the component that made it, and a new one
    /// starts it over ([`crate::MirModule::move_map`]).
    pub transient: bool,
    /// The TYPE marked `{transient}` the member's values are handles of, an
    /// array's elements' too, by its name: where `rk.forget` looks
    /// ([`crate::MirModule::handle_cells`]). `None` for any other member, one
    /// declared `{transient}` itself among them.
    pub handle: Option<compact_str::CompactString>,
    /// A member declared `{transient}` itself, whatever its type: it starts
    /// over at a move by the program's choice, and the handles it holds
    /// close with the old instance ([`debug_format::MoveMap::resources`]).
    pub marked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirArrayType {
    pub element_type: Box<MirType>,
    /// Dimensions: (lower_bound, upper_bound) per dimension.
    pub dimensions: Vec<(i64, i64)>,
    /// Total element count (product of all dimension sizes).
    pub total_elements: u32,
    /// Size of one element in bytes.
    pub element_size: u32,
    /// Total size in bytes.
    pub size: u32,
    pub align: u32,
}

impl MirArrayType {
    /// The rows after the first `through` dimensions: what `m[i]` names,
    /// laid out where it starts.
    pub fn row(&self, through: usize) -> Option<MirArrayType> {
        let dimensions = self.dimensions.get(through..)?.to_vec();
        let total_elements = dimensions
            .iter()
            .map(|(lower, upper)| (upper - lower + 1).max(0) as u32)
            .product::<u32>();
        Some(MirArrayType {
            element_type: self.element_type.clone(),
            dimensions,
            total_elements,
            element_size: self.element_size,
            size: self.element_size * total_elements,
            align: self.align,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirEnumType {
    pub name: Ident,
    /// Variants with their integer values.
    pub variants: Vec<(CompactString, i64)>,
    /// Underlying storage type (typically Int or DInt).
    pub storage: MirElementary,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MirSubrangeType {
    pub base: MirElementary,
    pub lower: i64,
    pub upper: i64,
}

impl MirType {
    /// Size of this type in bytes, as HIR lays it out
    /// ([`hir::hir_ty::layout`]).
    pub fn size_bytes(&self) -> u32 {
        match self {
            MirType::Elementary(e) => e.size_bytes(),
            // A capacity past what a module addresses is E0322.
            MirType::String { capacity } => layout::string(u64::from(*capacity))
                .size
                .min(u64::from(u32::MAX)) as u32,
            MirType::Struct(s) => s.size,
            MirType::Array(a) => a.size,
            MirType::Enum(e) => e.storage.size_bytes(),
            MirType::Subrange(s) => s.base.size_bytes(),
            MirType::Pointer(_) => layout::POINTER.size as u32,
            MirType::Void | MirType::RefTarget(_) => 0,
        }
    }

    /// Alignment of this type in bytes.
    pub fn alignment(&self) -> u32 {
        match self {
            MirType::Elementary(e) => e.alignment(),
            MirType::String { capacity } => layout::string(u64::from(*capacity)).align,
            MirType::Struct(s) => s.align,
            MirType::Array(a) => a.align,
            MirType::Enum(e) => e.storage.alignment(),
            MirType::Subrange(s) => s.base.alignment(),
            MirType::Pointer(_) => layout::POINTER.align,
            MirType::Void | MirType::RefTarget(_) => 1,
        }
    }

    /// Whether this type fits in a WASM scalar (local variable).
    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
            MirType::Elementary(_) | MirType::Enum(_) | MirType::Subrange(_) | MirType::Pointer(_)
        )
    }
}

impl MirElementary {
    /// Its storage, as HIR lays it out: its own size, a BOOL and an 8-bit
    /// integer one byte, a 16-bit one two.
    ///
    /// The date and time encodings: TIME is i32 ms, LTIME i64 ns; DATE i32
    /// days since 1970, LDATE i64; TOD i32 ms of the day, LTOD i64 ns; DT
    /// i64 seconds since 1970 (bounded to LDT's span in HIR), LDT i64 ns.
    pub fn size_bytes(self) -> u32 {
        layout::elementary(self.spec()).size as u32
    }

    pub fn alignment(self) -> u32 {
        layout::elementary(self.spec()).align
    }

    /// The HIR type it lowers from.
    pub fn spec(self) -> ElementarySpec {
        match self {
            MirElementary::Bool => ElementarySpec::Bool,
            MirElementary::SInt => ElementarySpec::SInt,
            MirElementary::Int => ElementarySpec::Int,
            MirElementary::DInt => ElementarySpec::DInt,
            MirElementary::LInt => ElementarySpec::LInt,
            MirElementary::USInt => ElementarySpec::USInt,
            MirElementary::UInt => ElementarySpec::UInt,
            MirElementary::UDInt => ElementarySpec::UDInt,
            MirElementary::ULInt => ElementarySpec::ULInt,
            MirElementary::Byte => ElementarySpec::Byte,
            MirElementary::Word => ElementarySpec::Word,
            MirElementary::DWord => ElementarySpec::DWord,
            MirElementary::LWord => ElementarySpec::LWord,
            MirElementary::Real => ElementarySpec::Real,
            MirElementary::LReal => ElementarySpec::LReal,
            MirElementary::Char => ElementarySpec::Char,
            MirElementary::Time => ElementarySpec::Time,
            MirElementary::LTime => ElementarySpec::LTime,
            MirElementary::Date => ElementarySpec::Date,
            MirElementary::LDate => ElementarySpec::LDate,
            MirElementary::Tod => ElementarySpec::Tod,
            MirElementary::LTod => ElementarySpec::LTod,
            MirElementary::DateAndTime => ElementarySpec::DateAndTime,
            MirElementary::LDateTime => ElementarySpec::LDateTime,
        }
    }

    /// IEC semantic bit width (BYTE = 8, WORD = 16), distinct from the 32-bit
    /// lane a value of 32 bits or fewer is computed in; shifts, rotates and
    /// narrowing casts respect it.
    pub fn rk_bits(self) -> u32 {
        match self {
            MirElementary::Bool => 1,
            MirElementary::SInt | MirElementary::USInt | MirElementary::Byte => 8,
            MirElementary::Int | MirElementary::UInt | MirElementary::Word => 16,
            // A CHAR is a code point, up to U+10FFFF: the whole lane.
            MirElementary::Char
            | MirElementary::DInt
            | MirElementary::UDInt
            | MirElementary::DWord
            | MirElementary::Real
            | MirElementary::Time
            | MirElementary::Date
            | MirElementary::Tod => 32,
            MirElementary::DateAndTime => 64,
            MirElementary::LInt
            | MirElementary::ULInt
            | MirElementary::LWord
            | MirElementary::LReal
            | MirElementary::LTime
            | MirElementary::LDate
            | MirElementary::LTod
            | MirElementary::LDateTime => 64,
        }
    }

    /// Whether this type maps to a 64-bit WASM value.
    pub fn is_64bit(self) -> bool {
        self.size_bytes() == 8
    }

    /// Whether this type is an integer or a bit string, whose value is its
    /// bits: the types shifts and masks apply to.
    pub fn is_integer(self) -> bool {
        matches!(
            self,
            MirElementary::SInt
                | MirElementary::Int
                | MirElementary::DInt
                | MirElementary::LInt
                | MirElementary::USInt
                | MirElementary::UInt
                | MirElementary::UDInt
                | MirElementary::ULInt
                | MirElementary::Byte
                | MirElementary::Word
                | MirElementary::DWord
                | MirElementary::LWord
        )
    }

    /// Whether this type is a floating-point type.
    pub fn is_float(self) -> bool {
        matches!(self, MirElementary::Real | MirElementary::LReal)
    }

    /// Whether this type is a signed integer type.
    pub fn is_signed(self) -> bool {
        matches!(
            self,
            MirElementary::SInt | MirElementary::Int | MirElementary::DInt | MirElementary::LInt
            // Every date/time encoding is a signed integer (pre-epoch values are
            // representable), so their comparisons are signed.
            | MirElementary::Time
            | MirElementary::LTime
            | MirElementary::Date
            | MirElementary::LDate
            | MirElementary::Tod
            | MirElementary::LTod
            | MirElementary::DateAndTime
            | MirElementary::LDateTime
        )
    }
}

impl MirStructField {
    /// A member the compiler adds, with no name in the source: an FB's
    /// STRING `VAR_IN_OUT` capacity. It is laid out, but not a symbol.
    pub fn is_hidden(&self, db: &dyn db::WorkspaceDataBase) -> bool {
        self.name(db).text(db).contains('$')
    }

    /// The member's name, as names are matched: case folded.
    pub fn name(&self, db: &dyn db::WorkspaceDataBase) -> Ident {
        self.name_with_case.folded(db)
    }
}
