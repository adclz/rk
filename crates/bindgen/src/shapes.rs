// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The ST shape of a WIT value: the variables a parameter becomes, and what
//! a result comes back as. A scalar is one variable of its type; a tuple
//! passed in is one variable per item, as the canonical ABI flattens it; a
//! tuple, an option or a result that comes back is one output per value,
//! which rk lays out as the canonical ABI lays out the value. A value ST
//! has a STRUCT for ([`crate::types`]), and what no record of outputs is
//! laid out as, a variant or a result with a value and an error, is read
//! by the generated code itself ([`crate::lift`]), and packed by it when it
//! is passed in ([`crate::lower`]). Anything else is not generated yet, and
//! says why.

use wit_parser::{Handle, Resolve, Type, TypeDefKind, TypeId, TypeOwner};

use crate::names::{self, Scope};

/// The longest STRING a generated declaration takes, in bytes: a path as
/// long as Linux allows, and what `Std.Console` writes at once.
pub const STRING_LIMIT: u32 = 4096;

/// The most bytes a generated stream read takes at once into an ARRAY OF
/// BYTE: a whole message of most protocols a PLC speaks over TCP. A longer
/// one comes over several calls. A read or a write through a STRING moves
/// [`STRING_LIMIT`] at most, as long as any STRING a generated declaration
/// takes.
pub const BYTES_AT_ONCE: u32 = 8192;

/// The most handles a generated stream read takes at once: what a
/// listener's connections need, which come one by one.
pub const HANDLES_AT_ONCE: u32 = 16;

/// A variable of a generated POU.
#[derive(Debug, Clone)]
pub struct Var {
    pub name: String,
    pub ty: String,
    /// How many values the canonical ABI flattens it into.
    pub flat: usize,
    /// The value it starts with, for an input a call may leave out: what
    /// is only passed with its case.
    pub start: Option<&'static str>,
    /// Declared `{transient}`: the value belongs to the instance of the
    /// component that made it, a handle or what a block knows of one, which
    /// a new instance starts over.
    pub transient: bool,
}

/// What a function gives back.
pub enum Shape {
    /// Nothing.
    Nothing,
    /// One scalar, the FUNCTION's own value.
    Return(String),
    /// Outputs, one per value: a tuple's items, or a flag and what it
    /// decides.
    Outputs(Vec<Var>),
}

/// The ST name of the type `id` defines, from anywhere in the generated
/// code: under `Wasi`, its package and its interface.
pub fn qualified(resolve: &Resolve, id: TypeId) -> String {
    let ty = &resolve.types[id];
    let name = names::upper(ty.name.as_deref().unwrap_or("anonymous"));
    match ty.owner {
        TypeOwner::Interface(interface) => {
            let interface = &resolve.interfaces[interface];
            let package = interface
                .package
                .map(|package| &resolve.packages[package].name);
            match (package, interface.name.as_deref()) {
                (Some(package), Some(interface)) => format!(
                    "{}.{}.{}.{name}",
                    names::namespace(&package.namespace),
                    names::namespace(&package.name),
                    names::namespace(interface)
                ),
                _ => name,
            }
        }
        _ => name,
    }
}

/// The type `ty` stands for, through the aliases a `use` makes, and the
/// alias's own definition otherwise: the alias the generated code names.
pub fn through_uses(resolve: &Resolve, ty: Type) -> Type {
    let mut ty = ty;
    while let Type::Id(id) = ty {
        let def = &resolve.types[id];
        match def.kind {
            TypeDefKind::Type(Type::Id(other)) if def.owner != resolve.types[other].owner => {
                ty = Type::Id(other);
            }
            _ => break,
        }
    }
    ty
}

/// The type `ty` names through every alias: a primitive, or a definition
/// that is no alias.
pub fn resolved(resolve: &Resolve, ty: Type) -> Type {
    let mut ty = ty;
    while let Type::Id(id) = ty {
        match resolve.types[id].kind {
            TypeDefKind::Type(inner) => ty = inner,
            _ => break,
        }
    }
    ty
}

/// The definition `ty` names, through every alias.
pub fn definition(resolve: &Resolve, ty: Type) -> Option<&TypeDefKind> {
    let mut ty = ty;
    loop {
        let Type::Id(id) = ty else { return None };
        match &resolve.types[id].kind {
            TypeDefKind::Type(inner) => ty = *inner,
            kind => return Some(kind),
        }
    }
}

/// The ST name of the type `id` defines, as code in `here` names it: by
/// its own name in its interface, and from the root anywhere else.
pub fn type_name(resolve: &Resolve, id: TypeId, here: Option<TypeOwner>) -> String {
    let def = &resolve.types[id];
    match here == Some(def.owner) {
        true => names::upper(def.name.as_deref().unwrap_or("anonymous")),
        false => qualified(resolve, id),
    }
}

/// Whether `variant` has a case that holds a value: one that has none is a
/// list of names, as an enum is.
pub fn carries(variant: &wit_parser::Variant) -> bool {
    variant.cases.iter().any(|case| case.ty.is_some())
}

/// The bit string flags are named values of, and its size in bytes: a
/// BYTE up to 8 flags, a WORD up to 16, a DWORD up to 32, as the canonical
/// ABI holds them. `None` for flags it holds otherwise, none or more.
pub fn flags_base(flags: &wit_parser::Flags) -> Option<(&'static str, usize)> {
    match flags.flags.len() {
        0 => None,
        1..=8 => Some(("BYTE", 1)),
        9..=16 => Some(("WORD", 2)),
        17..=32 => Some(("DWORD", 4)),
        _ => None,
    }
}

/// What `ty` is, in words, when it has no scalar ST type.
pub fn what(resolve: &Resolve, ty: Type) -> &'static str {
    match resolved(resolve, ty) {
        Type::Char => "a char",
        Type::String => "a string",
        Type::ErrorContext => "an error context",
        Type::Id(_) => match definition(resolve, ty) {
            Some(TypeDefKind::Record(_)) => "a record",
            Some(TypeDefKind::Tuple(_)) => "a tuple",
            Some(TypeDefKind::Option(_)) => "an option",
            Some(TypeDefKind::Result(_)) => "a result",
            Some(TypeDefKind::Variant(_)) => "a variant",
            Some(TypeDefKind::Flags(_)) => "flags",
            Some(TypeDefKind::List(_)) => "a list",
            Some(TypeDefKind::Map(..)) => "a map",
            Some(TypeDefKind::FixedLengthList(..)) => "a fixed-length list",
            _ => "a type rk does not know",
        },
        _ => "a scalar",
    }
}

/// The ST type of a scalar `ty`: a number or a BOOL, an enum, flags, a
/// variant none of whose cases holds a value, an alias of one, a handle,
/// which its resource's type names, a UDINT, or a stream's or a future's
/// reading end, of the TYPE its interface names it with. `None` for
/// anything else.
pub fn scalar(resolve: &Resolve, ty: Type, here: Option<TypeOwner>) -> Option<String> {
    let ty = through_uses(resolve, ty);
    let elementary = match ty {
        Type::Bool => "BOOL",
        Type::U8 => "USINT",
        Type::U16 => "UINT",
        Type::U32 => "UDINT",
        Type::U64 => "ULINT",
        Type::S8 => "SINT",
        Type::S16 => "INT",
        Type::S32 => "DINT",
        Type::S64 => "LINT",
        Type::F32 => "REAL",
        Type::F64 => "LREAL",
        Type::Char | Type::String | Type::ErrorContext => return None,
        Type::Id(id) => {
            let def = &resolve.types[id];
            let named = |resolve: &Resolve| type_name(resolve, id, here);
            return match &def.kind {
                TypeDefKind::Enum(_) => Some(named(resolve)),
                TypeDefKind::Flags(flags) => flags_base(flags).map(|_| named(resolve)),
                TypeDefKind::Variant(variant) if !carries(variant) => Some(named(resolve)),
                TypeDefKind::Type(inner) if def.name.is_some() => {
                    scalar(resolve, *inner, here).map(|_| named(resolve))
                }
                TypeDefKind::Type(inner) => scalar(resolve, *inner, here),
                // Owned or borrowed, a handle of the resource where it is
                // declared, which a `use` names from elsewhere.
                TypeDefKind::Handle(Handle::Own(resource) | Handle::Borrow(resource)) => {
                    match through_uses(resolve, Type::Id(*resource)) {
                        Type::Id(resource) => Some(type_name(resolve, resource, here)),
                        _ => Some("UDINT".to_string()),
                    }
                }
                TypeDefKind::Resource => Some(named(resolve)),
                // The reading end, which a function takes or gives, of the
                // TYPE the interface names it with (`BYTES_STREAM_READABLE`).
                TypeDefKind::Future(payload) => Some(crate::end_type(
                    resolve,
                    here,
                    crate::Carrier::Future,
                    *payload,
                    false,
                )),
                TypeDefKind::Stream(payload) => Some(crate::end_type(
                    resolve,
                    here,
                    crate::Carrier::Stream,
                    *payload,
                    false,
                )),
                _ => None,
            };
        }
    };
    Some(elementary.to_string())
}

/// The STRING a parameter takes.
fn string() -> String {
    format!("STRING[{STRING_LIMIT}]")
}

/// The variable a parameter `name` of type `ty` is when it is passed as it
/// is: a scalar, or a string. `None` for what holds other values.
pub fn single(
    resolve: &Resolve,
    name: &str,
    ty: Type,
    here: Option<TypeOwner>,
    scope: &Scope,
) -> Option<Var> {
    let (st, flat) = match resolved(resolve, ty) {
        Type::String => (string(), 2),
        _ => (scalar(resolve, ty, here)?, 1),
    };
    Some(Var {
        name: scope.variable(name),
        ty: st,
        flat,
        start: None,
        transient: false,
    })
}

/// What a function returns, `ty`, as ST gives it back: a FUNCTION's own
/// value for a scalar, or outputs. A block has no value of its own:
/// `in_block` gives a scalar back as the output `value`. `Err` says what it
/// is that cannot come back.
pub fn result(
    resolve: &Resolve,
    ty: Option<Type>,
    in_block: bool,
    here: Option<TypeOwner>,
    scope: &Scope,
) -> Result<Shape, &'static str> {
    let Some(ty) = ty else {
        return Ok(Shape::Nothing);
    };
    let out = |name: &str, ty: Type| -> Result<Var, &'static str> {
        scalar(resolve, ty, here)
            .map(|st| Var {
                name: scope.variable(name),
                ty: st,
                flat: 1,
                start: None,
                transient: false,
            })
            .ok_or_else(|| what(resolve, ty))
    };
    if let Some(st) = scalar(resolve, ty, here) {
        return Ok(match in_block {
            true => Shape::Outputs(vec![Var {
                name: scope.variable("value"),
                ty: st,
                flat: 1,
                start: None,
                transient: false,
            }]),
            false => Shape::Return(st),
        });
    }
    let flag = |name: &str| Var {
        name: scope.variable(name),
        ty: "BOOL".to_string(),
        flat: 1,
        start: None,
        transient: false,
    };
    // A value of a STRUCT comes back whole, read by the generated code
    // ([`crate::lift`]).
    if crate::types::structured(resolve, ty).is_some() {
        return Err(what(resolve, ty));
    }
    let outputs = match definition(resolve, ty) {
        Some(TypeDefKind::Tuple(tuple)) => tuple
            .types
            .iter()
            .enumerate()
            .map(|(at, ty)| out(&format!("item{at}"), *ty))
            .collect::<Result<Vec<_>, _>>()?,
        Some(TypeDefKind::Option(inner)) => vec![flag("is-some"), out("value", *inner)?],
        // An ok value and an error share their place in memory, which two
        // outputs cannot.
        Some(TypeDefKind::Result(result)) => match (result.ok, result.err) {
            (None, None) => vec![flag("failed")],
            (Some(ok), None) => vec![flag("failed"), out("value", ok)?],
            (None, Some(err)) => vec![flag("failed"), out("error", err)?],
            (Some(_), Some(_)) => return Err("a result with a value and an error"),
        },
        _ => return Err(what(resolve, ty)),
    };
    Ok(Shape::Outputs(outputs))
}
