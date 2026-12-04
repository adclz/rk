// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;
use hir::{
    hir_def::{
        expressions::spec::{Array, ElementarySpec, Struct, SubRange},
        interned::identifier::Ident,
        pous::{class::Class, function_block::FunctionBlock},
    },
    hir_ty::{infer::Infer, ty::Type},
};

use compact_str::CompactString;
use std::cell::RefCell;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::types::{
    MirArrayType, MirElementary, MirEnumType, MirStructField, MirStructType, MirSubrangeType,
    MirType,
};

#[derive(Debug, thiserror::Error)]
pub enum LowerTypeError {
    #[error("Unsupported type: {0}")]
    UnsupportedType(String),

    #[error("Type could not be resolved (Type::Never encountered)")]
    UnresolvedType,

    /// Two functions lowered to one symbol, so calls to one would reach the
    /// other. `naming` is meant to make this impossible.
    #[error("two functions lower to the symbol `{0}`")]
    DuplicateSymbol(String),

    /// A function the emitted calls reach again, with no frame: HIR's call
    /// graph missed one of the calls, and the function's storage would be
    /// shared between them.
    #[error("`{0}` can call itself again but has no frame")]
    UnframedRecursion(String),

    /// The module's memory passes the last address it has: its globals,
    /// instances and static locals as laid out, and its strings. No fault of
    /// the compiler's: the program asks for more than a module addresses,
    /// and a build says so instead of emitting a module that wraps.
    #[error(
        "the module's memory takes {size} bytes, most of it {largest}: a module addresses at most 4 GiB"
    )]
    MemoryTooLarge { size: u64, largest: String },

    /// An instance's or a named type's layout reached back to itself. Only a
    /// VAR_IN_OUT member or a `REF_TO` closes such a cycle, a by-value one
    /// being E1302, and the nearest one catches this: it holds an address
    /// whose pointee is typed where it is dereferenced, and named for the
    /// debug tables.
    #[error("the layout of '{0}' contains itself")]
    InstanceCycle(String),

    /// An error carrying the source location it originated at, attached by
    /// [`LowerTypeError::with_location`].
    #[error("{inner}")]
    Located {
        inner: Box<LowerTypeError>,
        file: auto_lsp::default::db::file::File,
        span: auto_lsp::tree_sitter::Range,
    },
}

impl LowerTypeError {
    /// Attach a source location, keeping the innermost one already present.
    pub fn with_location(
        self,
        file: auto_lsp::default::db::file::File,
        span: auto_lsp::tree_sitter::Range,
    ) -> Self {
        match self {
            // already located by a deeper frame — keep the precise one
            located @ LowerTypeError::Located { .. } => located,
            inner => LowerTypeError::Located {
                inner: Box::new(inner),
                file,
                span,
            },
        }
    }

    /// The source location, if one was attached.
    pub fn location(
        &self,
    ) -> Option<(
        auto_lsp::default::db::file::File,
        auto_lsp::tree_sitter::Range,
    )> {
        match self {
            LowerTypeError::Located { file, span, .. } => Some((*file, *span)),
            _ => None,
        }
    }
}

/// Convert an inferred HIR `Type` to a `MirType`. A `STRING` lowers at
/// the default capacity, since an inferred type carries no declared
/// length; use [`lower_spec`] when a spec is available.
pub fn lower_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    ty: Type<'db>,
) -> Result<MirType, LowerTypeError> {
    // A named value written alone, `Light#Red`, is typed as itself: it is
    // held as its type, a CASE selector included.
    let ty = match ty {
        Type::EnumVariant(dt, _) => Type::DataType(dt),
        ty => ty,
    };
    // Capture a wrapping `TYPE Pt : STRUCT` name before normalize peels it,
    // so the struct carries "Pt" rather than "<anon_struct>". Display-only.
    let type_name = match ty {
        Type::DataType(dt) => Some(dt.name_with_case(db)),
        _ => None,
    };
    // `normalize` resolves a subrange to its base, and the debug type table
    // records the bounds: resolve the subrange first.
    if let Some(sr) = ty.as_subrange(db) {
        return lower_subrange_type(db, sr);
    }
    let ty = ty.normalize(db);

    match ty {
        Type::Elementary(ElementarySpec::String) => Ok(MirType::String {
            capacity: crate::types::DEFAULT_STRING_CAPACITY,
        }),

        Type::Elementary(spec) => {
            let mir_elem = elementary_spec_to_mir(spec)?;
            Ok(MirType::Elementary(mir_elem))
        }

        // An opaque address: what it points at is typed where it is
        // dereferenced, by HIR's deref adjustment (`pointee_of`). A pointer
        // to a struct or an array would read as a by-reference parameter,
        // which a REF_TO is not. Its target rides along for the debug
        // tables, where lowering does not look.
        Type::RefTo(target) => {
            let pointer = || {
                Ok(MirType::Pointer(Box::new(MirType::RefTarget(ref_target(
                    db, target,
                )))))
            };
            // `TYPE P : REF_TO P`: only the name stops it.
            match type_name {
                Some(name) => {
                    lowered_once(db, salsa::plumbing::AsId::as_id(&target), name, pointer)
                }
                None => pointer(),
            }
        }

        Type::Struct(s) => lower_struct_type_named(db, s, type_name),

        // `TYPE A : ARRAY[0..1] OF REF_TO A`: only the name stops it, an
        // array having no STRUCT's or instance's identity to come back to.
        Type::Array(arr) => match type_name {
            Some(name) => lowered_once(db, salsa::plumbing::AsId::as_id(&arr), name, || {
                lower_array_type(db, arr)
            }),
            None => lower_array_type(db, arr),
        },

        Type::Enum(e) => lower_enum_type_named(db, e, type_name),

        Type::SubRange(sr) => lower_subrange_type(db, sr),

        Type::FunctionBlock(fb) => lower_fb_type(db, fb),

        Type::Class(class) => lower_class_type(db, class),

        Type::Void => Ok(MirType::Void),

        Type::Never => Err(LowerTypeError::UnresolvedType),

        _ => Err(LowerTypeError::UnsupportedType(format!("{:?}", ty))),
    }
}

/// Convert an `ElementarySpec` to `MirElementary`; an error for ANY_*.
pub fn elementary_spec_to_mir(spec: ElementarySpec) -> Result<MirElementary, LowerTypeError> {
    Ok(match spec {
        ElementarySpec::Bool => MirElementary::Bool,
        ElementarySpec::SInt => MirElementary::SInt,
        ElementarySpec::Int => MirElementary::Int,
        ElementarySpec::DInt => MirElementary::DInt,
        ElementarySpec::LInt => MirElementary::LInt,
        ElementarySpec::USInt => MirElementary::USInt,
        ElementarySpec::UInt => MirElementary::UInt,
        ElementarySpec::UDInt => MirElementary::UDInt,
        ElementarySpec::ULInt => MirElementary::ULInt,
        ElementarySpec::Byte => MirElementary::Byte,
        ElementarySpec::Word => MirElementary::Word,
        ElementarySpec::DWord => MirElementary::DWord,
        ElementarySpec::LWord => MirElementary::LWord,
        ElementarySpec::Real => MirElementary::Real,
        ElementarySpec::LReal => MirElementary::LReal,
        ElementarySpec::Char => MirElementary::Char,
        ElementarySpec::Time => MirElementary::Time,
        ElementarySpec::LTime => MirElementary::LTime,
        ElementarySpec::Date => MirElementary::Date,
        ElementarySpec::LDate => MirElementary::LDate,
        ElementarySpec::Tod => MirElementary::Tod,
        ElementarySpec::LTod => MirElementary::LTod,
        ElementarySpec::DateAndTime => MirElementary::DateAndTime,
        ElementarySpec::LDateTime => MirElementary::LDateTime,
        // STRING is memory-resident: a STRING used where a scalar is expected
        // (comparison routes to `str.byte_cmp` before asking).
        ElementarySpec::String => {
            return Err(LowerTypeError::UnsupportedType(
                "STRING has no scalar MIR representation (used where a scalar \
                 elementary is expected)"
                    .to_string(),
            ));
        }
    })
}

/// Lower a DECLARATION to its MIR type: a variable, a struct element, an
/// array's element type, a global. Prefer it over [`lower_type`], which
/// takes an inferred `Type` and cannot know a declared `STRING[n]` length:
/// `Type::normalize` collapses `STRING[n]` and plain `STRING`, since the
/// length is a layout fact, not part of type identity.
pub(crate) fn lower_spec<'db>(
    db: &'db dyn WorkspaceDataBase,
    spec: hir::hir_def::expressions::spec::Spec<'db>,
) -> Result<MirType, LowerTypeError> {
    Ok(apply_sized_string(
        db,
        spec,
        lower_type(db, spec.infer(db))?,
    ))
}

fn apply_sized_string<'db>(
    db: &'db dyn WorkspaceDataBase,
    spec: hir::hir_def::expressions::spec::Spec<'db>,
    mir: MirType,
) -> MirType {
    if !matches!(mir, MirType::String { .. }) {
        return mir;
    }
    match hir::hir_ty::infer::normalize::declared_string_capacity(db, spec) {
        Some(capacity) => MirType::String { capacity },
        None => mir,
    }
}

/// What a `REF_TO target` points at. A type that references itself comes
/// back to the name or the instance being lowered, which is named instead of
/// lowered again.
fn ref_target<'db>(
    db: &'db dyn WorkspaceDataBase,
    target: hir::hir_def::expressions::spec::Spec<'db>,
) -> crate::types::MirRefTarget {
    use crate::types::MirRefTarget;
    match lower_spec(db, target) {
        Ok(ty) => MirRefTarget::Type(Box::new(ty)),
        Err(LowerTypeError::InstanceCycle(name)) => {
            MirRefTarget::Enclosing(Ident::new(db, CompactString::from(name)))
        }
        Err(_) => MirRefTarget::Unknown,
    }
}

/// Lower a struct type, optionally with an explicit name
/// (used when the name comes from a wrapping DataType or variable).
pub fn lower_struct_type_named<'db>(
    db: &'db dyn WorkspaceDataBase,
    struct_type: Struct<'db>,
    name: Option<Ident>,
) -> Result<MirType, LowerTypeError> {
    // A named STRUCT reached again while it is being lowered: only a
    // `REF_TO` to itself gets here, a member by value being E1301.
    match name {
        Some(name) => lowered_once(db, salsa::plumbing::AsId::as_id(&struct_type), name, || {
            lower_struct_fields(db, struct_type, name)
        }),
        None => lower_struct_fields(
            db,
            struct_type,
            Ident::new(db, CompactString::from("<anon_struct>")),
        ),
    }
}

/// The STRUCT `struct_type`, as HIR laid it out, named `name`.
fn lower_struct_fields<'db>(
    db: &'db dyn WorkspaceDataBase,
    struct_type: Struct<'db>,
    name: Ident,
) -> Result<MirType, LowerTypeError> {
    let layout = hir::hir_ty::layout::struct_layout(db, struct_type)
        .as_ref()
        .ok_or_else(|| no_layout("a STRUCT"))?;
    let mut fields = Vec::new();
    for (element, offset) in struct_type.elements(db).iter().zip(&layout.offsets) {
        fields.push(MirStructField {
            name_with_case: element.name_with_case(db),
            ty: lower_spec(db, element.spec(db))?,
            offset: narrow(*offset)?,
            by_ref: false,
            constant: false,
            transient: hir::hir_ty::transient::is_transient_type(db, element.spec(db).infer(db)),
            handle: hir::hir_ty::transient::handle_type_name(db, element.spec(db).infer(db))
                .map(Into::into),
            marked: false,
        });
    }

    Ok(MirType::Struct(MirStructType {
        name,
        fields,
        size: narrow(layout.whole.size)?,
        align: layout.whole.align,
    }))
}

/// A size or an offset HIR laid out, in the 32 bits a module addresses:
/// one past them is E0322, which stops a build before lowering.
pub(crate) fn narrow(bytes: u64) -> Result<u32, LowerTypeError> {
    u32::try_from(bytes).map_err(|_| {
        LowerTypeError::UnsupportedType(format!(
            "{bytes} bytes, past what a module addresses, reached lowering"
        ))
    })
}

/// HIR has no layout for it: a type that does not resolve, or contains
/// itself, which the check reported.
fn no_layout(what: &str) -> LowerTypeError {
    LowerTypeError::UnsupportedType(format!("{what} with no layout reached lowering"))
}

fn lower_array_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    array_type: Array<'db>,
) -> Result<MirType, LowerTypeError> {
    let layout = hir::hir_ty::layout::array_layout(db, array_type)
        .as_ref()
        .ok_or_else(|| no_layout("an array"))?;
    Ok(MirType::Array(MirArrayType {
        element_type: Box::new(lower_spec(db, array_type.of_type(db))?),
        dimensions: layout.dimensions.clone(),
        total_elements: narrow(layout.count)?,
        element_size: narrow(layout.element.size)?,
        size: narrow(layout.whole.size)?,
        align: layout.element.align,
    }))
}

/// Each enumerator paired with its declared numeric value: an explicit
/// `(Idle := 10, Run := 20)`, or continuing from the previous value from 0.
/// The single source of enum numbering for both the type and its literals.
pub fn enum_variant_values<'db>(
    db: &'db dyn WorkspaceDataBase,
    enum_type: hir::hir_def::expressions::spec::Enum<'db>,
) -> Result<Vec<(hir::hir_def::expressions::spec::EnumVariant<'db>, i64)>, LowerTypeError> {
    // The ordinals inference evaluated; one that does not fold is E0604.
    hir::hir_ty::infer::const_eval::enum_ordinals(db, enum_type)
        .into_iter()
        .map(|(variant, value)| {
            value.map(|v| (variant, v)).ok_or_else(|| {
                LowerTypeError::UnsupportedType(
                    "enum variant value was not folded to a constant".to_string(),
                )
            })
        })
        .collect()
}

/// The storage lane of an enum: its declared base type, DInt by default.
/// Every consumer derives the lane from this.
pub fn enum_storage<'db>(
    db: &'db dyn WorkspaceDataBase,
    enum_type: hir::hir_def::expressions::spec::Enum<'db>,
) -> Result<MirElementary, LowerTypeError> {
    let Some(spec) = enum_type.typ(db) else {
        return Ok(MirElementary::DInt);
    };
    match spec.infer(db).normalize(db) {
        Type::Elementary(es) => elementary_spec_to_mir(es),
        other => Err(LowerTypeError::UnsupportedType(format!(
            "enum base must be an elementary integer type, got {other:?}"
        ))),
    }
}

pub fn lower_enum_type_named<'db>(
    db: &'db dyn WorkspaceDataBase,
    enum_type: hir::hir_def::expressions::spec::Enum<'db>,
    name: Option<Ident>,
) -> Result<MirType, LowerTypeError> {
    let mut variants = Vec::new();
    for (variant, value) in enum_variant_values(db, enum_type)? {
        variants.push((variant.name.with_case.text(db).clone(), value));
    }

    let enum_name = name.unwrap_or_else(|| Ident::new(db, CompactString::from("<anon_enum>")));

    Ok(MirType::Enum(MirEnumType {
        name: enum_name,
        variants,
        storage: enum_storage(db, enum_type)?,
    }))
}

fn lower_subrange_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    subrange: SubRange<'db>,
) -> Result<MirType, LowerTypeError> {
    let base_type = subrange._type(db).infer(db);
    let base = match base_type.normalize(db) {
        Type::Elementary(spec) => elementary_spec_to_mir(spec)?,
        _ => {
            return Err(LowerTypeError::UnsupportedType(
                "Subrange base must be elementary".to_string(),
            ));
        }
    };

    // The bounds inference folded; a bound that does not fold is E0703 at
    // the declaration.
    let (Some(lower), Some(upper)) = hir::hir_ty::infer::const_eval::subrange_bounds(db, subrange)
    else {
        return Err(LowerTypeError::UnsupportedType(
            "subrange bound was not folded to a constant".to_string(),
        ));
    };

    Ok(MirType::Subrange(MirSubrangeType { base, lower, upper }))
}

/// Lower a FunctionBlock to a `MirType::Struct` named with its
/// namespace-qualified identifier, which nested-FB instance fields
/// resolve against.
/// The hidden member holding the capacity of the buffer an FB's STRING
/// VAR_IN_OUT `name` is bound to, laid out right after its pointer. `$`
/// cannot appear in an identifier, so no member of the source collides.
pub(crate) fn string_capacity_field(db: &dyn WorkspaceDataBase, name: Ident) -> Ident {
    Ident::new(
        db,
        compact_str::CompactString::from(format!("{}$cap", name.text(db))),
    )
}

/// The member holding an edge input's edge, which the block's own code reads
/// under the input's name.
/// The member an async import's instance keeps `part` of its call in,
/// named after its DONE: `DONE$async`, `DONE$result` and `DONE$args`.
pub(crate) fn async_field(
    db: &dyn WorkspaceDataBase,
    name: Ident,
    part: hir::hir_ty::layout::Part,
) -> Ident {
    use hir::hir_ty::layout::Part;
    let suffix = match part {
        Part::AsyncResult => "result",
        Part::AsyncArgs => "args",
        _ => "async",
    };
    Ident::new(
        db,
        CompactString::from(format!("{}${suffix}", name.text(db))),
    )
}

pub(crate) fn edge_field(db: &dyn WorkspaceDataBase, name: Ident) -> Ident {
    Ident::new(db, CompactString::from(format!("{}$edge", name.text(db))))
}

/// The member holding what an edge input's edge is computed against at the
/// next call, as `R_TRIG` and `F_TRIG` keep their `M`.
pub(crate) fn edge_memory_field(db: &dyn WorkspaceDataBase, name: Ident) -> Ident {
    Ident::new(db, CompactString::from(format!("{}$m", name.text(db))))
}

/// Is `field` an edge input's memory ([`edge_memory_field`])?
pub(crate) fn is_edge_memory(db: &dyn WorkspaceDataBase, field: &MirStructField) -> bool {
    field.name(db).text(db).ends_with("$m")
}

/// Is `field` what an async import's instance keeps of its call
/// ([`async_field`] of [`hir::hir_ty::layout::Part::AsyncState`])?
pub(crate) fn is_async_state(db: &dyn WorkspaceDataBase, field: &MirStructField) -> bool {
    field.name(db).text(db).ends_with("$async")
}

pub fn lower_fb_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    fb: FunctionBlock<'db>,
) -> Result<MirType, LowerTypeError> {
    lower_instance_struct(
        db,
        hir::hir_def::pous::pou::Pou::FunctionBlock(fb),
        super::naming::qualified_pou_ident(db, Type::FunctionBlock(fb)),
    )
}

thread_local! {
    /// The instances and the named STRUCTs being lowered on this thread,
    /// and those the pass lowered already.
    static LOWERED: RefCell<Lowered> = RefCell::new(Lowered::default());
}

/// What one pass of lowering knows of the instances and the named STRUCTs
/// it lowers, by their salsa id.
#[derive(Default)]
struct Lowered {
    /// The ones being lowered, innermost last: its id, its name, and the
    /// ids of the ones its lowering reached so far.
    open: Vec<(salsa::Id, Ident, FxHashSet<salsa::Id>)>,
    /// The ones lowered already, each with the ids its lowering reached;
    /// `None` outside a pass. Each is lowered once per pass: lowered again
    /// under each instance holding one, a chain of blocks each holding the
    /// next cost the square of its length.
    done: Option<FxHashMap<salsa::Id, (MirType, FxHashSet<salsa::Id>)>>,
}

/// One pass of lowering, for as long as this lives: the instances it
/// lowers are kept for its next use of them.
pub(crate) struct LoweringPass;

impl LoweringPass {
    pub(crate) fn begin() -> Self {
        LOWERED.with(|lowered| lowered.borrow_mut().done = Some(FxHashMap::default()));
        LoweringPass
    }
}

impl Drop for LoweringPass {
    fn drop(&mut self) {
        LOWERED.with(|lowered| lowered.borrow_mut().done = None);
    }
}

/// `name` on the open list for as long as this lives.
struct LayingOut;

impl LayingOut {
    /// Refused when `id` is being laid out already: its layout reached
    /// back to itself, which the one that reached it notes.
    fn enter(
        db: &dyn WorkspaceDataBase,
        id: salsa::Id,
        name: Ident,
    ) -> Result<Self, LowerTypeError> {
        LOWERED.with(|lowered| {
            let mut lowered = lowered.borrow_mut();
            if lowered.open.iter().any(|(open, _, _)| *open == id) {
                if let Some((_, _, reached)) = lowered.open.last_mut() {
                    reached.insert(id);
                }
                return Err(LowerTypeError::InstanceCycle(name.text(db).to_string()));
            }
            lowered.open.push((id, name, FxHashSet::default()));
            Ok(LayingOut)
        })
    }
}

impl Drop for LayingOut {
    fn drop(&mut self) {
        LOWERED.with(|lowered| {
            let mut lowered = lowered.borrow_mut();
            let (id, _, reached) = lowered.open.pop().expect("the one entered");
            // What it reached, its holder reached.
            if let Some((_, _, holder)) = lowered.open.last_mut() {
                holder.insert(id);
                holder.extend(reached);
            }
        });
    }
}

/// The type of the instance or the named type `id`, lowered by `lower` once
/// per pass. The pass's copy serves again only when nothing its
/// lowering reached is being lowered now: a `REF_TO` back to one of those
/// is named instead of lowered, so the type then differs.
fn lowered_once(
    db: &dyn WorkspaceDataBase,
    id: salsa::Id,
    name: Ident,
    lower: impl FnOnce() -> Result<MirType, LowerTypeError>,
) -> Result<MirType, LowerTypeError> {
    let kept = LOWERED.with(|lowered| {
        let lowered = lowered.borrow();
        let (ty, reached) = lowered.done.as_ref()?.get(&id)?;
        let under_one_reached = lowered
            .open
            .iter()
            .any(|(open, _, _)| reached.contains(open));
        (!under_one_reached).then(|| (ty.clone(), reached.clone()))
    });
    if let Some((ty, reached)) = kept {
        LOWERED.with(|lowered| {
            if let Some((_, _, holder)) = lowered.borrow_mut().open.last_mut() {
                holder.insert(id);
                holder.extend(reached);
            }
        });
        return Ok(ty);
    }
    let laying_out = LayingOut::enter(db, id, name)?;
    let ty = lower()?;
    // Kept when lowered under none of what it reached: the type is the one
    // a pass lowering it on its own would build.
    LOWERED.with(|lowered| {
        let lowered_ref = lowered.borrow();
        let (_, _, reached) = lowered_ref.open.last().expect("the one entered");
        let holders = &lowered_ref.open[..lowered_ref.open.len() - 1];
        let keep = !holders
            .iter()
            .any(|(holder, _, _)| reached.contains(holder));
        let reached = keep.then(|| reached.clone());
        drop(lowered_ref);
        if let (Some(reached), Some(done)) = (reached, lowered.borrow_mut().done.as_mut()) {
            done.insert(id, (ty.clone(), reached));
        }
    });
    drop(laying_out);
    Ok(ty)
}

/// An FB/CLASS instance as HIR laid it out ([`instance_layout`]): its
/// bases' members first, so a derived instance is laid out as its base where
/// they overlap.
///
/// [`instance_layout`]: hir::hir_ty::layout::instance_layout
fn lower_instance_struct<'db>(
    db: &'db dyn WorkspaceDataBase,
    pou: hir::hir_def::pous::pou::Pou<'db>,
    name: Ident,
) -> Result<MirType, LowerTypeError> {
    // Two FBs holding each other through VAR_IN_OUT members, or through a
    // `REF_TO`, come back here while the first is still being laid out.
    lowered_once(db, salsa::plumbing::AsId::as_id(&pou), name, || {
        let layout = hir::hir_ty::layout::instance_layout(db, pou)
            .as_ref()
            .ok_or_else(|| no_layout("an instance"))?;
        instance_struct(db, name, layout)
    })
}

/// The VAR_EXTERNALs of a FUNCTION_BLOCK's or a CLASS's instance, a base's
/// first: a base's body and METHODs run on the instance too, so its
/// VAR_EXTERNALs are names the instance reads, as its members are.
pub(crate) fn instance_externals<'db>(
    db: &'db dyn WorkspaceDataBase,
    pou: hir::hir_def::pous::pou::Pou<'db>,
) -> Vec<crate::types::MirExternal> {
    let declared = hir::hir_ty::oop::ancestry(db, pou)
        .chain
        .iter()
        .rev()
        .flat_map(|owner| {
            let vars: &[hir::hir_def::pous::variable::VariableDecl<'db>] = match owner {
                hir::hir_def::pous::pou::Pou::FunctionBlock(fb) => fb.variables(db),
                hir::hir_def::pous::pou::Pou::Class(class) => class.variables(db),
                _ => &[],
            };
            vars.iter().copied()
        })
        .collect::<Vec<_>>();
    externals(db, &declared)
}

/// The VAR_EXTERNALs among `variables`, each with the global it stands
/// for, once each: a derived block may declare its base's again.
pub(crate) fn externals<'db>(
    db: &'db dyn WorkspaceDataBase,
    variables: &[hir::hir_def::pous::variable::VariableDecl<'db>],
) -> Vec<crate::types::MirExternal> {
    let mut seen = Vec::new();
    let mut externals = Vec::new();
    for var in variables.iter().filter(|var| var.is_external(db)) {
        if seen.contains(&var.name(db)) {
            continue;
        }
        // A name no global answers is an error, which stops a build.
        let Some(global) = hir::hir_ty::index_graphs::external_var_lookup(db, var.name(db)) else {
            continue;
        };
        seen.push(var.name(db));
        externals.push(crate::types::MirExternal {
            name_with_case: var.name_with_case(db),
            global: super::lower_module::global_key(db, global),
        });
    }
    externals
}

/// The struct of an instance HIR laid out: each part named and typed as the
/// code reads it.
fn instance_struct<'db>(
    db: &'db dyn WorkspaceDataBase,
    name: Ident,
    layout: &hir::hir_ty::layout::InstanceLayout<'db>,
) -> Result<MirType, LowerTypeError> {
    use hir::hir_ty::layout::Part;
    let mut fields = Vec::new();
    for field in &layout.fields {
        let var = field.var;
        let var_name = var.name_with_case(db);
        let (name_with_case, ty, by_ref) = match field.part {
            Part::Value => (var_name, lower_spec(db, var.spec(db))?, false),
            // The address of the caller's l-value, which the body auto-derefs
            // and the call site writes once, or of a channel `__init` writes
            // from VAR_CONFIG. An `ARRAY[*]` points at the array each copy of
            // the body is specialized for, and a block two VAR_IN_OUTs hold
            // through each other at what is typed where it is dereferenced,
            // and named for the debug tables. Those are told the rank and
            // the element of the `ARRAY[*]`, all the declaration says.
            Part::Address => {
                let pointee = match var.conformand(db) {
                    Some(conformand) => match conformand.of_type(db).map(|of| lower_spec(db, of)) {
                        Some(Ok(element)) => {
                            MirType::RefTarget(crate::types::MirRefTarget::Conformand {
                                rank: conformand.rank(db) as u32,
                                element: Box::new(element),
                            })
                        }
                        // An element lowering has no type for, an
                        // instance of the block being laid out: the tables
                        // are left the address alone.
                        _ => MirType::Void,
                    },
                    None => match lower_spec(db, var.spec(db)) {
                        Err(LowerTypeError::InstanceCycle(name)) => {
                            MirType::RefTarget(crate::types::MirRefTarget::Enclosing(Ident::new(
                                db,
                                CompactString::from(name),
                            )))
                        }
                        other => other?,
                    },
                };
                (var_name, MirType::Pointer(Box::new(pointee)), true)
            }
            Part::Capacity => (
                string_capacity_field(db, var_name),
                MirType::Elementary(MirElementary::UDInt),
                false,
            ),
            Part::Edge => (
                edge_field(db, var_name),
                MirType::Elementary(MirElementary::Bool),
                false,
            ),
            Part::EdgeMemory => (
                edge_memory_field(db, var_name),
                MirType::Elementary(MirElementary::Bool),
                false,
            ),
            // An async import's own parts: words, read and written by the
            // body codegen emits.
            Part::AsyncState | Part::AsyncResult | Part::AsyncArgs => {
                let words = (field.layout.size / 4) as u32;
                (
                    async_field(db, var_name, field.part),
                    MirType::Array(crate::types::MirArrayType {
                        element_type: Box::new(MirType::Elementary(MirElementary::DWord)),
                        dimensions: vec![(0, i64::from(words) - 1)],
                        total_elements: words,
                        element_size: 4,
                        size: words * 4,
                        align: field.layout.align,
                    }),
                    false,
                )
            }
        };
        fields.push(MirStructField {
            name_with_case,
            ty,
            offset: narrow(field.offset)?,
            by_ref,
            constant: field.part == Part::Value
                && var.qualifier(db).contains(hir::Qualifier::CONSTANT),
            transient: field.part == Part::Value && hir::hir_ty::transient::is_transient(db, var),
            handle: match field.part {
                Part::Value => hir::hir_ty::transient::handle_type_name(db, var.spec(db).infer(db))
                    .map(Into::into),
                _ => None,
            },
            marked: field.part == Part::Value
                && var.qualifier(db).contains(hir::Qualifier::TRANSIENT),
        });
    }
    Ok(MirType::Struct(MirStructType {
        name,
        fields,
        size: narrow(layout.whole.size)?,
        align: layout.whole.align,
    }))
}

pub fn lower_program_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    program: hir::hir_def::program::ProgramDecl<'db>,
) -> Result<MirType, LowerTypeError> {
    let layout = hir::hir_ty::layout::program_layout(db, program)
        .as_ref()
        .ok_or_else(|| no_layout("a PROGRAM"))?;
    instance_struct(db, program.name_with_case(db), layout)
}

/// Lower a Class type to MirType::Struct.
pub fn lower_class_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    class: Class<'db>,
) -> Result<MirType, LowerTypeError> {
    lower_instance_struct(
        db,
        hir::hir_def::pous::pou::Pou::Class(class),
        super::naming::qualified_pou_ident(db, Type::Class(class)),
    )
}
