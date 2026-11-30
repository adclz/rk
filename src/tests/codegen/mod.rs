// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Test modules for WASM codegen; the helpers live in [`harness`].

// Test modules - only execution tests, no validation-only tests
mod addresses;
mod aggregate_returns;
mod arrays;
mod assignment_chains;
mod bit_access;
mod bytes;
mod classes;
mod clocks;
mod comparison;
mod compound_assignment;
mod conformands;
mod constant_folding;
mod control;
mod control_flow;
mod copies;
mod debug_functions;
mod debug_lines;
mod debug_stacktrace;
mod debug_symbols;
mod e2e;
mod edges;
mod empty_bodies;
mod enums;
mod exceptions_spike;
mod execution;
mod expt;
mod fb_dispatch;
mod forget;
mod frames;
mod function_blocks;
mod function_inputs;
mod function_outputs;
mod globals;
mod imports;
mod initializer_forms;
mod initializers;
mod inout;
mod instance_initializers;
mod layout;
mod locals;
mod located;
mod mir_smoke;
mod modulo;
mod move_map;
mod namespace_constants;
mod namespaces;
mod overloads;
mod profile_swap;
mod recursion;
mod ref_to;
mod references;
mod retain_map;
mod retain_structs;
mod return_value;
mod schedule;
mod single;
mod standard_names;
mod starting_values;
mod strings;
mod structs;
mod this_dispatch;
mod time_literals;
mod traps;
mod try_catch;
mod unary_ops;
mod var_config;
mod variadics;
mod wasm_pragma;
mod widening;

pub use crate::tests::utils::with_db;

pub use crate::tests::utils::add_source;

mod harness;
pub use harness::*;
