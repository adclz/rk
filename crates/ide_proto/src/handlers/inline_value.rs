// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Inline values: where an editor shows what a variable holds, and what it
//! reads the value by.
//!
//! The server never sees a runtime value. It answers with the RANGES that
//! name a value and the name or the expression to read it by; a debugger
//! supplies the value for the frame it is stopped in, an editor watching a
//! running program for the instance it shows. A name alone is a lookup,
//! which a client matches with the variables of the stopped frame by name.
//! A chain is an expression, which a debugger evaluates in the stopped
//! frame: a client never splits a lookup's name on dots. A chain is covered
//! whole, `heater.out`, `buf[3]`, `p^.x`, each step spelled as declared, as
//! the debug information spells its paths: a member's, and a global's the
//! PROGRAM or the block reads, through a VAR_EXTERNAL or by its name alone,
//! is the instance's path, a `.` and the text, the instance's path standing
//! for a leading `THIS.`, since the debug information reads a name an
//! instance has no member of as its code does; a FUNCTION's or a METHOD's
//! own VAR_EXTERNAL is the global's, the text alone. An address the code
//! writes, `%IX0.1`, is an expression too, spelled as the located map
//! spells it, which is its path (docs/language-server.md).

use std::ops::ControlFlow;

use auto_lsp::{
    default::db::file::File,
    lsp_types::{
        InlineValue, InlineValueEvaluatableExpression, InlineValueParams,
        InlineValueVariableLookup, Range,
    },
};
use db::WorkspaceDataBase;
use hir::{
    HasName, HirNodeInfo,
    hir_def::{
        expressions::{
            expression::{
                BeginPathExpr, ExprKind, PathExpr, PathExprKind, PrimaryExpr, RefValue,
                VariableAccessKind,
            },
            invocation::InvocationKind,
        },
        hir_node::HirNode,
        pous::{
            pou::Pou,
            variable::{DirectVariable, LocatedAddress},
        },
        semantic_index::semantic_index,
    },
    hir_ty::{
        body::{Adjust, IndexedType, ScopeInference},
        infer::{Infer, const_eval::array_dimensions},
        oop::MethodRef,
        ty::Type,
    },
};

use crate::walk::{WalkHir, path_end, position_to_offset};

/// Whether `inner` sits within `outer`, by line.
fn within(outer: &Range, inner: &Range) -> bool {
    inner.start.line >= outer.start.line && inner.start.line <= outer.end.line
}

/// The range of the bytes `start..end`, in the client's encoding.
fn range_of(db: &dyn WorkspaceDataBase, file: File, start: usize, end: usize) -> Option<Range> {
    let bytes = auto_lsp::tree_sitter::Range {
        start_byte: start,
        end_byte: end,
        start_point: Default::default(),
        end_point: Default::default(),
    };
    hir::denormalize(db, file, &bytes)
}

/// Whether a value of `ty` is one value an editor can show beside its name:
/// a number, a text, an enumeration's value, a reference. An instance, a
/// STRUCT and an array are many, which their parts show.
fn holds_one_value<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> bool {
    matches!(
        ty.normalize(db),
        Type::Elementary(_) | Type::RefTo(_) | Type::Enum(_) | Type::Interface(_)
    )
}

/// A name alone at `range`, which a client looks up among the variables of
/// the stopped frame.
fn lookup(range: Range, name: String) -> InlineValue {
    InlineValue::VariableLookup(InlineValueVariableLookup {
        range,
        variable_name: Some(name),
        // IEC folds case, so `Motor` and `motor` are one name. The flag
        // exists for exactly this.
        case_sensitive_lookup: false,
    })
}

/// A chain or an address at `range`, which a client evaluates: it matches
/// a lookup's name with the frame's variables and never splits it, so
/// `p.x` looked up found nothing.
fn expression(range: Range, text: String) -> InlineValue {
    InlineValue::EvaluatableExpression(InlineValueEvaluatableExpression {
        range,
        expression: Some(text),
    })
}

pub fn inline_values(
    db: &dyn WorkspaceDataBase,
    file: File,
    params: &InlineValueParams,
) -> Vec<InlineValue> {
    let stopped = params.context.stopped_location.end;
    let Some(stop) = position_to_offset(db, file, stopped) else {
        return Vec::new();
    };
    let source = &file.document(db).texter.text;

    // The code the stop is in: the innermost POU or METHOD that holds it.
    // Another's names are not the stopped frame's: looked up there, one of
    // them found a variable of the frame's own and showed its value. A
    // METHOD is a frame of its own, so a block's code leaves its METHODs out.
    let mut code: Option<(usize, usize)> = None;
    let mut methods: Vec<(usize, usize)> = Vec::new();
    // Each value, by the byte its range starts at.
    let mut found: Vec<(usize, InlineValue)> = Vec::new();

    let _ = semantic_index(db, file).walk_hir(db, &mut |node| {
        match &node {
            HirNode::PouDecl(Pou::Function(_) | Pou::FunctionBlock(_) | Pou::Class(_))
            | HirNode::Program(_)
            | HirNode::MethodRef(MethodRef::Declared(_)) => {
                let span = node.get_span(db);
                let bytes = (span.start_byte, span.end_byte);
                if matches!(node, HirNode::MethodRef(_)) {
                    methods.push(bytes);
                }
                let holds = span.start_byte <= stop && stop <= span.end_byte;
                let inner = code.is_none_or(|(start, end)| bytes.1 - bytes.0 < end - start);
                if holds && inner {
                    code = Some(bytes);
                }
            }
            // The VAR line, so the value is visible beside the declaration.
            HirNode::VariableDecl(var) => {
                let name = var.get_name_span(db);
                if holds_one_value(db, var.spec(db).infer(db))
                    && let Some(range) = hir::denormalize(db, file, &name)
                {
                    let text = var.get_name_with_case(db).text(db).to_string();
                    found.push((name.start_byte, lookup(range, text)));
                }
            }
            HirNode::VariableAccess(access) => match access.kind(db) {
                VariableAccessKind::Symbolic(begin) => {
                    found.extend(chain_value(db, file, source, begin));
                }
                VariableAccessKind::Direct(address) => {
                    found.extend(address_value(db, file, address));
                }
            },
            // `REF(x)` names `x`, whose value is the one to see.
            HirNode::Expr(expr) => {
                if let ExprKind::PrimaryExpr(PrimaryExpr::RefValue {
                    value: RefValue::Address(begin),
                }) = expr.expr(db)
                {
                    found.extend(chain_value(db, file, source, *begin));
                }
            }
            _ => {}
        }
        ControlFlow::<()>::Continue(())
    });

    let Some(code) = code else {
        return Vec::new();
    };
    let inside = |(start, end): (usize, usize), at: usize| start <= at && at <= end;
    // The METHODs of the block the stop is in; none when it is in a METHOD.
    let nested: Vec<(usize, usize)> = methods
        .into_iter()
        .filter(|&method| method != code && inside(code, method.0))
        .collect();
    let mut values: Vec<InlineValue> = found
        .into_iter()
        .filter(|(at, value)| {
            let range = range_of_value(value);
            // Only what the client asked about, and only what execution
            // has reached: a value shown below the stopped line is last
            // scan's.
            inside(code, *at)
                && !nested.iter().any(|&method| inside(method, *at))
                && within(&params.range, range)
                && range.start.line <= stopped.line
        })
        .map(|(_, value)| value)
        .collect();
    values.sort_by_key(|value| {
        let range = range_of_value(value);
        (range.start.line, range.start.character)
    });
    values.dedup_by_key(|value| *range_of_value(value));
    values
}

fn range_of_value(value: &InlineValue) -> &Range {
    match value {
        InlineValue::VariableLookup(lookup) => &lookup.range,
        InlineValue::Text(text) => &text.range,
        InlineValue::EvaluatableExpression(expression) => &expression.range,
    }
}

/// What an address the code writes shows, as one inline value by the byte
/// it starts at: an expression spelled as the located map spells the
/// address, upper-cased and with a bit's size letter written in, so `%ix1`
/// is read as `%IX1`. A part of one, `%MW4.%X1`, shows the address. None
/// for an address that names no area (E1417).
fn address_value<'db>(
    db: &'db dyn WorkspaceDataBase,
    file: File,
    address: DirectVariable<'db>,
) -> Option<(usize, InlineValue)> {
    let located = LocatedAddress::of(db, address)?;
    let span = address.get_span(db);
    let range = hir::denormalize(db, file, &span)?;
    Some((span.start_byte, expression(range, located.text.to_string())))
}

/// What a chain of names shows, as one inline value by the byte it starts
/// at.
///
/// None for a chain no path reads: through an index that does not fold
/// (`buf[i]`, whose `i` shows its own value) or that is outside its array,
/// ending on what holds no one value (an instance, a STRUCT, an array, a
/// METHOD), naming a namespace's constant, which has no cell, or no
/// variable at all.
fn chain_value<'db>(
    db: &'db dyn WorkspaceDataBase,
    file: File,
    source: &str,
    begin: BeginPathExpr<'db>,
) -> Option<(usize, InlineValue)> {
    let last = begin.expr(db)?;
    let inference = begin.get_scope_id(db).inference(db);

    // The steps, from the first name on.
    let mut steps: Vec<PathExpr<'db>> = vec![last];
    while let Some(inner) = match steps.last()?.expr(db) {
        PathExprKind::Field(field) => Some(field.path),
        PathExprKind::Index(index) => Some(index.path),
        PathExprKind::Deref(deref) => Some(deref.path),
        PathExprKind::VarAccess(_) => None,
    } {
        steps.push(inner);
    }
    steps.reverse();

    let first = inference.variable_for_path_expr(steps[0])?;
    if first.is_namespace_constant(db) {
        return None;
    }
    let mut text = match begin.invocation(db).map(|invocation| invocation.kind(db)) {
        None => String::new(),
        // Kept, `THIS^.x` too: in a METHOD, `x` alone may be a variable of
        // the METHOD's own. An editor puts the instance's path in its place.
        Some(InvocationKind::This) => "THIS.".to_string(),
        // SUPER names the base's METHODs and body, which hold no value.
        Some(InvocationKind::Super | InvocationKind::SuperBody) => return None,
    };
    text.push_str(first.get_name_with_case(db).text(db));

    for step in &steps[1..] {
        match step.expr(db) {
            PathExprKind::Field(_) => {
                let name = match (
                    inference.variable_for_path_expr(*step),
                    inference.struct_element_for_path_expr(*step),
                ) {
                    (Some(member), _) => member.get_name_with_case(db),
                    (None, Some(element)) => element.get_name_with_case(db),
                    // A METHOD, or what did not resolve.
                    (None, None) => return None,
                };
                text.push('.');
                text.push_str(name.text(db));
            }
            PathExprKind::Index(index) => {
                let indexed = inference.indexed_array(*step)?;
                let subscripts = index
                    .index
                    .iter()
                    .map(|subscript| inference.const_int(*subscript))
                    .collect::<Option<Vec<i128>>>()?;
                // An element outside the array is no element.
                if let IndexedType::Array(array) = indexed.array {
                    let bounds = array_dimensions(db, array);
                    let outside =
                        subscripts.iter().enumerate().any(|(at, &subscript)| {
                            match bounds.get(indexed.first + at) {
                                Some((Some(low), Some(high))) => {
                                    subscript < i128::from(*low) || subscript > i128::from(*high)
                                }
                                _ => false,
                            }
                        });
                    if outside {
                        return None;
                    }
                }
                let subscripts: Vec<String> = subscripts.iter().map(i128::to_string).collect();
                // As `debug_format::element_path` spells an element: one
                // list of subscripts, `m[2, 3]`. A bracket that goes on
                // with the dimensions the one before left joins its list:
                // `m[2][3]` of a two-dimensional `m` is `m[2, 3]`, where
                // `rows[1][2]` of an array of arrays is two elements deep.
                if indexed.first > 0 && text.ends_with(']') {
                    text.pop();
                    text.push_str(", ");
                } else {
                    text.push('[');
                }
                text.push_str(&subscripts.join(", "));
                text.push(']');
            }
            PathExprKind::Deref(deref) => {
                text.extend(std::iter::repeat_n('^', usize::from(deref.count)));
            }
            PathExprKind::VarAccess(_) => return None,
        }
    }

    // `m[2]` of a two-dimensional `m` is a row, which holds many.
    if matches!(last.expr(db), PathExprKind::Index(_))
        && inference.indexed_array(last)?.is_partial(db)
    {
        return None;
    }
    if !holds_one_value(db, named_type(inference, last)) {
        return None;
    }

    // `THIS.x` is a chain, `w` of `w.%X3` a name alone.
    let chained = steps.len() > 1 || begin.invocation(db).is_some();
    let start = begin.get_span(db).start_byte;
    let range = range_of(db, file, start, path_end(db, last, source))?;
    let value = match chained {
        true => expression(range, text),
        false => lookup(range, text),
    };
    Some((start, value))
}

/// The type of what a step names. An index and a dereference record the
/// element and the target as the step's adjustment, the step's own type
/// being the array's or the reference's: `pp^` of a `REF_TO` a STRUCT holds
/// many values, as `rows[1]` of an array of arrays does. A `REF(...)` around
/// the step adds an adjustment of its own, which is not what the step names.
fn named_type<'db>(inference: ScopeInference<'db>, step: PathExpr<'db>) -> Type<'db> {
    inference
        .adjustments_of_path_expr(step)
        .and_then(|adjustments| {
            adjustments
                .iter()
                .rev()
                .find(|adjustment| !matches!(adjustment.kind, Adjust::Ref))
        })
        .map_or_else(
            || inference.type_of_path_expr(step),
            |adjustment| adjustment.target,
        )
}
