# CLAUDE.md — AI Agent Guide for rk

## Project Overview

**rk** (codename **$RK**) is a compiler front-end and Language Server Protocol (LSP) implementation for **IEC 61131-3 Structured Text** (.st files). It is a demand-driven (query-based) compiler built on [Salsa](https://salsa-rs.netlify.app/) for incremental computation.

The architecture follows **CST → AST → HIR → Type Checking → IDE features**, similar to rust-analyzer.

- **Language**: Rust (edition 2024, toolchain pinned by rust-toolchain.toml)
- **License**: AGPL-3.0-only by default; LICENSING.md lists the Apache-2.0 directories (builtin bundle, stdlib, `debug_format`, tree-sitter grammar), the MIT ones (`index`, `macros`) and LICENSE-EXCEPTION for generated modules
- **Author**: Clauzel Adrien

## Build & Test Commands

```bash
# Build the entire workspace
cargo build --workspace

# wasi/ is a git submodule: WASI's own repository, at the release the
# stdlib imports from (v0.3.0). Only the tests read it: they
# generate every WASI interface from it, and
# bindgen::wasi::std_ships_wasi_s_own_files compares the files of WASI's that
# stdlib/wit/deps/ holds with it; after the submodule moves, copy them from
# its proposals/<name>/wit/ again. A fresh clone checks it out with:
git submodule update --init

# Run all tests (uses cargo-nextest)
cargo nextest run --workspace

# Run all tests without stopping on first failure
cargo nextest run --workspace --no-fail-fast

# Run a specific test
cargo test --package rk-tests --lib -- tests::hir::array::valid_array --exact --nocapture

# Review insta snapshots after test changes
cargo insta review

# Build the website. The generator verifies every example against the
# compiler and writes site/content, site/data and site/static (gitignored);
# Zola renders them into site/dist. Also refreshes crates/doc/diagnostics.json,
# which `rk explain` embeds. Refuses to write when an example disagrees with
# the compiler. Release: the skills gate loads the stdlib once per example.
cd site && npm run build
# Preview with the Worker, as deployed: `cd site && npm run dev`.
#
# Use the npm scripts, not `zola build`, whenever a `wrangler dev` is up.
# Zola DELETES its output directory on every build; wrangler binds ./dist once
# and its assets die with that directory, answering 500 until it is restarted.
# `npm run sync` builds into site/.zola-out and rsyncs into dist, so dist keeps
# the inode wrangler holds and a reload just works. CI calls `zola build`
# straight, where nothing is watching.
#
# Authoring loop for site/pages/*.md, docs/*.md and README.md. Zola watches content/,
# not pages/, so a page edit shows nothing until the generator runs again.
# --pages-only re-renders only the pages, against the last full run's derived
# values: about 1s instead of 14s. Their fences are still checked. It refuses
# until a full run has produced site/.substitutions.json, and CI never uses it.
cd site && npm run pages
#
# A dead `wrangler dev` leaves its workerd child holding the port, so a new one
# silently moves to 8788 and the old address keeps serving 500s:
#   pkill -f 'bin/workerd'
#
# CI pins Zola 0.23.6. The site uses no Zola shortcodes — the generator
# substitutes the derived HTML itself — so a Zola upgrade only has to keep
# the templates in `site/templates/` working.
#
# The front page IS README.md: the generator reads it, highlights its fences
# and points its repo-relative links at GitHub. Its examples are shown, never
# compiled, because several deliberately do not.
# The site lays it out: the list of links before its first heading is left
# out, and each `##` section with `###` items is a grid. `PICTURES` in
# crates/doc/src/main.rs gives each item an icon (site/assets/icons/, a card)
# or a drawing (site/assets/drawings/, a tile); an item without one, or a
# section mixing the two, stops the generator.
#
# The documentation is docs/*.md, one page per file, plain Markdown so GitHub
# renders it too; the H1 is the title, the first paragraph the description.
# The site's sidebar is the list in docs/README.md, which is no page of its
# own, and the generator refuses a list that names a missing page or leaves
# one out. The front page has no "On this page" list. A link
# to `docs/x.md` becomes `/docs/x/` on the site, a skill's SKILL.md its skill
# page, one to README.md the front page, and any other repository path a link
# to GitHub. Draw a diagram in a ```diagram fence: it is shown as written, in a
# system monospace font, because the web font has no box-drawing glyphs.
# A ```schema fence is a tree in the same characters that the site draws as
# blocks within blocks, and GitHub shows as written; `◄` at the end of a line
# puts that part in focus, a `──►` line between two parts joins them with an
# arrow (`▼` for one pointing down), `▒` marks the physical world, and a
# folder (`src/`) or a file (`axis.st`) is drawn as a file browser and an
# editor show them. A block named by a part of a configuration (`TASK`) or an
# area (`%I`) takes that part's color, and so does a heading that is only the
# keyword (`## TASK`). The rules are in crates/doc/src/schema.rs.
# The search field in the top bar reads search.json, which the generator
# writes on every run (one entry per section of docs/ and the tool pages,
# crates/doc/src/search.rs), and diagnostics.json.
# The skills have no listing page (`render = false` in
# site/pages/skills/_index.md): the menu downloads skills.tar.gz, and each
# skill keeps a page of its own.
# A diagnostic code in inline code, or opening a compiler report in a sh or
# console fence (`[E0301]`), links to its entry on the diagnostics page; a
# code with no file in crates/doc/examples/ stops the generator.
#
# The cast tables in docs/strict-casts.md, between `<!-- casts:begin -->` and
# `:end`, are WRITTEN by the generator from `ElementarySpec::implicit_cast` and
# the `X_TO_Y` functions in stdlib/Convert.st; edit those, not the table. It
# also checks that every cast E0301 could suggest (`explicit_cast`) is a
# function that exists. CI diffs docs/strict-casts.md after a run, like
# diagnostics.json.

# What a library author runs: rk-bindgen's declarations, writing
# <workspace>/generated/. In a library it reads both of its folders: its
# component, the one .wasm of <workspace>/component/, whose exports are the
# program's imports (`rk_bindgen::component_exports`: the interfaces its
# world exports and those they take types from, decoded from the binary),
# and its <workspace>/wit/, the host's packages as WIT's tools lay them out,
# each text or a binary .wasm in deps/ (`rk_bindgen::resolve_folder`: the
# imports of the world its own package declares, --world picking one of
# several, or else every interface of that package, or, with none at its
# top, of each package in deps/). --wit reads the folder it names instead,
# and a program is refused without it: a program calls a host's interfaces
# through a library. --public drops the root's INTERNAL. A .st file it wrote
# before and no longer generates is removed (`rk_bindgen::write`: it starts
# with the generated header, `is_generated`); any other file is left alone
# (crates/cli/src/commands/bindgen.rs; the skill is skills/cli-bindgen).
rk bindgen [--wit <dir>] [-o <dir>] [--world <name>] [--public]
# Std is regenerated the same way, from stdlib/wit/ into stdlib/generated/:
cargo run -p rk -- bindgen --workspace stdlib

# Regenerate THIRD-PARTY-NOTICES, the licenses of the crates compiled into
# every generated module (run from crates/wasm_builtins/; needs
# `cargo install cargo-about --locked --features cli`). CI diffs the result
# against the committed file.
cargo about generate about.hbs -o ../../THIRD-PARTY-NOTICES

# Build the tree-sitter grammar (run from crates/tree-sitter/)
tree-sitter generate

# SPDX lines: every Rust source under the AGPL starts with them (the
# directories under Apache-2.0 and MIT carry their own LICENSE instead).
# `--fix` adds a missing header, `--check` is what CI runs.
python3 scripts/spdx.py --check

# Build the VSCode extension (run from vscode/)
npm run build

# Build the Rust LSP server binary for VSCode
cargo build --bin vscode-lsp-server

# Check a workspace from the CLI
cargo run --bin rk -- check --workspace <workspace_path>

# Fuzz testing: CI runs it nightly. The ASan build of the whole workspace
# needs more memory than a laptop has to spare; do not run it locally.
# `repro` runs the same oracles on files, on the stable toolchain.
cargo +nightly fuzz run --fuzz-dir crates/fuzz --debug-assertions fuzz_compiler crates/fuzz/corpus/fuzz_compiler
cargo run -p rk-fuzz --bin repro -- <file.st or crash file>
```

## Workspace Structure

### Crate Dependency Graph

```
vscode/server (binary) — thin wrapper, logging setup
    └── server (LSP wiring, capability registration)
            ├── ide_proto (IDE feature implementations, HIR walking)
            │       ├── hir (HIR definitions, type system, diagnostics, name resolution)
            │       │       ├── ast (auto-generated from tree-sitter grammar)
            │       │       └── db (Salsa incremental database, file management)
            │       └── formatter (Topiary-based code formatter)
            └── ide_diagnostic (rich diagnostic data model)

cli (binary `rk`) — check, compile, test, clean, fmt, fetch, explain, env, bindgen
    ├── hir, ast, db, ide_diagnostic, linter, formatter, mir, wasm_codegen, debug_format, rk-bindgen
    └── fetch (downloads a library into the cache; the language server does not link it)
```

### Crate Purposes

| Crate                     | Path                    | Purpose                                                                                                                 |
| ------------------------- | ----------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `ast`                     | `crates/ast`            | **Auto-generated** AST types from tree-sitter grammar. Do NOT edit `generated.rs`.                                      |
| `tree-sitter-rk` | `crates/tree-sitter`    | Tree-sitter grammar for IEC 61131-3 (.st). Grammar source is `grammar.js`.                                              |
| `db`                      | `crates/db`             | Root Salsa database (`RootDatabase`), file management, workspace configuration, the cache, the libraries and the standard library built in.                                         |
| `hir`                     | `crates/hir`            | **Core of the compiler**: HIR definitions, semantic index, type inference, name resolution, diagnostics.                |
| `ide_proto`               | `crates/ide_proto`      | IDE feature implementations: hover, completions, go-to-definition, document symbols, inlay hints, semantic tokens, etc. |
| `ide_diagnostic`          | `crates/ide_diagnostic` | Rich diagnostic model with related info, quick fixes, notes, and ariadne report rendering.                              |
| `server`                  | `crates/server`         | LSP server wiring: connects `auto-lsp` framework to IEC-specific handlers.                                              |
| `formatter`               | `crates/formatter`      | Code formatter using Topiary (tree-sitter-based, declarative query rules).                                              |
| `memory_usage`            | `crates/memory_usage`   | Utility for heap memory measurement.                                                                                    |
| `cli`                     | `crates/cli`            | The `rk` binary: check, compile, test (on an in-process wasmtime host), clean (the workspace's build folder in the cache), fmt, fetch, explain, env, bindgen (rk-bindgen's declarations of what a library's component exports and of the host's interfaces in its `wit/`). |
| `fetch`                   | `crates/fetch`          | Fetches a library: an archive or a commit of a git repository (its own client, no git needed), unpacked, hashed and kept in the cache; writes its entry in `config.toml`. Its tests are in `src/tests/dependencies/`. |
| `mir`                     | `crates/mir`            | Mid-level IR between HIR and WASM codegen: layouts, lowering, the task schedule and retain map.                          |
| `wasm_codegen`            | `crates/wasm_codegen`   | Emits the core WASM module from MIR, with the builtin bundle and the debug/test custom sections.                        |
| `debug_format`            | `crates/debug_format`   | The custom-section formats (debug symbols, lines, schedule, retain map, test manifest) and their decoder; the WIT rk declares itself (`rk:plc/control`, `rk:test/raise`), and nothing of WASI's: Std ships the WASI its blocks call in `stdlib/wit/`. WASI's repository is the `wasi/` submodule at the root, which only the tests read. |
| `linter`                  | `crates/linter`         | Lint rules (L-codes) over HIR.                                                                                          |
| `benchmark`               | `crates/benchmark`      | Divan benchmarks over the stdlib corpus and a generated workspace of 1,000 POUs, with diagnostic baselines.             |
| `doc`                     | `crates/doc`            | Site generator's front half: verifies `skills/`, `crates/doc/examples/`, `docs/` and `site/pages/` against the compiler, pre-renders their code, and writes what Zola (`site/`) renders. |
| `fuzz`                    | `crates/fuzz`           | Fuzz targets (compiler, formatter, incremental edits, generated programs' values, LSP requests, the same module from other folders), their oracles, `repro`. |
| `rk-bindgen`              | `crates/bindgen`        | ST declarations of the interfaces a WIT world imports, as wit-bindgen writes Rust: a FUNCTION per function, an `{extern async}` block per async one, typed enums (an enum, a variant's cases, flags as the bits of a BYTE, a WORD or a DWORD, starting with none set), a STRUCT per record, per tuple WIT names and per variant whose cases hold values (`types.rs`: the variant's case `kind`, of the enum `<NAME>_KIND`, then a member per case that holds a value; an option or a result inside, a flag member and its value's; a string, a `STRING[256]`), aliases, a type per resource that its handles are declared with (`TYPE {transient} TCP_SOCKET : UDINT`) and its drop, which forgets the handle (`TCP_SOCKET_DROP` runs `{wasm 'rk.forget' (params handle)}`, which sets to 0 every variable of the TYPE kept between scans that holds it, the cells `MirModule::handle_cells` lists per TYPE, which codegen walks after reading the handle once, then calls a PRIVATE `TCP_SOCKET_DROP_RAW`; a sync function that gives the host an `own<R>` or a stream's or a future's reading end does it before its call, through a PRIVATE `<NAME>_RAW`, `Lowered::owned`, since an output the call writes into the caller's variable may take the freed number; an `async func`'s block does it as a call starts, through a PRIVATE `<NAME>_FORGET` FUNCTION, since a `{wasm}` body is a FUNCTION's, on a VAR_TEMP copy that it passes, its `{transient} running` telling a start from the calls that check the call, then sets its call's own input to 0; a handle inside a parameter, a record's field or a value packed into words, is forgotten when the call passes it, under the flag or the case the packing tests (`Lowered::forgets`), a member through a local of its TYPE, `forgotten`, since a `{wasm}` operand names a variable), a `TYPE` of the same kind for each end of a stream's or a future's type its interface holds (`end_type`: `BYTES_STREAM_READABLE`, `_WRITABLE` where a function takes one from the program, a later set of the same name numbered, `RESULT_FUTURE_READABLE_2`), a handle inside a result or a variant moved through a word by a PRIVATE `{wasm 'nop'}` helper of the interface for its TYPE, `DWORD_TO_TCP_SOCKET` and `TCP_SOCKET_TO_DWORD`, written for the directions used (`lift::handle_helpers`, `HandleBits`), since the TYPE has no parts (E1431), and the built-ins of each stream's and future's type an interface takes or gives, once per type and interface, for the directions its functions pass it (`directions`: `NEW`, the writes and `DROP_WRITABLE` when one takes one from the program, the reads and `_GET` when one gives one, `DROP_READABLE` either way, each drop forgetting the end first, `rk.forget` then a PRIVATE `_RAW` import; a cancel or a write left out is noted only for a direction used) (`BYTES_STREAM_*`, `RESULT_FUTURE_*`; a stream's read into an ARRAY OF BYTE takes 8 KiB at most a call, `shapes::BYTES_AT_ONCE`, and a read or write through a STRING 4 KiB, as any STRING a generated declaration takes, `STRING_LIMIT`; a stream of a resource's handles is read into `ARRAY[0..15] OF` its resource's type, `TCP_SOCKET_STREAM_READ`, and not written; beside them, ST blocks that manage an end: a future's `_GET`, `U32_FUTURE_GET`, reads it and lets go of its reading end in the call that sees `DONE`, its handle, a VAR_IN_OUT, set to 0 (`future_get`), a stream of bytes a function takes from the program has a `BYTES_STREAM_WRITER`, which makes the stream at its first call, writes `IN` on a rising edge of `REQ` and lets go of the writing end on a rising edge of `CLOSE` once no write is under way, or as soon as a write finds the reader gone, with two PRIVATE helpers of `{wasm}` bodies, a text's bytes and what is left of it (`stream_writer`), and a function that takes one stream of bytes and no other stream or future has `<NAME>_WRITER` (`function_writer`, from `Declared`, a FUNCTION that is its import as it is or an `async func`'s block, each parameter an input, and each set's `Managers`): at the first rising edge of `REQ` it makes the stream with a `BYTES_STREAM_WRITER`; a `func` that answers with a future or nothing is called with the stream's reading end and the block's other inputs, the function's own, and its future read with its `_GET`, keeping its value as outputs and `ENDED`, or dropped unread when no read gives it back (`Answer`); the call of an `async func` whose result carries no stream or future is started with them and its block called until `DONE`, once, a later call starting another, its result kept as outputs and `ENDED`; a `result`'s flag turns the block's `ERROR` TRUE and its error is `ERRORID`; each input and output is documented in WIT's terms (`part_of`); the block's own names come first, a WIT name meeting one takes a `_` (`req_` beside `REQ`), and it calls the function by its namespace's path (`Blocks::called`), which none of them hides; a `func` that takes no stream or future and gives one stream of bytes, alone or in a tuple beside one future (WASI's `read-via-stream`, `receive`), has `<NAME>_READER` (`function_reader`, sharing `Held` and `kept_values` with the writer): at the first rising edge of `REQ` it calls the function, then each rising edge reads what comes, 4 KiB at most, into `OUT` with the stream's `_READ` (`Managers::read`), `DONE` at once with `OUT` empty once the stream has ended, and lets go of the reading end once the writer left or on `CLOSE`; the future is read with its `_GET`, `ENDED` once it came and the stream ended, a `result`'s error its `ERROR` and `ERRORID`, or let go of unread; each writer and reader has an array form beside its text form (`Form`): the set's `BYTES_STREAM_ARRAY_WRITER` writes the first `COUNT` bytes of a VAR_IN_OUT `ARRAY[*] OF BYTE` from a reference to them, which the host reads in place, its bounds read as LINTs by two PRIVATE `{wasm}` helpers, `_ARRAY_FIRST` and `_ARRAY_LEN`, so that the declarations need no Std (a COUNT past the array raises), `<NAME>_ARRAY_WRITER` holds it, and `<NAME>_ARRAY_READER` reads with `_READ_ARRAY` into `OUT : ARRAY[0..8191] OF BYTE`, how many in `COUNT`); every declaration in the namespace of the interface it is imported from, under its package's namespace, INTERNAL unless written for every program (`Reach`): `wasi:clocks/monotonic-clock` is `Wasi.Clocks.MonotonicClock`, `acme:drive/axis` is `Acme.Drive.Axis`, and a type one interface takes from another is named from the same root (`shapes::qualified`). A value of a STRUCT is one input, and comes back whole, as the FUNCTION's own value or as an output, through an import of its own, `<NAME>_RAW`: a record of scalars in the import's outputs, which `<NAME>` puts in its members (`Lifted::as_outputs`), and passed in field by field (`when_seconds := when.seconds`). A result no record of outputs is laid out as, a variant, a record of records or a value and an error, comes back in `LWORD` outputs of the import, and `<NAME>` reads each value out of them (`lift.rs`); a parameter that holds one is packed by `<NAME>` into the words `<NAME>_RAW` takes (`lower.rs`), and a list of bytes passed in is the caller's array and a `count`, whose address and count `<NAME>_RAW` takes. What ST cannot pass yet is listed at the end of each file. WIT's names come first: of two that ST takes for one the later function is left out, a name the generator makes (a drop, `<NAME>_RAW`, a built-in) takes a `_`, and so do a function named as a type (`DESCRIPTOR_STAT_`) and a variable that would be the name of its FUNCTION's value or one the generated code uses there (`DONE`, `call`, a word, `names::Scope`); two members of a STRUCT that ST takes for one leave its type out, with the functions that take or give it; two interfaces that would be one namespace or one file stop the generator. |
| `vscode-lsp-server`       | `vscode/server`         | VSCode extension LSP server binary (thin wrapper over `server` crate).                                                  |

### Root Package

The root `Cargo.toml` defines the `rk-tests` package which contains **integration tests** in `src/tests/`. This package depends on `auto-lsp`, `ast`, `db`, `hir`, and `ide_proto`.

## Architecture Details

### HIR (High-Level Intermediate Representation) — `crates/hir`

The HIR is the core data layer, organized into:

- **`hir_def/`** — Pure data definitions mirroring IEC 61131-3 constructs:
  - `pous/` — POUs: `Function`, `FunctionBlock`, `Class`, `Interface`, `DataType`, `MethodDecl`, `VariableDecl`
  - `expressions/` — `Expr`, `Stmt`, `Spec` (type specifications), `PathExpr`, `InitExpr`
  - `scope.rs` — `ScopeId` (salsa::tracked), `Scope`, `ScopeKind`
  - `semantic_index.rs` — `SemanticIndex` (central salsa query), `semantic_index()` function
  - `interned/` — `Ident` (salsa::interned), `NamespacePath`
  - `namespace.rs`, `program.rs`, `config.rs`, `using.rs`

- **`builder/`** — AST → HIR lowering. `SemanticIndexBuilder` walks the CST and builds the `SemanticIndex`.

- **`hir_ty/`** — Type system:
  - `ty.rs` — `Type` enum (~25 variants: Elementary, Struct, Array, Enum, Ref, Function, etc.)
  - `name_res.rs` — Global name indexes, `resolve_namespace_access`, `pou_names_res`
  - `def_map.rs` — `LocalDefMap` (per-scope variable/POU index)
  - `head/` — Signature and initialization inference
  - `body/` — Statement-level type inference
  - `infer/` — `Infer` trait, coercion, expression inference, implicit cast table
  - `resolver/` — Path resolution, function call resolution, visibility checks

- **`check/`** — Diagnostic collection:
  - `errors/` — Error types; the code's first two digits name its section (E00xx–E15xx, L00xx–L03xx), and one code is one fault
  - `check_duplicates.rs`, `check_layout.rs` (type cycles, E0322, the frames of recursive calls)

- **`query_string/`** — Symbol search for IDE features (exact/fuzzy/prefix)

### Three-Phase Type Inference

Type checking proceeds in three memoized salsa queries:

1. **Signature** (`infer_signature`) — Resolves variable `Spec` → `Type`, return types, method inheritance
2. **Initialization** (`infer_initialization`) — Resolves initializer expressions
3. **Body** (`infer_body`) — Resolves statements, expressions, function calls, path expressions

### Key Patterns

- **Salsa everywhere**: `#[salsa::tracked]` structs, `#[salsa::interned]` identifiers, `#[salsa::input]` for DB. The `'db` lifetime is threaded through all signatures.
- **`Type::Never` contract**: When resolution fails, `Type::Never` is returned AND a diagnostic MUST be emitted at that point. Consumers of `Never` skip further error reporting to avoid cascading errors.
- **A diagnostic is made one way**: the header after its code is its title, the one `crates/doc/examples/<code>.md` gives it, written once in `ide_diagnostic::headers` (`ErrorCode::description` reads it). The message is one clause about what is under the caret, `with_note` the rule it rests on, `with_help` what to write instead; a text that needs a `;` is two of those. A related label reads `'x' is declared here` and sits on the name. `src/tests/diagnostic_shape.rs` guards the header table and the one-clause rule.
- **Names are caseless through their accessors** (IEC 61131-3 §6.1.2): a declaration stores its name as written (`name_with_case`), and `name(db)`, `get_name_ident(db)` and `SpanIdent::ident(db)` hand it out case folded, so every comparison and map key is caseless without folding at the call site. `*_with_case` is only for what is shown. `src/tests/caseless.rs` guards both halves.
- **`#[return_ref]`** on salsa queries for zero-copy access.
- **`#[no_eq]`** on span-only fields so editing positions don't trigger recomputation.
- **`compact_str::CompactString`** instead of `String` for memory efficiency.
- **`rustc_hash::FxHashMap`** for performance-critical lookups.
- **`ordermap::OrderMap`** when insertion order matters (e.g., variable declarations for parameter ordering).
- **Scope-stable IDs**: `SemanticIndexBuilder` uses a monotonic counter (not raw AST IDs) for `ScopeId` values, enabling fine-grained incrementality.
- **Head vs body separation**: Changing a function body doesn't re-infer its signature.
- **A value takes its own size, as the canonical ABI lays it out**: `hir_ty::layout` computes every size and alignment, and nothing else does (`layout::elementary`: a BOOL and an 8-bit integer one byte, a 16-bit one two, a CHAR four; a STRUCT or an instance lays its parts out in order, each at its own alignment). A STRUCT of scalars has the layout of the WIT record of the same fields, which `src/tests/codegen/layout.rs` checks against wit-parser. Codegen reads and writes each value at its own width, through a VAR_IN_OUT, a VAR_OUTPUT or a REF_TO too. `debug_format::SymType::size_bytes` mirrors the table, and a change to it bumps `DEBUG_SYMBOLS_VERSION`.
- **One view over a scope's inference**: `infer_body` records the statements and `infer_initialization` the initializers; both are crate-private to `hir`. Everything else reads a scope through `ScopeId::inference(db)` (`ScopeInference`), whose lookups answer from whichever query recorded the node and whose scans walk both. A FUNCTION's locals start over at each call, so an initializer's `p^`, `REF(v)` or `SUPER.m()` is the scope's as much as a statement's.
- **A front-end reads one kind of file**: `hir::front_end::register` adds one beside rk's own, before a workspace is opened: its extensions, its parser and the function that builds a file's `SemanticIndex`. That function walks its own tree with rk's `SemanticIndexBuilder`, which holds no root and whose fields are public for it, and ends with `finish`. A tool's `main` registers, then calls `rk::main()`. The table is `hir`'s alone: the loader is handed which parser reads a path (`hir::front_end::parser_of` by the CLI, `db::loader::rk_parser` by the language server), a file keeps the parser that read it, and `semantic_index` asks that parser's front-end. `rk fmt` and the language server take rk's `.st` files only, because they read rk's own tree, and E1510 is reported in rk's files only. "Is this rk's own?" is asked in `db::loader`: `is_st_file` of a path, `is_rk_parser` of a file's parser.
- **A library is a folder with a `config.toml`**: the standard library, built into the compiler (below), and the `[dependencies]` of the workspace's `config.toml`, a `path` or a `url` (an archive, or `git+https://…#commit`) with the `hash` of the files it names. The hash: each file as its path, two zero bytes and its content, each link as its path and its target, then those hashes in the order of the paths. `db::dependencies::resolve` reads them into `Workspace::libraries`. A library says so, `[project] type = "library"` (`config_file::ProjectKind`, a program by default), and a dependency that does not is refused. A library has no `[dependencies]` of its own: one whose `config.toml` names some is refused on its entry, and nothing it names is read or fetched. In its own folder (`Workspace::kind`) a library keeps a library's rules: its `[dependencies]` entries are refused, `hir::hir_ty::library::is_library_code` holds its files to what the library's files are held to when a program reads them (E1432; L0132 steps aside; E1433, a CONFIGURATION, refused whole and its globals no program's: `external_var_lookup` reads the workspace's files only), and `rk compile` refuses it. It never downloads: `open_workspace` is handed a `Fetch` by the CLI, which calls the `fetch` crate, and none by the language server, which reports a library the cache lacks and does not link that crate. `rk fetch <url>` is the add command (`commands/fetch.rs`, the `--save` of Zig's `zig fetch` by default): it writes an entry, or moves one, only once the build's resolver passes the would-be entry and the fetched library's own folder passes `rk check` with a library's rules; plain `rk fetch` fetches what `config.toml` lists. `rk check` in a program reports its libraries' errors after its own diagnostics, as `rk compile` does (`diagnostics::collect_library_errors`), and counts them in its summary; the language server still leaves library diagnostics out. A file knows its library (`WorkspaceDataBase::library_of`), and `INTERNAL` and `PRIVATE` stop there: two libraries are as closed to each other as a library is to the workspace. There is no registry, no version range and no lockfile. An entry of the standard library's name from another folder is an error.
- **A build writes nothing in the workspace**: each workspace has one folder in the cache, `builds/<key>` (`db::cache::build_dir`: the first 16 hex digits of the SHA-256 of the workspace's canonical path), which `compiler::make_build_dir` makes with a `workspace` file naming the workspace. `rk compile` writes the component at its top, `rk test` in `test/`, each component with its `components/` beside it; `rk compile -o` writes where it says and nothing in the cache. `rk env build` prints the folder, `rk clean` deletes it and nothing else. `config.toml` names no output folder. The tests that build without `-o` use the cache the tests share (`rk-tests-cache` in the temporary folder) and a `Builds` guard that deletes the workspace's folder when the test ends (`src/tests/cli/mod.rs`, `crates/cli/tests/common/mod.rs`).
- **A module names no folder**: the line table (`debug-lines`) places the workspace's code only, each file named relative to the workspace folder with `/` on every system (`mir::lower::lower_module::source_name`, which names a test's file in the manifest too). A library's function (`MirFunction::library`) keeps its name in `debug-functions` and has no line table and no locals, so a backtrace shows `at Std.Unit.ASSERT` with no position. The same sources give the same bytes from any folder and on any machine: `src/tests/cli/reproducible.rs` builds one workspace in two folders, each with Std in a folder of its own, and Std's own test build, which names no folder; with `RK_REPRODUCIBLE_OUT` set, both tests write what they built there, and the `reproducible` job of ci.yml compares the files of Linux, macOS and Windows. The builtins bundle, which every module calling a builtin carries, is the same on every host: cargo hashes the host into the `-C metadata` of libm, which has a build script, and of wasm_builtins, and rustc orders the bundle by it, so `wasm_builtins_generated`'s build.rs is the nested cargo's `RUSTC_WRAPPER` and pins it (`run_rustc`). The nested build starts from an empty folder, since cargo's fingerprints do not see the wrapper, runs no workspace wrapper (clippy's compiled another bundle) and is `--locked` to `crates/wasm_builtins/Cargo.lock`. `fuzz_reproducible` builds each input a second time, from other folders and with CRLF line endings (`rk_fuzz::reproducible`).
- **A library's name is the namespace its declarations are in** (`hir::hir_ty::library`): a top-level `F` of the library `drives` is `Drives.F`, its `NAMESPACE Motion` is `Drives.Motion`, and a path written from the root (`NAMESPACE Std.Timers` in `Std`) is absolute as written. The root is nowhere in the HIR: `NamespaceDecl::absolute_path` adds it, `file_namespace_map` is keyed by it, `enclosing_namespace_path` returns it, and `namespace_scopes` answers a root with the top level of the library's files (a file's global scope lists its POUs in `def_map`). Every library is imported by default into the program: `imported()` in `resolver/name.rs` looks a bare name up in each root after the USINGs, and `namespace_path_candidates` tries a written path under each root after the nearer spellings; two libraries answering is E0205 (an item) or E0212 (a namespace). A library's code sees its own declarations and Std's only (`hir_ty::library::Seen`, which every lookup that hands out declarations filters by the asking file: namespace scopes, the roots, a POU's overload set, completion): another library, the program's namespaces (a block it opens under the library's own path included) and globals (a `VAR_EXTERNAL` or a bare one) are E1008, named by the same lookup over everything (`name::reached_outside`). A library's symbols carry the root (`Std.F`, exports and test names included). The name must be a namespace name (`db::dependencies::is_namespace_name`), and is one name in any case: two entries that differ only in case, or one that is the standard library's name in another case, are refused before anything is read for them (`db::dependencies::case_clashes`), since their roots would be one. `pou_index`/`pou_candidates` are the WORKSPACE's top level only.
- **The standard library is built into the compiler**: `crates/db/build.rs` lists `stdlib/` (every file but the hidden ones) and `db::stdlib` holds it with its hash, computed as a dependency's is. `db::stdlib::locate` writes it in the cache under that hash before a workspace is read, hashes the copy there at each start and writes it again when it differs. `RK_STDLIB_PATH`, from the environment or else from the `.env` at the workspace root, names a folder to read instead, and empty reads none: `stdlib/.env` leaves it empty, so the library's own workspace reads no copy of itself. The language server does the same, so the VSCode extension sets nothing for it. `rk env stdlib` prints the folder and its origin, `bundled` or `env`.
- **A namespace's constant is a `Pou::Constant`**: `VAR_CONSTANT … END_VAR` at the top of a file or in a NAMESPACE (rk's own; a POU keeps IEC's `VAR CONSTANT`) declares one item per name (`builder/constant.rs`), a `VariableDecl` of kind Var and CONSTANT with a scope of its own (`ScopeKind::Pou(Pou::Constant)`, its parent the namespace or the file), so it shares the namespace's names with POUs and TYPEs (E0102), resolves as they do (`resolve_name`: bare, qualified, USING, library roots, E0205; a program's hides a library's) and is checked by signature and init inference (E0401, E0404, E0408, E0323). A path step naming one records its variable (`variable_of_path_expr`; `constant_prefix` for `ORIGIN.y`, `type_named_pou` keeps a partial access), and a bound finds it through `spec_name_binding`. MIR folds one whose value is one expression (`const_eval::constant_init`) wherever it is read, a partial access sliced (`multibit::slice_value`), and gives it no cell; a STRUCT or array one, or one with no value, is held once after the variables and their bands (`MirAllocKind::Constant`, `MirModule::constants_base`, global key `.Ns.C`), filled by `__init`, named by no debug symbol and refused by `write-memory`, whose range ends at `constants_base`. A host writes no other constant either: MIR lists the bytes of each `VAR_GLOBAL CONSTANT` and each member an instance's POU declares `CONSTANT` (`MirStructField::constant`), in every instance and array element, sorted and joined (`MirModule::constant_ranges`), and `write-memory` scans that table, written past the variables (`constant_ranges_at`), refusing a write that touches one with `outside-variables`. Its hover shows its namespace, its value as written and what it folds to. A task's INTERVAL or SINGLE names one as it names a CONSTANT global (`read_task_path`, after the configuration's own names; `SingleSource::Global`), and one whose value is no TIME literal is E1410's `IntervalNotTime`.
- **A task's SINGLE is data**: `rk.schedule` names the bit (`TaskEntry::single`, an address and a place in the byte) and the host reads it, at the task's turn or on an interrupt; `debug_format::task_due` is the whole rule, and the module generates nothing for it. HIR resolves what a task parameter names once (`task_paths`, `TaskTrigger`), and MIR turns it into a base a retain relocation moves and an offset. `period_ticks` is 0 for no period, `common_ticktime_ns` 0 when no task has one.
- **An address is numbered as `[addresses]` says** (`db::config_file::AddressesConfig`, docs/direct-variables.md): `numbering = "width"` (the default: each size in its own units, `%MW1` is bytes 2 and 3) or `"byte"` (`%MW1` is bytes 1 and 2), `byte-order = "little"` (the default) or `"big"`; `LocatedAddress::image_bits` reads a number. Memory holds every value in the processor's order: a big-endian area keeps each cell's bytes back to front, so nothing is swapped and a part's `LocatedView::shift` is its bit in its owner's value. Counting bytes, addresses can overlap with neither holding the other (`%MW7`, `%MW8`): `index_graphs::located_cells` stores each such run in one cell, led by the address memory starts with (the lowest little-endian, the highest big-endian), and `located_place` says where any address is. MIR allocates the leader's cell only; each other address is an entry of the global table at the leader's address plus its offset, moved with it when the bands are placed (`lower_module::Alias`), and has an entry of its own in the located map. E1434 holds their RETAIN alike, E1435 refuses an initial value; of two equally wide addresses holding a part, the lower one owns it.
- **Exports are opt-in**: a module exports `__init`, the PROGRAM bodies, the `Inst$__scan__` of a program instance with connections, the bodies of the function blocks a task runs (`fb1 WITH T`), the FUNCTIONs marked `{export}` and the workspace's tests. Everything else is `MirLinkage::Internal`, other FB bodies and methods included, because an export is a root: a build keeps whatever it reaches. A library's tests, FUNCTIONs and FUNCTION_BLOCKs, are not lowered. The functions lowering marks for export are also the roots of `MirModule::keep_reached` (`mir::reach`), which every build runs after lowering: it walks the calls from them (every call names its callee, dispatch being resolved by lowering; an async block's body adds its import and the component model's built-ins), drops what they do not reach, functions and imports, and numbers the rest again from zero, imports first; the memory layout stays as lowered. So a build imports what its code calls. The codegen tests call FUNCTIONs by name, so `codegen/harness.rs` re-exports everything (`export_everything`) on a clone of the MIR, unpruned; its `AsBuilt` and `rk test` builds prune, and `test_diagnostics` validates everything lowered.
- **An `{export}` FUNCTION is a function of the component**: typed in WIT from its declaration (scalar and STRING `VAR_INPUT`, scalar and STRING `VAR_OUTPUT`, a scalar or a STRING returned; E1509 refuses the rest), under a WIT name (`hir_ty::exports::export_wit_name`: its namespaces' names and its own in lowercase, `_` as `-`, joined by `-`, or the one `{export 'name'}` gives; E1513, and two exports of one name are found through `file_export_map`), in one interface named after the project (`export_interface`). `wasm_codegen::exports` emits `<interface>#<name>` beside the control interface: it checks what the host passes (a STRING longer than its parameter, a subrange), calls the FUNCTION and returns a `result<T, string>`, catching what it raises. With `VAR_OUTPUT`, `T` is a record named after the export, `<name>-outputs`: each output in declaration order, the return value last under the export's own name (E1513 refuses an output of that name); the FUNCTION writes each output in a slot of the control area (`ControlArea::outputs`), and the export copies it into the record. An `{extern}` import with `VAR_OUTPUT` returns the same record, its fields scalars only; with two fields or more the call clears `ControlArea::import_record` and passes its address last, the host writes the record there, an option that is none as its flag alone, and the call reads each field back (`wasm_codegen::canonical` lays a record out, as the canonical ABI does). What a host passes lands in the control area's scratch (`cabi_realloc`, a bump each function that takes a list or a string starts over, and each call of an import that gives one once the host returns). The memory never grows (its maximum is its size): the scratch holds what one call places (the inputs, the retain data, one export's STRINGs, the elements of the longest list a call keeps, `MirModule::longest_lists`), then `ControlArea::refused`, as long as the largest buffer a host writes into (`MirModule::largest_string`, a list's elements) and a page more, where each block nobody reads lands on the one before it; a block longer than the scratch traps, and `read-memory` answers `too-large`. The FUNCTION stays exported under its own name too, which the codegen tests and the fuzz host call. Beside it, for each resource the move map lists (`debug_format::HandedOver`, from the drop that names its TYPE), the world declares `<project>-hand-over` with `hand-over-<iface>-<res>` and `take-back-<iface>-<res>`: identity functions over a list (`control::emit_hand_over`), the canonical ABI lifting the numbers as the handles they name and lowering handles into new numbers; `wrap` reads them from the core module's `move-map` section.
- **An `{extern async 'module' 'name'}` FUNCTION_BLOCK is an import lowered async** (`hir_ty::async_import`), as the component model's `[async-lower]` prefix says for calls and copies alike: the call of WIT's `async func`, or a stream's or a future's copy (below), which a scan never waits for. Each call of the block takes the call one step: started when none is running (`[async-lower]name`, the parameters past 4 values in a tuple, the result written by the host at an address in the instance), checked otherwise with the component model's built-ins from `$root` (`waitable-set.new/join/poll`, `subtask.drop`). Its `DONE : BOOL` VAR_OUTPUT is required (E1514), its own and no part of the signature: TRUE in the call that saw the call finish. Its other VAR_INPUTs and VAR_OUTPUTs are the call's parameters and the result's fields. A call of the block writes its inputs only when no call is running (`emit_stmt::ASYNC_HANDLE_AT`, the handle in the call's state): a running call reads them from the instance, a stream write its bytes, so what a call passes meanwhile is evaluated and dropped. HIR lays the call's state, result and tuple out as hidden parts of the instance (`layout::Part::Async*`), MIR records where each is (`mir::async_call`), and `wasm_codegen::async_call` emits the body. The instance cannot live in a call's frame (E1515), but a FUNCTION may reach one through VAR_IN_OUT or VAR_EXTERNAL; the block declares no METHOD, EXTENDS or IMPLEMENTS (E1502). An import from an interface of a package (`pragma::names_a_package`: `ns:pkg/iface`, any namespace, WASI's among them) keeps the types its WIT gives it, and may be a stream's or a future's built-in (`pragma::builtin_name`, `[stream-new-0]f`, E1512): those that return at once on `{extern}` FUNCTIONs (a `new` declares its two ends as two UDINT VAR_OUTPUTs, reading end first, E1516: `MirExternFunction::ends`, the import returns one i64 that the call stores where a record goes and reads back as the two outputs), a stream's write `[stream-write-N]f` on an `{extern async}` block (`AsyncKind::StreamWrite`), which takes the writing end and a STRING's bytes, unchecked, or a `REF_TO BYTE` and a UDINT count, whose bytes the host reads in place while the write runs (`BYTES_STREAM_WRITE_ARRAY`; what an async block's REF_TO input points at is kept past the call, so a call's own storage lent there, or to a block that lends it on or stores a reference to it, is E0903: `calls::Kept`, spread over the call graph, reported in `check_frames`), and gives how many went and whether the reader left (E1516 for a misfit); a stream's read `[stream-read-N]f` (`AsyncKind::StreamRead`: the reading end in, then a STRING whose length becomes the count, an ARRAY OF BYTE or, for a stream of a resource's handles, an ARRAY OF UDINT (`ReadBuffer`), how many came and whether the writer left; the host writes the elements in place, one per element of the array) and a future's read `[future-read-N]f` (`AsyncKind::FutureRead`: the value's fields land in the result's area, as a call's do); a future's write is no block yet (E1516). Each copy's body (`async_call::copy_body`) checks the end it copies on as it checks a call. It may also be a resource's function under WIT's own name (`pragma::resource_function_name`: `[constructor]R`, `[method]R.f`, `[static]R.f`, a built-in under one too) or the drop of a handle, `[resource-drop]R` (`pragma::resource_drop_name`, one UDINT VAR_INPUT, E1516); a handle is a UDINT (rk-bindgen names one type per resource and per end, `TYPE {transient} TCP_SOCKET : UDINT; END_TYPE`, which converts to no other type and has no parts and no arithmetic, E0301, E1431, E0305: `Type::transient_identity`), and a plain module's import (`'modbus'`) names none (E1512: rk writes its WIT from the declarations, which make no resource). `{extern}` without `async` on a FUNCTION_BLOCK, or with it on a FUNCTION, is E1501, and the build checks an import against its package's WIT, as a library's `wit/` folder ships it or a library's component exports it (a library's `component/` holds one `.wasm`, a component with code, `component::carried_component`, a library's own read in its own folder too, `component::library_folders`; `component::providers` decodes each, a WIT package's binary there refused, one importing a `wasi:` interface outside 0.3 refused (`component::outside_wasi_0_3`, any 0.3 release passes), two different components exporting one interface refused, a component exporting an interface a library's `wit/` declares refused, the same bytes kept once, each decoded world's package renamed apart, and `wrap` pushes rk's own packages, merges each library's WIT, then the decoded types of the components the module calls, then pushes the world; of streams and futures, an import of a component's interface passes a stream or a future of numbers, bools, chars or strings, under an alias too, and a future of no value, which is what wasmtime's typed host API carries (`component::bridgeable`), and it passes no handle of a resource of an interface the component does not export (`crosses_to_the_component`); values cross as `crate::relocate`'s `extract` then `inject`, after wasmCloud's `wash-runtime`: a handle of the component's own resource through `crate::resource_bridge` (the owner's store keeps the handle in a `ResourceRegistry` under an id, any other store holds a `ProxyResource` with that id, one host resource type, `proxy_resource_type`; an owned handle passed back leaves the registry, a borrowed one stays, a drop is staged, `stage_drop`, and dropped in the owner's store), a stream or a future through `crate::stream_pump`, after wasmCloud's (a `ChannelConsumer` in the store it leaves sends the writer's items in chunks into a bounded channel, `DEFAULT_CAPACITY`, waiting for room before it takes them, and a `ChannelProducer` feeds a new stream in the other; a future's value through a `FutureSink` and a oneshot; where wasmCloud's pump waits, asked to finish with nothing moved each says `Cancelled`, and a read of no items is answered at once, as wasmtime's contract asks; `relocate`'s `bridgeable_elements!` gives the Rust type each payload crosses as; a component cancels such a copy from an `async func`, since wasmtime lets no `func` wait for the other store); `rk compile` copies each such library's `component/` folder whole into `components/<library>/` beside the program, its LICENSE and other files with it (`commands::compile::write_beside`), the folder holding the last build's only; `rk test` writes them beside its own build and runs them, below) (`component::shipped`: the `wit/` at the root of each library, Std's holding the WASI its blocks call, each read on its own as WIT's tools read a folder (`component::read_wit`: its own package and those of its `deps/`, each a folder, a `.wit` file or a binary `.wasm` package, wit-parser's own loader, behind a `rk:deps` package when the folder has none of its own), so a folder holds in its `deps/` the packages its own use; the folders are merged as views of one package, an interface two of them ship written alike, compared without docs and feature gates (`component::written`); an interface of a package no folder ships is refused (`component::unshipped`: not at all, at another version, or without that interface), rk writing no WIT for a package; a folder holding `rk:plc`/`rk:test` is refused; a program carries no `wit/` and no `component/`, which `db::dependencies::library_folders_in_program` refuses on its `[project]` line; the compiler carries no package but rk's own) (`component::as_its_wit_declares`): the function exists (a resource's by its WIT name, a dropped resource among the interface's types), a built-in's number names a stream or future of its kind (`Function::find_futures_and_streams`, wit-component's own count), a stream's read or write moves what the stream carries (`Interfaces::moved`: bytes, or handles into an ARRAY OF UDINT; the host writes each element at the stream's width), a result or a future's value the host writes in memory fits the outputs (`Interfaces::held`, WIT's size against rk's record of them), async matches; each error names the declaring POU (`Interfaces::declared`). A host implementing an async function asynchronously runs the component through wasmtime's async API (rk test does). REQ, BUSY and the rest are written in ST, by a block calling it.
- **Std reaches WASI through generated declarations**: `stdlib/generated/` is what `rk bindgen` writes in `stdlib/`, as for any library, from Std's WIT folder, `stdlib/wit/`, which has no world: every interface of the WASI packages in its `deps/` is written (cli's stdin, stdout and stderr, the three clocks). `deps/` holds the files of WASI's packages that declare what Std's blocks call, as WASI writes them, each package with WASI's license, and `package.wit`, which names cli's package, as WASI does only in the files that take the rest of WASI in; a build reads the folder as it reads any library's. The declarations are under `NAMESPACE INTERNAL Wasi`, so only Std reaches them; `Std.Console` and `Std.Timers` call them, and declare no import of their own. After a change to the generator or to that folder, `cargo run -p rk -- bindgen --workspace stdlib` writes the folder again, and `bindgen::wasi::std_s_generated_folder_is_what_rk_bindgen_writes` fails until it does. A build imports only what its code calls (`MirModule::keep_reached`), so a declaration nothing calls costs nothing.
- **A variant comes back with no compiler support**: the canonical ABI lays a variant out as its case, then one place the values of all its cases share, which no record of outputs is. The generated import, `<NAME>_RAW`, declares `LWORD` outputs instead, `w0`, `w1`: the result's bytes as the host wrote them, 8 a word, which the compiler reads as any record of scalars. The generated `<NAME>` calls it and reads each value out of the words with partial accesses and `Std.Convert` (`failed := w0.%X0`, `error := BYTE_TO_USINT(w0.%B4)`), where wit-parser's `SizeAlign` puts it, into an output or into its member of the STRUCT (`PICK.kind := BYTE_TO_USINT(w0.%B0)`, then `PICK.circle` in a `CASE PICK.kind OF`): a flag or a case first, then what the case that came holds, the rest set to zero. A result with a value and an error, and a record holding a record or an option, come back the same way; a block's `<NAME>` holds its `<NAME>_RAW` and reads when its `DONE` is TRUE. A case whose value is read by no code yet, a string, leaves its member empty; one ST has no type for, a list, keeps its name alone. A call that is not async declares two words at least: the canonical ABI writes its result in memory from two values on. The words must cover what the host writes, which `bindgen::short_results` checks for every WASI interface.
- **A variant is passed with no compiler support either**: `<NAME>` takes it as one input of its STRUCT, and packs its members into the words `<NAME>_RAW` takes, `a0`, `a1`, each at zero first (`lower.rs`): its `kind`, then what the case it names holds (`a0.%B0 := USINT_TO_BYTE(t.kind)`, then `t.at_.x` in a `CASE t.kind OF`); an option or a result no name holds is its flag and its value, named as a result's outputs are, the value starting at zero so that a call may leave it out. As values, a word is one of the values the canonical ABI flattens the parameter into, as wide as the widest any case puts there (`wit-parser`'s `push_flat`: a `DWORD`, an `LWORD`, or a `REAL` where every case agrees). In memory, where an async call's parameters go past 4 values, the words are the bytes of the parameter's place in the tuple, each as wide as its place allows, so that rk lays it out where the canonical ABI has it (`lower` asserts it); a scalar or a string beside it is passed as it is, and where the words are 4 at most one more makes rk pass them in memory. An option, a result and a record of records are passed the same way. A record of scalars passed as values stays field by field, with no word. A string inside what is packed is refused.
- **A string comes back with no heap**: the host writes it straight into the STRING the caller passes, as wasmtime's WASI 0.1 adapter routes what its imports give into the caller's buffers. A package's `{extern}` FUNCTION declares the STRING as its one STRING `VAR_IN_OUT` (any length; a second is E1502, so is one on an async block or a plain module's import), which is no parameter of the import (`MirExternFunction::passed`): the call goes through the import's wrapper (`emit_import_wrapper`), which empties the STRING, makes it the place of the host's next string in four words of the control area (`ControlArea::host_string`: the STRING, its capacity, what came, how long it was), calls, puts the place back to none and calls `rk.host_string_check`, which raises when the string was longer. `cabi_import_realloc` (in every module with imports, and wit-component takes it for every import) gives the first block of alignment 1 that fits the STRING, writing its length first; any other block, and what an import gives that no call keeps, lands at `ControlArea::refused`, never read. The generator gives a result's one string that way (`Lifted::places`, named as the output would be) when the call is not async and the result holds no other block the host writes (`lift::blocks_in`): no second string, no list. A string in an error or in a variant's case is a text: the import declares its place as its first STRING `VAR_OUTPUT` (E1502 refuses a second, and one beside a STRING or an `ARRAY[*]` `VAR_IN_OUT`), which MIR keeps out of the result (a `MirParamKind::Output` parameter, passed by address as the `VAR_IN_OUT` is) and the wrapper arms the same way; a text longer than its STRING lands at `ControlArea::refused` and `rk.host_text_cut` copies its first bytes, before the character the last one would split, instead of raising. The generator binds it into the member, `other => error.other` (`lift::Place::cut`), or gives it as an output of its own, `error : STRING[256]`, when the call is not async and the text is the one block the result holds. An async result's string or text is written between two scans (wasmtime lowers it on its event loop), and stays left out. A list comes back the same way, into the caller's `ARRAY[*]` `VAR_IN_OUT`s of scalars or STRINGs, one per field of an element (E1502 refuses another `ARRAY[*]`, and a STRING beside them): MIR does not specialize an import for its arrays (`mono_iface`), and a call passes each one's address, length, stride and STRING capacity to the wrapper, which describes them in `ControlArea::host_list`, a state of words the builtin bundle reads (`wasm_builtins::host`): `rk.host_list_block` places the elements in the one scalar array they fit as they are and each string in its element, and a block the call does not keep at `ControlArea::refused`; `rk.host_list_placed` keeps where `cabi_realloc` put the elements otherwise, and `rk.host_list_end` raises when the list or a string was longer and copies the scalar fields of the elements into their arrays. The generator gives a sync result's one list that way (`lift::list_arrays`: a byte is a BYTE, a tuple's arrays `item0`, `item1`), its length as a `count` output read from the words. A list of bytes passed in, sync or async, is the caller's `ARRAY[*] OF BYTE` `VAR_IN_OUT` and a `count` input of its first elements that go (`lower::LIST_COUNT`; WIT's own `count` takes a `_`): the raw import takes what the canonical ABI passes, the elements' address as a `REF_TO BYTE` and the count, and the wrapper checks the count against `Std.Arrays`' bounds and raises past them. A reference crosses as a `u32` (`wasm_codegen::canonical`), which an async call's parameters in memory need; wasmtime's host imports read the bytes inside the call that starts them (`call_async_lower` loads the parameters), so the array is free when that call returns.
- **The console is WASI 0.3's, written in ST**: `Std.Console`'s `STDOUT` and `STDERR` blocks write through the generated `WRITE_VIA_STREAM_WRITER` of `Wasi.Cli.Stdout` and of `Wasi.Cli.Stderr`, with no compiler support but the stream write's body: the writer makes its stream at its first request, hands it to the interface's `write-via-stream` and keeps it; it writes `IN` on a rising edge of `REQ`, hands over the rest when the host takes a part, and reports `BUSY`, `DONE` and `ERROR` (the host let go: closed for good). An edge while BUSY is ignored, an empty text is DONE at once. A host calls the component through wasmtime's async API, or a write the host does not take at once stays BUSY. `rk test` links wasmtime-wasi's command line interfaces over a sink that keeps what a test writes (`test_host::Stdio`, `TestRecord::output`, shown under a failure); a test FUNCTION_BLOCK holds its blocks, a test FUNCTION writes through blocks in a VAR_GLOBAL (E1515).
- **`rk test` builds its own module and runs it once, as a component**: the build `rk compile` makes, plus `rk:test/raise`'s `raised` (`mir::raise_hook`), which each raise calls just before it throws (`MirStmt::Raise` and the grafted `__iec_raise`, not a `__FINALLY`'s rethrow). The test host takes the stack in that call, so a raise is placed in the run that failed, with no guest debugging and no second run; a trap is placed from its backtrace. No other build imports it. It lands in `test/` of the workspace's build folder. The test host runs components only; the codegen tests' `run_tests` runs what `compile_tests` builds the same way. The components of the libraries the program calls run beside it, as a runtime runs them (`test_host::Beside`, read back from `components/` by `test_runner::beside_of`): each started for each test in a store of its own, linked as the program is (WASI 0.3's clocks and command line, every other import a trap), and each function the program imports from one is the host's, which sends the call as a `Job` to that component's task (`forward`, and `forward_async` for an `async func`, which wasmtime links only as a concurrent host function; `send_call`): each component's store is driven by a task of its own for the whole test (`drive`, after wasmCloud's driver loop: `run_concurrent`, each call spawned and run with `call_concurrent`, `serve_call`, each drop staged and dropped with `resource_drop_concurrent`, in the order sent), so that a stream or a future crossing moves between the program's cycles; the destructor of the program's proxy sends `Job::Drop` at once; a trap ends the task and `Started::trapped` gives the later calls its words; `Drivers` aborts the tasks with the test, whose stores go with it, so nothing is drained at its end. One store for the program and its components was probed and refused by wasmtime 50: a host function cannot call another instance of the store for a plain `func` ("Recursive `run_concurrent` calls not supported"). A trap in a component is `InComponent`, reported as `trapped in the component of '<library>'` at the program's call; a component that does not start fails each test.
- **A test FUNCTION_BLOCK runs cycle by cycle**: `{test}` on a FUNCTION_BLOCK (E1503 refuses an ABSTRACT or `{extern}` one) makes a test that `run-test` runs one cycle of per call, answering `test-state` `running` until a cycle leaves the block's `DONE : BOOL` VAR_OUTPUT TRUE (E1517 requires it, E1511 refuses a VAR_INPUT or VAR_IN_OUT). MIR adds `Block$__test__` (`mir::lower::test_block`), exported under that name, which no POU can clash with: the instance and a started flag in static memory, the start values at the first call, then the body; `MirFunction::test_done` is the DONE codegen reads after the body. The function is left out of `debug-functions`, so a backtrace ends at the block's body. The test host calls `run-test` until `passed`, a raise, or the `--timeout` budget is spent, giving its tokio runtime a turn between calls, without which a host's timer (`wait-for`) never fires: each call has the budget to return, and the test has it to pass, failing with the number of cycles it ran. A test FUNCTION answers `passed` in one call. Nothing names a test block (E1007).
- **A test is named once, in HIR**: `hir::hir_ty::test_pous` says what a test is (`is_test`: a `{test}` FUNCTION that is no `{extern}` import, or a `{test}` FUNCTION_BLOCK neither ABSTRACT nor `{extern}`, which E1503 refuses otherwise, `refused_function` and `refused_block`; `Scope::is_test` and the checks that hold a test to its rules, E1007, E1425, E1509 and E1511, read it, so a `{test}` E1503 refuses gets that one report), what `rk test` runs (`runs_as_test`: a test that is no overload, which E1519 refuses, `test_overloads`) and its name (`test_name`: its qualified name, `Plant.test_pump`). MIR's naming re-exports the symbol functions and writes the manifest with `test_name`; the language server's "Run test" lens and its `rk/tests` request read `file_tests` through `ide_proto::handlers::test_list`, so the three never disagree. `rk test NAME` runs the test of that whole name, or else every test inside the namespace of that name (`test_host::selected`, a test before a namespace), so a test's name from the list runs that test alone. `rk/tests` and `rk/serverStatus` are documented in docs/language-server.md, and the VS Code extension's `rk.tests` command sends `rk/tests` for an editor built on it.
- **An inline value is read by the debug symbols' path**: `textDocument/inlineValue` (`ide_proto::handlers::inline_value`, docs/language-server.md) answers for the innermost POU or METHOD holding the stop, a block's METHODs left out. A name alone is a lookup, a chain or an address the code writes an expression, each step spelled as declared, an element as `debug_format::element_path` spells it, which the server does not link, and an address as `LocatedAddress::text`: `src/tests/lsp/inline_value.rs` reads every offered value back from the debug symbols after a scan (a member's and a `VAR_EXTERNAL`'s in the instance, `THIS.` as the instance's path, an address alone, a METHOD's own names, which its outline lists, left out). An instance reads a global as its code reads the name, through a `VAR_EXTERNAL` or with none, and so does a watch typed by hand: the `TypeDesc::Struct` of an instance of the workspace's FUNCTION_BLOCKs, CLASSes and PROGRAMs carries an `InstanceDesc` (from `MirModule::workspace_instances`, kept out of `MirType`, whose size every MIR node pays), each `ContainerSym` gives its type (`ty`; a root handed to `collect_containers` gets its container past `MAX_CONTAINERS`), and `DebugInfo`'s resolvers put `Run.total`, the type having no field `total`, as the global `total` (`through_global`, typed through containers, arrays and pointers, no pointer read), unless `InstanceDesc::shadowed` lists it: a global whose name the POU's code reads as something else, which MIR asks of HIR's own resolution (`resolver::global_of_bare_name`, in `resolve_path_steps`' order; `NamesBeforeGlobals` skips a name no POU, METHOD or variable has). A STRUCT and a library's block carry no mark, and an address (`%MW4`) is no name. Inference records what each step names (`variable_of_path_expr`, `struct_element_of_path_expr`, the adjustments of an index or a `^`), which the handler reads rather than resolving a name again, and so do hover, the definitions, the references and the tokens (`ide_proto::hir_node::named_by_step`), a partial access typing the last step of a path as its slice.

### Error Code Categories

| Range | Category                 |
| ----- | ------------------------ |
| E00xx | Syntax                   |
| E01xx | Duplicates               |
| E02xx | Resolution               |
| E03xx | Type System              |
| E04xx | Initializers             |
| E05xx | Arrays                   |
| E06xx | Enums                    |
| E07xx | Subranges                |
| E08xx | Calls                    |
| E09xx | References               |
| E10xx | Visibility               |
| E11xx | OOP                      |
| E12xx | Control Flow             |
| E13xx | Type cycles              |
| E14xx | Configuration            |
| E15xx | Pragmas                  |
| L00xx | Lint pragmas             |
| L01xx | Linter Warning           |
| L02xx | Linter Info              |
| L03xx | Linter Hint              |

### AST Crate — Auto-Generated

The `crates/ast/` crate is **entirely auto-generated**. Do NOT manually edit `src/generated.rs`.

- The `build.rs` reads `crates/tree-sitter/src/node-types.json` and generates Rust types via `auto-lsp-codegen`
- `src/lib.rs` just registers the parser using `configure_parsers!` macro, mapping `"structured_text"` → tree-sitter LANGUAGE + `SourceFile` root
- To regenerate: modify `grammar.js` in `crates/tree-sitter/`, run `tree-sitter generate`, then `cargo build` in `crates/ast/`

### Tree-Sitter Grammar

The grammar (`crates/tree-sitter/grammar.js`, ~1900 lines) follows the IEC 61131-3 standard tables and defines:
- Top-level declarations: FUNCTION, FUNCTION_BLOCK, CLASS, INTERFACE, PROGRAM, TYPE, NAMESPACE, CONFIGURATION, USING
- Variable sections: VAR, VAR_INPUT, VAR_OUTPUT, VAR_IN_OUT, VAR_TEMP, VAR_GLOBAL, VAR_EXTERNAL
- Statements: assignment, IF, CASE, FOR, WHILE, REPEAT, RETURN, EXIT, CONTINUE, `__RAISE`, `__TRY … __CATCH … __FINALLY … __END_TRY`
- Expressions: arithmetic, boolean, comparison, path expressions, function calls, THIS/SUPER
- Type specifications: elementary types, structs, enums, arrays, subranges, references
- Error recovery: `ERR_*` rules for common mistakes
- Ladder diagram and FBD are stubs

## Testing Conventions

### Framework

- **rstest** — For test fixtures and parameterization
- **insta** — For snapshot testing (always inline snapshots with `@`)
- **cargo-nextest** — Test runner (used in CI and locally)

### Test Location

All integration tests live in `src/tests/`:
- `hir/` — Type checking, diagnostics, error reporting (~40 test modules)
- `lsp/` — LSP features: hover, document symbols, formatter, semantic tokens, inlay hints, implementations
- `completions/` — Completion items: body, head, call signatures, fly imports, field, using, query scope
- `codegen/` — WASM codegen + execution tests (compile IEC → MIR → wasm, run on the wasmtime harness): value passing, inout, retain bands, enums, strings, debug symbols, scheduling. Helpers (`compile_to_wasm`, `compile_to_mir_and_wasm`, `execute_wasm`, `TestPlc`, `compile_tests`, `run_tests`) live in `codegen/harness.rs`
- `mir/` — MIR structure/lowering assertions (exports, extern pragmas)
- `cli/` — the `rk` commands in-process: arguments, `rk env`, `rk fmt`, diagnostics and their output formats, the workspace and its watcher, a second front-end; builds (validation, the 4 GiB a module addresses, the stack, the same bytes from any folder, Std's test build naming none); `rk test` on its host (test blocks, filters, backtraces, `Std.Unit`'s assertions, what a test writes); a module wrapped into a component and run as a host runs it, with the build's WIT checks (`component.rs`), the console and stream reads, and a library's components beside the program (`beside.rs`). The binary itself is run by `crates/cli/tests/`: what `rk check`, `rk compile`, `rk bindgen` and `rk test` print and write, the output formats, a closed pipe
- `bindgen/` — rk-bindgen, one module per family of WIT types: each case's ST shown and taken by rk, and every import of its module checked against the canonical ABI's core type (`abi_mismatches`) and against the size of what the host writes (`short_results`); every interface of WASI's packages, read from WASI's repository, built into a component, Std's from its own WIT folder alone, and Std's files checked against WASI's repository (`wasi.rs`); a package of any namespace and a WIT folder with its `deps/` (`packages.rs`); generated declarations run on wasmtime (`runtime.rs`: the clocks, a wait, stdin copied to stdout, random numbers, the errors of WASI's sockets), and on a host of a test's own for a made-up package (`hosted`: wasmtime lays out each case of a variant and flags, and the generated code reads them back; a host gives back what it took, packed as values and in memory); on wasmtime's real sockets an address is bound, connected to and read back
- `dependencies/` — `[dependencies]`: resolution, archives, the global cache, the git client (against a scripted server and against `git http-backend`, which needs git installed), the workspace end to end, the standard library built in (`stdlib.rs`), and what differs by system (`platforms.rs`: the tests marked for Windows or macOS only run in CI)

Crates keep only in-crate `#[cfg(test)]` unit tests for crate-private machinery (e.g. `wasm_codegen`'s `graft.rs`/`builtins.rs`, `mir/src/memory.rs`).

### Standard Test Pattern (Diagnostics)

```rust
#[rstest]
fn my_test(mut with_db: RootDatabase) {
    let source = r#"
        FUNCTION fn1 : INT
        VAR
            x : INT;
        END_VAR
            x := 'hello'; // type error
        END_FUNCTION
    "#;
    assert_snapshot!(test_diagnostics(&mut with_db, &[source]), @r"
        [E0301] Error: type mismatch
        ...
    ");
}
```

Key helpers from `src/tests/utils.rs`:
- `with_db` — rstest fixture returning a fresh `RootDatabase`
- `with_config(db, section)` — give the database a `config.toml` holding `section` (`[addresses]`, `[settings]`), for a test in any folder; keep the folder it returns alive
- `add_sources(db, &[source1, source2])` — Parse and register multiple .st files
- `test_diagnostics(db, &[sources])` — Add sources → collect all diagnostics → render with ariadne (no color, ASCII charset) → return String
- `find_pou_with_name(db, file, name)` — Look up a POU by name
- `find_namespace_with_name(db, file, name)` — Look up a namespace by name

### Snapshot Conventions

- Always use **inline snapshots** (`@r"..."` or `@r#"..."#`)
- Empty snapshot `@r""` means "no errors expected" (valid code test). `test_diagnostics` then also lowers, emits and validates the workspace: an accepted program must compile
- Diagnostic snapshots include ariadne-rendered output with error codes, source annotations, and carets
- LSP feature tests use `assert_debug_snapshot!` for structured responses
- After modifying tests, run `cargo insta review` to accept/reject snapshot changes

### Test Naming

- `valid_*` — Tests that code is accepted without errors
- `invalid_*` — Tests that errors are correctly reported
- Descriptive names matching the scenario (e.g., `implicit_cast_int_to_real`, `recursive_struct_detection`)

## VSCode Extension

Located in `vscode/`:
- `package.json` — Extension manifest, language ID `iecst`, file extension `.st`
- `client/src/extension.ts` — Spawns the Rust LSP binary, creates language client
- `server/` — Rust LSP server binary (built with cargo)
- `syntaxes/st.tmLanguage.json` — TextMate grammar for syntax highlighting

Server binary resolution: always `<extension>/server/bin/vscode-lsp-server`
(`.exe` on Windows). There is no debug/release branch in the extension — the
F5 build task and packaging both copy the release binary to that path: the
debug build answers a first diagnostic pull on the stdlib in ~27 s where the
release one takes 0.2 s.

Standard library: built into the server binary as into `rk` (see `db::stdlib`
above), so the extension ships nothing for it and sets no variable. `rk env`
prints the folder in use and its origin, `bundled` or `env`.

## CI Workflows

All on GitHub Actions, under `.github/workflows/`. Every Rust job installs the
toolchain pinned by `rust-toolchain.toml` through the composite action in
`.github/actions/rust-toolchain` and caches with `Swatinem/rust-cache`.

| Workflow      | Trigger                                              | What it does                                                                                                                                                                                                                                                                       |
| ------------- | ---------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ci`          | Push to main, PR, manual                             | `test`: `cargo nextest run --workspace --profile ci` on Linux, macOS and Windows. `reproducible`: what `src/tests/cli/reproducible.rs` built on each host, the same bytes on all three. `clippy`: `-Dwarnings`. `rustfmt`: `cargo fmt --all --check`. `stdlib`: the stdlib's own suite. `notices`: `THIRD-PARTY-NOTICES` matches a fresh `cargo about` run. `site`: examples vs compiler, `diagnostics.json` freshness, Worker bundle. `spdx`: every Rust source under the AGPL starts with its SPDX lines |
| `tree-sitter` | Push/PR touching `crates/tree-sitter/**`             | `tree-sitter test` + `tree-sitter fuzz`                                                                                                                                                                                                                                            |
| `fuzzing`     | Daily at 02:00 UTC, manual                           | `cargo fuzz` runs the seven targets for an hour each on a corpus kept between nights; `triage` replays the crashes with `repro`, groups them in the run summary, and fails the run                                                                                                   |
| `codspeed`    | Push to main, PR                                     | Benchmarks under CodSpeed                                                                                                                                                                                                                                                          |
| `site`        | Push to main touching skills, crates, stdlib or site | Builds the website and deploys the Cloudflare Worker                                                                                                                                                                                                                               |

### What keeps a pull request away from the deploy

`site.yml` is the only workflow that names a secret, and it runs on push to
`main` and manual dispatch only — never on `pull_request`, and nothing anywhere
uses `pull_request_target`. GitHub withholds repository secrets from any run
started by a forked pull request, so the workflows that do run on pull requests
have nothing to leak. A pull request also cannot run its own edited copy of
`site.yml`: workflow changes only take effect once merged.

Two habits keep that true. Every third-party action is pinned to a full commit
SHA, because a tag is mutable by its owner and one of these actions runs in the
job that holds the Cloudflare token; `.github/dependabot.yml` bumps those pins
weekly so they do not rot. And `npm ci --ignore-scripts` means a package's
install script never executes in that job, nor on a pull request, where the
lockfile is whatever the contributor wrote.

Four things live in the GitHub UI and no file here can enforce them:

| Setting | Wanted |
| --- | --- |
| Actions → Fork pull request workflows from outside collaborators | Require approval for all outside collaborators |
| Actions → Workflow permissions | Read repository contents permission |
| Rules → the `main` ruleset | Block force pushes and deletions, require a pull request, require the `ci` checks |
| The `CLOUDFLARE_API_TOKEN` secret | Scoped to Workers Scripts: Edit, on this account only |

`SITE_URL` is a repository variable, not a secret, and is baked into the
sitemap, the canonical tags, `llms.txt` and the MCP server card. Nothing
validates it: a wrong value builds a clean site that points everywhere at an
address that does not exist.

## Key Dependencies

| Dependency     | Purpose                                                                                      |
| -------------- | -------------------------------------------------------------------------------------------- |
| `auto-lsp`     | LSP framework, Salsa integration, file management (custom fork at github.com/adclz/auto-lsp) |
| `salsa`        | Incremental computation framework (v0.26, must stay in sync with auto-lsp)                 |
| `tree-sitter`  | Parser generator, used via the grammar in `crates/tree-sitter/`                              |
| `topiary-core` | Tree-sitter-based code formatter engine                                                      |
| `ariadne`      | Pretty diagnostic report rendering (used in tests and CLI)                                   |
| `bon`          | Builder pattern macro                                                                        |
| `phf`          | Perfect hash maps (compile-time static maps)                                                 |
| `bitflags`     | For `Modifier` and `Visibility` flags                                                        |
| `compact_str`  | Small-string-optimized string type                                                           |
| `rustc-hash`   | Fast hash maps (`FxHashMap`)                                                                 |
| `ordermap`     | Insertion-order-preserving hash map                                                          |
| `rayon`        | Parallelism for workspace-wide operations                                                    |
| `fst`          | Finite state transducer (used in name resolution indexes)                                    |

## Important Notes

- The `salsa` version MUST stay in sync with `auto-lsp`'s salsa version (currently 0.26)
- rk writes each component's world itself (`component::world_text`, indented by two spaces as WASI's files are), the one WIT it generates, in memory only: it types the component, which carries the types of what it imports and exports, so no WIT is written beside it (a host's tools read them from the binary, `wasm-tools component wit`); a name spelled like a WIT keyword is written after a `%` (`component::KEYWORDS`). `component::tests::the_keywords_are_all_of_wit_parser_s` reads the keyword table of the wit-parser rk builds with, from the source cargo has (`cargo metadata --offline --filter-platform <host>`), so a wit-parser that adds a keyword fails until the list has it. wasm-tools' `wit-encoder` was weighed for this and left out: its keyword list lacks `map`, and it writes neither a world's docs nor a package path's parts escaped
- The Rust toolchain is pinned by `rust-toolchain.toml` (stable; rustup applies it automatically). Only the fuzzers need nightly (`cargo +nightly`)
- `crates/ast/src/generated.rs` is auto-generated — never edit it manually
- Tree-sitter grammar changes require running `tree-sitter generate` before rebuilding
- Insta snapshots use ASCII charset and no color for deterministic output across environments
- The `auto-lsp` dependency is pinned to a specific git revision — update both `auto-lsp` and `auto-lsp-codegen` together
