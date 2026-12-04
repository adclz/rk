---
name: cli-test
description: Compile a workspace and run its {test} FUNCTIONs and FUNCTION_BLOCKs with `rk test`. Use when asked to run tests, verify a change, or narrow a run to one test.
---

> **Output format.** Every `rk` command takes `--output-format full|concise|json-lines`.
> - `full` is the human report
> - `concise` one line per diagnostic (`FILE:LINE:COL: severity[CODE]: message`)
> - `json-lines` one JSON object per line
> The exit code is the same either way.

## Summary

Runs every FUNCTION marked `{test}`, once, and every FUNCTION_BLOCK marked `{test}`, cycle by cycle until a cycle leaves its `DONE` TRUE.
Writing them is the `programming-tests` skill.

The tests run on the component of the workspace, the way a host runs it: it is left in the workspace's build folder, in rk's cache, as `test/<project>.wasm`.
`rk env build` prints the folder; nothing is written in the workspace.
That build tells `rk test` where each raise is, so a failure is reported with the calls in progress, and no other command writes it.
The clocks are WASI's, as wasmtime gives them, and the time zone is the machine's.

The components of the libraries the workspace calls go beside it, in `components/`, and run beside it, as a runtime runs them: each started for each test, in a store of its own, with the same WASI 0.3.
A trap in one fails the test that called it, named after its library: `trapped in the component of 'drives': …`.
An import of a component that `rk test` does not give traps only when the component calls it.

Exit code is `0` when all passed, `1` otherwise.
That same `1` is also a workspace that failed to compile, so read the output to tell the two apart.

```console
    FAIL [611.8ms] failing
    PASS [502.9ms] passing
────────────────────────────────────────────
 Failures:
    FAIL failing (main.st:7): assertion failed:
────────────────────────────────────────────
 Summary [  1.18s] 2 tests run: 1 passed, 1 failed
```

Assertions are `Std.Unit`'s `ASSERT`, `ASSERT_EQ` and `ASSERT_NEQ`, taking `value` and `target`.
They raise, and that is what fails a test.
They need the standard library: if `rk env stdlib` prints nothing, the run stops at `E0201` before any test executes.

## Usage

`[TEST_NAME]` Run the test of this name, in any case: the name `rk test` prints.
A namespaced test is named by its path, `Ns1.Ns2.TestName`, and a namespace's name runs every test inside it: `rk test Ns1` runs those of `Ns1.Ns2` too.
An overloaded test FUNCTION is named with its signature, `check$:INT`, and its name alone, `check`, runs every overload.
A test comes before a namespace of the same name, which the name of a test runs alone.
A name that selects no test fails the run: a part of a name selects nothing.

`--timeout <TIMEOUT>` How long one test may run, e.g. `30s`, `500ms`; 5 s by default.
Each call of a test has that time to return, and a test FUNCTION_BLOCK that time to set its `DONE`: one still running then fails with the number of cycles it ran.
A test waiting out a timer legitimately runs long; one that never returns must not hang the run.

`--workspace <WORKSPACE>` Workspace path, `.` by default.
