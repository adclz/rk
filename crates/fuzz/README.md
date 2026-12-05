# IEC ST Compiler Fuzzer

Fuzzing infrastructure for testing the IEC ST compiler using [libfuzzer](https://llvm.org/docs/LibFuzzer/).

## Targets

- **fuzz_compiler** runs the whole pipeline: check, lint, lower, emit, validate, run.
- **fuzz_formatter** checks that the formatter's output parses, is stable, and means what the input meant.
- **fuzz_incremental** replays an edit the way the editor sends it, and compares the result with a fresh build.
- **fuzz_semantics** writes a well-typed program from the fuzzer's bytes, works out what it must compute, and checks that the compiled module computes it.
- **fuzz_ide** sends every language server request at positions spread over the input.
- **fuzz_reproducible** builds each input a second time, from other folders and with CRLF line endings, and compares the two modules.

> [!NOTE]  
> The parser and lexer are fuzzed separately through the tree-sitter CLI (via `tree-sitter fuzz`[https://tree-sitter.github.io/tree-sitter/cli/fuzz.html]).

The nightly [fuzzing workflow](../../.github/workflows/fuzzing.yml) runs each target for an hour.

## Quick Start

### Generate Corpus

```bash
cargo run --release -p rk-fuzz --bin corpus_gen -- \
  crates/tree-sitter/test/corpus stdlib crates/doc/examples docs skills src/tests \
  crates/fuzz/corpus/fuzz_compiler
```

### Run Fuzzer

The targets are built with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz), which instruments them for coverage.
A plain `cargo build` gives libFuzzer nothing to steer by.

```bash
cargo +nightly fuzz run --fuzz-dir crates/fuzz --debug-assertions fuzz_compiler \
  crates/fuzz/corpus/fuzz_compiler -- -max_total_time=1800 -dict=crates/fuzz/st.dict
```

> [!WARNING]
> The ASan build covers the whole workspace, wasmtime included, and needs a lot of memory.
> Prefer the nightly workflow to a local run.

### Reproduce a Crash

`repro` runs every oracle on files or directories, on the stable toolchain, and names the one that fails:

```bash
cargo run -p rk-fuzz --bin repro -- crates/fuzz/artifacts/fuzz_compiler/crash-...
cargo run -p rk-fuzz --bin repro -- --only format my_test.st
```

It also tells you how far the compiler got (rejected by check, or compiled and ran).
Use it to check a hypothesis: write the program that should break the compiler and run it.

## What Gets Tested

- **Lowering**: a source `rk check` accepts must lower to MIR.
- **Wasm validation**: the module validates against the features rk claims.
- **Custom sections**: every section decodes at the current version, and the retain and located maps lie inside their bands.
- **Execution**: the module instantiates and runs `__init`, a few scans and its `{test}` and `{export}` functions under a fuel budget. An out-of-bounds access, an `unreachable` or a stack overflow is a bug; a RAISE or a division by zero is not.
- **Formatter**: the output parses, formatting twice changes nothing, and an accepted program keeps its diagnostics.
- **Spacing**: written again with no space where two tokens stay two, a program parses to the same tree. A token read by its context fails it: in a CASE body, `x+1` was read as `x` and the signed literal `+1`. `fuzz_formatter` checks it on every input, `fuzz_semantics` on every program.
- **Incremental**: after the edit, the text, the syntax tree, the diagnostics (positions included) and the emitted module match a fresh build.
- **Semantics**: after two scans, every variable, array element, struct field and FB member holds the value the program's header gives, read back through the debug symbols. The programs use integers, REAL, LREAL, BOOL, STRING, arrays of one and two dimensions, `ARRAY[*]` parameters, structs, references, function blocks with methods, interfaces, classes with inheritance, `__TRY` blocks with a `__CATCH` and a `__FINALLY`, and constants of a POU, of the configuration and of a namespace, named bare, qualified or through `USING`, read whole, by field, by element or by bit. Integers wrap at their width after each operation, as [Math operations](../../docs/math-operations.md) says, and a string is cut to its capacity, as [Strings](../../docs/strings.md) says. Now and then an addition or a subtraction is written with no parentheses and no space, `v := a-5;`. A struct's start value gives its fields by name, in order with `()` keeping a field's default, or in order then by name.
- **Language server**: no request panics, every range and position in a response lies inside the document, a `selectionRange` lies inside its `range`, semantic tokens are sorted, apart and within their line, a completion edit is one line around the cursor, and a rename's edits each replace the same name, without overlapping.
- **Reproducible builds**: a source `rk check` accepts is built a second time, with the workspace and the library in other folders, whose paths hold a space and an `ü`, and with every line ending CRLF, as a Windows checkout writes them. The two modules must be the same bytes. A finding names the change that makes the difference, each tried alone, and the section where the bytes first differ. The fuzzers run on Linux only: the `reproducible` job of [ci.yml](../../.github/workflows/ci.yml) compares the builds of Linux, macOS and Windows.
- **Assertions**: the targets build with debug assertions, so the compiler's own `debug_assert!`s are oracles too. One checks that an initializer `rk check` passes drops no value: each value written reaches what MIR gets, once each time a repetition writes it. `((x := 5))` passed the checks with its 5 dropped.

For a `fuzz_semantics` crash file, add `--generated` to `repro`: it writes the program again and prints it. Add `--print` to only print it.
Add `--isolate` to run each input in its own process, so a stack overflow is reported instead of ending the run.

## Findings

- **`findings/`** holds the open bugs, one reproducer each, named `<oracle>--<what>.st`.
- **`regressions/`** holds the fixed ones.

`src/findings.rs` checks that every open finding still fails the way its name says, and that every regression passes.
When you fix a bug, its test fails and tells you to move the file to `regressions/`.

## Corpus

`corpus_gen` takes every piece of ST in the repository: the tree-sitter tests, the standard library, the `iecst` fences of the docs and examples, and the programs in the Rust tests.
The codegen tests' programs compile and run, so they are the seeds that reach the code generator.
`fuzz_semantics` reads no ST: its input is the choices its generator makes, and `corpus_gen` writes it 64 strings of bytes instead.
The seeds an earlier run left in the directory are removed first.
A seed the directory already holds is not written again, and a source over 4 KB is left out, or removed if an earlier night kept it.

The nightly run replays the kept corpus before it mutates anything, and that replay is taken from the hour.
The run summary says how long it took, warns past half of it and fails when nothing was fuzzed.

## References

- [libFuzzer Documentation](https://llvm.org/docs/LibFuzzer/)
- [Rust Fuzzing Book](https://rust-fuzz.github.io/)
