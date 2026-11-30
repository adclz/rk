# Pragmas

Only these exist. Any other text in braces is refused (`E1510`),
so `{attribute '…'}` from other toolchains cannot be copied in.
A known pragma where it has no place, such as `{export}` inside a `VAR` section, is a syntax error.

- `{test}` marks a `FUNCTION` the test runner calls once, or a `FUNCTION_BLOCK` it calls once per cycle until its `DONE` output is TRUE, see [Tests](tests.md).

- `{once}` marks a `FUNCTION`, `FUNCTION_BLOCK` or `METHOD` that should be called at most once per body.

- `{must_call}` marks a `FUNCTION_BLOCK` whose every instance is to be called, at every scan. An instance never called is `L0006`, one called only inside a branch or a loop is `L0007`.

- `{transient}` before the names of a declaration, `{transient} stream : UDINT;`, or before the name of a `TYPE`, marks a value that belongs to the instance of the component running the program, such as a handle the host gave it. It is never retained, in a `VAR RETAIN` section or a retained instance too: after a warm start it holds its starting value, and so it does when a host moves the program to a new instance (the `move-map` section, see [WASM ABI](wasm-abi.md)). Every variable of a `TYPE` marked transient is transient, and a value of such a `TYPE` converts to no other type, nor any other type to it (`E0301`): it takes the literal `0`, no handle, and compares with `0` and with its own type, and it has no parts and takes no operator but a comparison: a partial access of it, `socket.%D0`, is `E1431`, and `socket + 1` or `NOT socket` is `E0305`. A `{wasm}` body is the one way its bits cross, as the helpers `rk bindgen` writes move a handle through the words of a result. A variable marked itself holds a value of its declared type, and copying it whole into a variable that is not transient is `L0133`. A `FUNCTION`'s or a `METHOD`'s variable and a `VAR_TEMP` keep nothing between scans, a `VAR_IN_OUT` and a `VAR_EXTERNAL` name a variable declared elsewhere, which is the one to mark, and a constant holds the value the program was built with: none of them can be marked (`E1518`).

- `{warn = 'message'}` and `{info = 'message'}` attach a diagnostic to every call site of the POU.

- `{allow 'rule' 'rule'}` silences lint rules: above a POU for the whole POU, as a statement for the next statement.


- `{export}` marks a `FUNCTION` a host can call, under its own name or under the one `{export 'name'}` gives, see [WASM ABI](wasm-abi.md).

- `{extern 'module' 'name'}` declares a `FUNCTION` as a WASM import; the declaration is the signature, typed in WIT, see [WASM ABI](wasm-abi.md).

- `{extern async 'module' 'name'}` declares a `FUNCTION_BLOCK` as a WASM import lowered async, what a scan does not wait for: the call of an `async func`, a stream's read or write, or a future's read. Each call of the block takes it one step, until `DONE`, see [WASM ABI](wasm-abi.md).


- `{wasm 'instruction' (params a b) (result r)}` is a statement that emits one WASM instruction on the named operands. `{wasm 'rk.forget' (params handle)}` is rk's own: `handle` is an integer value of a `TYPE` marked `{transient}`, read once, and each variable of that `TYPE` kept between scans that holds the same number is set to 0. `rk bindgen`'s drop of a resource does it before letting go of the handle, a function before the call that gives the host one, and an async function's block as the call starts (`E1507` for any other operand).
