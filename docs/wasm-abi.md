# WASM ABI

A workspace compiles to one component, named after the project: `rk compile` writes `debug/plant.wasm` for the project `plant`, and `release/plant.wasm` with `--release`, in the workspace's build folder, in rk's cache (`rk env build`).
The component carries the types of everything it imports and exports, so rk writes no WIT beside it.
A host's tools read them from the binary: `wasm-tools component wit plant.wasm --out-dir wit/` writes them as WIT files, without their doc comments.

The component imports what its `{extern}` FUNCTIONs name: interfaces of packages, WASI's among them, and the host's own plain modules.
It exports the workspace's `{export}` FUNCTIONs, in an interface named after the project, and the control interface every component has, `rk:plc/control@0.1.0`, through which a host runs the PLC:

```wit
interface control {
    init: func() -> result<_, string>;
    run-task: func(task: u32, inputs: list<u8>) -> result<list<u8>, scan-error>;
    save-retain: func() -> list<u8>;
    restore-retain: func(retained: list<u8>);
    read-memory: func(ranges: list<range>) -> result<list<u8>, memory-error>;
    write-memory: func(address: u32, bytes: list<u8>) -> result<_, memory-error>;
    run-test: func(test: u32) -> result<test-state, test-error>;

    variant scan-error { raised(string), no-such-task }
    record range { address: u32, size: u32 }
    variant memory-error { outside-memory(u32), too-large, outside-variables }
    variant test-error { failed(string), no-such-test }
    enum test-state { passed, running }
}
```

- `init` writes the starting value of every variable. A host calls it once, before anything else. It never returns its error in this version: every starting value is a constant or a `REF()`.
- `save-retain` gives the retain area, to keep across a power cycle, and `restore-retain` gives it back after `init` on a warm start: the ranges the `retain-map` section lists, and nothing else, so what else the area holds keeps its starting value.
  After a trap, `save-retain` is refused like every call. The memory the trap left holds the retained values at the moment of the trap, the scan that trapped partly done, where `save-retain` gives them as a scan ended: a host reads them where its runtime keeps that memory (a core dump), each range of the `retain-map` section at its address, and chooses between them and its last save, or saves after every scan it cannot lose.
- `run-task` runs the task at that place in the `rk.schedule` section: `inputs` is copied into the input area, each program instance of the task runs, and the output area comes back.
  Every list a host passes, the inputs and the retain image included, lands in the module's scratch area first, below: one longer than that area traps, and a component that trapped takes no other call. A host calls it for each task the section says is due, in the order the section lists them. The `located-map` section says where each address is in the two lists.
- `read-memory` reads ranges of the memory between two scans, and `write-memory` forces bytes into the variables, at the addresses the `debug-symbols` section gives. Writing anywhere but the variables is refused, and so is a write that touches a constant. A read larger than the module's scratch area, below, is `too-large`: a host reads the ranges in parts.
- `run-test` runs the test at that place in the `test-manifest` section: a test FUNCTION whole, `passed` when it returns, or one cycle of a test FUNCTION_BLOCK, `running` until a cycle leaves its `DONE` TRUE. The block keeps its instance from one call to the next, and a host calls it again for its next cycle. A release build has no test.

No function of the interface waits.
An exception never leaves the component, where it would be a trap that stops the whole PLC: it comes back as the error of the result, `raised` with its message for a scan.
A host reads the message as text, so one that is not UTF-8, like a `STRING` cut inside a character, comes cut before its first byte that is not.

The WIT of the interface, with each case explained, is [crates/debug_format/wit/rk-plc/control.wit](../crates/debug_format/wit/rk-plc/control.wit).

A host can move a running program to a new instance of the same build with these functions alone.
It makes the new instance and calls its `init`, which calls no host function and makes no handle.
Then, for each range of the module's `move-map` section, it reads the bytes from the old instance with `read-memory` and writes them into the new one with `write-memory`, at the same address.
A range is 32 KiB at most, which one call of each takes whole.
What no range covers keeps its starting value: what is `{transient}`, such as a stream's ends, which name something in the old instance only, what the compiler keeps of a call of the host, and the constants.
No range holds a byte of a constant, which `write-memory` refuses: one write over all the variables is refused as soon as the program declares a constant.

The ranges are the addresses of the build that has the section: written into an instance of another build, they would land on other variables.
The new instance must read the same monotonic clock as the old one: a timer that is timing keeps the reading it started from, and on a clock that started over it would end late, by as long as the old clock had run.
A host keeps one monotonic clock for all the instances it moves a program between, not one for each instance.

The section also gives a word for each call of the host and each copy on a stream or a future that a move would cut, with the path of the block that makes it, and a host moves the program at a scan where every word is 0.
A call kept in a `{transient}` variable is not listed: it belongs to the old instance, and the new one starts it over, as a writer does with its read of the answer that comes when its stream ends.
Last, the section lists each resource whose handles the program keeps between scans, as WIT names it, `wasi:sockets/types@0.3.0#tcp-socket`, from the drop that lets go of them, with its `TYPE` and the cells that hold them: runs of `count` cells `stride` bytes apart, each a handle's number, 0 for none. A move starts those cells over, as any handle, unless the host hands the handles over too.
For each resource the component exports two functions, in an interface named after the project, `<project>-hand-over`, which no `{export}` FUNCTION is in, and the section names them: `hand-over-types-tcp-socket: func(numbers: list<u32>) -> list<tcp-socket>` gives up the old instance's handles of these numbers, and `take-back-types-tcp-socket: func(handles: list<tcp-socket>) -> list<u32>` gives the new instance's numbers for these handles, in their order.
The host reads the cells in the old instance, passes each number that is not 0 once, hands the handles it gets to the new instance, and writes each number taken back into every cell that held the old one.
A cell in a variable declared `{transient}` is not listed: that variable starts over, and its handles close with the old instance.
A write the reader never takes keeps its word set, and rk has no cancel for it: the component model's asynchronous cancel is behind a wasmtime option off by default, `wasm_component_model_more_async_builtins`, and a synchronous one traps on an end a copy waits on. A host that wants to move such a program lets go of its reading end, which ends the write: the writer's `ERROR` turns TRUE, and the word goes back to 0.

Inside the component, one core module does the work:

```schema
core module                         one for the workspace
├─ IMPORT
│  ├─ wasi:clocks, wasi:cli         what a timer, Std.Timers or Std.Console uses, all of it in debug
│  └─ {extern} FUNCTION             the host's, when you declare some
├─ EXPORT                           what the component calls
│  ├─ __init                        every POU's starting values, called first
│  ├─ Main$__body__                 a PROGRAM
│  ├─ C1$__scan__                   a program instance with connections
│  ├─ Filter$__body__               a function block a task runs
│  ├─ Scale                         a FUNCTION marked {export}
│  ├─ test_scale                    a {test}, in the debug profile only
│  ├─ test_valve$__test__           a {test} FUNCTION_BLOCK, a cycle per call
│  ├─ memory                        the module's own memory
│  └─ input_base, input_size        each band, see Memory bands
├─ INTERNAL                         what only the module calls
│  ├─ Motor$__body__                a function block a program calls
│  └─ Std.Math.SIN                  the stdlib, only what you call
└─ CUSTOM SECTIONS                  what a host reads
   ├─ rk.schedule                   the tasks
   ├─ retain-map                    what persists across a power cycle
   ├─ move-map                      what a new instance takes over
   ├─ located-map                   where each address lives
   └─ debug-symbols                 names, types and places
```

Everything the component calls is exported, everything else stays internal, the stdlib included: a release build only keeps what you call.

`__init` writes the starting value of every variable, in every POU.
Call it once, before anything else, then restore the retained values over it.

Each band is exported as a `_base` and a `_size`, see [Memory bands](memory-bands.md).

| ST | at a call boundary | in memory |
|---|---|---|
| `BOOL`, `SINT`, `USINT`, `BYTE` | `i32` | 1 byte |
| `INT`, `UINT`, `WORD` | `i32` | 2 bytes |
| `DINT`, `UDINT`, `DWORD`, `CHAR`, `TIME`, `DATE`, `TOD` | `i32` | 4 bytes |
| `LINT`, `ULINT`, `LWORD`, `LTIME`, `LDATE`, `LTOD`, `DT`, `LDT` | `i64` | 8 bytes |
| `REAL` / `LREAL` | `f32` / `f64` | 4 / 8 bytes |
| enum, subrange | the lane of its storage type | as its storage type |
| `STRING` | `(ptr, len)`, two `i32` | 4-byte length, then `capacity` bytes of UTF-8 |
| `STRUCT`, `ARRAY`, FB instance | `i32` pointer | laid out in place |
| `REF_TO T` | `i32` address; `NULL` is `0` | 4 bytes |

A value is aligned to its size, and a `STRUCT` or an instance lays its parts out in order, each at its own alignment, its size rounded up to the largest.
That is how the canonical ABI lays out a record: a `STRUCT` of scalars has the layout of the WIT record with the same fields.

Calling an export:

- `__init` first, `() -> ()`.
 
- A `PROGRAM` body takes its instance address and does not have a return type: `(i32) -> ()`.

- Everything lives in the module's memory, which it exports as `memory`; the first 16 KiB are reserved for the grafted builtins.

A `FUNCTION` marked `{export}` is a function a host calls, typed in WIT from its declaration.
The component exports them all in one interface named after the project: the project `Plant_A` exports `plant-a`.

A FUNCTION's name there is its namespaces' names and its own, in lowercase with each `_` written `-`, joined by `-`: `Motion.Scale_Axis` is `motion-scale-axis`.
`{export 'name'}` gives it another name, and two exports cannot have one (`E1513`).

Each `VAR_INPUT` is a parameter, named the same way, and the return type is the result:

| ST | WIT |
|---|---|
| `BOOL` | `bool` |
| `SINT`, `INT`, `DINT`, `LINT` | `s8`, `s16`, `s32`, `s64` |
| `USINT`, `UINT`, `UDINT`, `ULINT` | `u8`, `u16`, `u32`, `u64` |
| `BYTE`, `WORD`, `DWORD`, `LWORD` | `u8`, `u16`, `u32`, `u64` |
| `REAL`, `LREAL` | `f32`, `f64` |
| `CHAR` | `char` |
| `STRING` | `string` |
| `TIME`, `DATE`, `TOD` | `s32` |
| `LTIME`, `LDATE`, `LTOD`, `DT`, `LDT` | `s64` |
| enum, subrange | as the type it is stored as |

So this function, in the project `plant`:

```st
{export}
FUNCTION Scale : REAL
	VAR_INPUT
		raw: INT;
		gain: REAL;
	END_VAR
	Scale := raw * gain;
END_FUNCTION
```

is this export:

```wit
export plant: interface {
    scale: func(raw: s16, gain: f32) -> result<f32, string>;
}
```

A FUNCTION with `VAR_OUTPUT` returns a record, named as the function is with `-outputs` after it: each output, named as a parameter is, in the order they are declared, then the return value, named as the function is.
So this function:

```st
{export}
FUNCTION Measure : REAL
	VAR_INPUT
		raw: INT;
	END_VAR
	VAR_OUTPUT
		unit: STRING[8];
		clamped: BOOL;
	END_VAR
	unit := 'mbar';
	clamped := raw > 1000;
	Measure := raw;
END_FUNCTION
```

is this export:

```wit
export plant: interface {
    record measure-outputs {
        unit: string,
        clamped: bool,
        measure: f32,
    }
    measure: func(raw: s16) -> result<measure-outputs, string>;
}
```

A `VAR_OUTPUT` named as the function is would be a second field of that name (`E1513`), and a record named as another function of the interface would be a second item of that name, which the build refuses.

The result is what the FUNCTION returns, or the message of the exception that stopped it, cut before its first byte that is not UTF-8 as a scan's is.
An exception never leaves the component, where it would be a trap, and a trap stops the whole PLC.
What a host passes is checked the same way, before the FUNCTION runs:

- a `STRING` longer than its parameter is the error `a STRING passed by the host is longer than its parameter`;
- a value outside its parameter's subrange is the error `value out of subrange bounds`.

And so is what it gets back: a `STRING` that is not UTF-8 and a `CHAR` that is no character are the errors an import raises, below.

The component model passes values, not addresses.
So an export has no `VAR_IN_OUT`, `REF_TO`, STRUCT, ARRAY or instance, and takes 16 values at most, a `STRING` counting two (`E1509`).

A host function declared with `{extern 'module' 'name'}` is an import.
Its module and its name are written as WIT writes them, and rk converts neither (`E1512`):

- the module is a WIT name, like `modbus`, or an interface of a package, like `acme:modbus/rtu@1.0.0`;
- the name is a WIT name, lowercase words and digits joined by `-`, like `read-coils`.

The module says where the import's types come from:

- **A plain module**, a WIT name like `modbus`, is the host's own. rk types it in WIT from the declaration, as an interface the world declares itself.
- **An interface of a package**, like `wasi:clocks/monotonic-clock@0.3.0` or `acme:modbus/rtu@1.0.0`, keeps the types the package's WIT gives it. rk writes no WIT for it: a library ships the package's WIT, or carries the component that exports the interface and whose binary types it, see [Dependencies](dependencies.md). The build refuses an interface the program calls that no library ships or exports.

A plain module's import takes each `VAR_INPUT` as a parameter, and the return type is the result, or the record of the `VAR_OUTPUT` and the return type, named and typed as an export's are, except that an import returns no `STRING`.

So this declaration:

```st
{extern 'modbus' 'read-coils'}
FUNCTION ReadCoils : UDINT
	VAR_INPUT
		start_address: UINT;
		count: UINT;
	END_VAR
END_FUNCTION
```

is this import:

```wit
import modbus: interface {
    read-coils: func(start-address: u16, count: u16) -> u32;
}
```

Like an export, such an import has no `VAR_IN_OUT`, `REF_TO`, STRUCT, ARRAY or instance, and takes 16 values at most, a `STRING` counting two (`E1502`).

The host reads a `STRING` as text, so it has to be UTF-8, and a `CHAR` has to be a Unicode character.
Each call checks what it passes before the host is called:

- a `STRING` that is not UTF-8 raises `a STRING passed to the host is not UTF-8`;
- a `CHAR` that is a surrogate, or past U+10FFFF, raises `a CHAR passed to the host is not a character`.

A `__TRY` catches them like any exception, see [Exceptions](exceptions.md).
Unchecked, the component model would trap on them, and a trap stops the whole PLC.

In the core module, a `STRING` input is `(ptr, len)` and a scalar is its lane, as in the first table.
A record of one field is that field.
A record of two fields or more is written by the host at an address the call passes last: each field at the next multiple of its size, a `BOOL` and an 8-bit integer in one byte, a 16-bit one in two.

An import from a package's interface keeps the types its WIT gives it, in their core form: `VAR_INPUT` are the parameters, and the `VAR_OUTPUT` and the return type the result, as above.
A record of scalars comes back in `VAR_OUTPUT`, one for each of its fields in their order.
The system clock's `now` is imported this way, with `seconds: LINT` and `nanoseconds: UDINT`, and the zone's `utc-offset` with `is_some: BOOL` and `value: LINT`: its `option<s64>` is laid out as a record of a byte that says whether the value is there, then the value.
A host that has no value writes the byte alone, and the call clears the record's place before the host is called, so `value` is then zero.
The standard library's WASI declarations are written by `rk bindgen` from the WIT the standard library ships, in `stdlib/generated/`, and only the standard library reaches them. A library calls any package's interfaces the same way, see [Dependencies](dependencies.md).
They give each record a `STRUCT` of its fields, and each variant whose cases hold values a `STRUCT` of its case, `kind`, and of what each case holds.
WASI's `instant` is `Wasi.Clocks.SystemClock.INSTANT`: `NOW()` returns one, filled from the outputs of its import, `NOW_RAW`, and `UTC_OFFSET(when := instant, is_some => known, value => offset)` passes its fields one by one.
A variant, and a result with a value and an error, are not laid out as a record: the values of all the cases share one place.
Such a result is declared as `LWORD` outputs, which hold its bytes as the host wrote them, 8 to a word, and code `rk bindgen` writes reads each value out of them: `failed := w0.%X0`, then `error := BYTE_TO_USINT(w0.%B4)`.
A call that is not async declares two of them at least, since the canonical ABI returns one value as it is.
A variant passed in goes the other way: the code `rk bindgen` writes packs its case and what the case holds into words the import takes, the values the canonical ABI flattens it into, or, past 4 values in an async call, the bytes of the tuple the parameters are laid out in.
A string that comes back is written by the host straight into a `STRING` of the caller's, which the import declares as its one `STRING` `VAR_IN_OUT`, of any length: the time zone's `iana-id` is `IANA_ID(value := zone, is_some => known)`.
That `VAR_IN_OUT` is no parameter of the import: the call tells the host to write its string there, and empties it first, so it is empty when no string came.
A string longer than the `STRING` raises `a string the host gave is longer than its STRING`, and leaves it empty.
A string in an error, or in a variant's case, is a text, which the import declares as its first `STRING` `VAR_OUTPUT`: the call tells the host to write it into the `STRING` the output is bound to, `error.other` for a WASI error code, and one longer than that `STRING` is cut to fit, before the character its last byte would split, instead of raising.
A list that comes back is written into arrays of the caller's, which the import declares as its `ARRAY[*]` `VAR_IN_OUT`s of any length, one for each field of an element: the preopened directories are `GET_DIRECTORIES(item0 := handles, item1 := paths, count => n)`.
The host writes a list of scalars into its array itself, and each string of a list into its element of a `STRING` array; the scalar fields of a list of records are copied into their arrays once the call returns.
A list longer than one of its arrays raises `a list the host gave is longer than its array`.
A list of bytes passed in is an array of the caller's too, `ARRAY[*] OF BYTE`, and a `count` of its first elements that go: UDP's send is `send(self := socket, data := frame, count := 6, ...)`, whatever the frame's length.
The import takes what the canonical ABI passes for a list, the elements' address, a `REF_TO BYTE`, and their number; the code `rk bindgen` writes checks the count against the array first, and raises `a list passed to the host is longer than its array` past it.
The host reads the bytes when the call starts, an async call's too, so the array is free again once the call that started it returns.

A module's memory is as large as it is built, and never grows.
What a host passes, and what an import gives past the buffers of the call, lands in a scratch area the build sizes: the largest of what one call takes, then the largest `STRING` or list the program declares and 64 KiB more.
A string or a list too long by up to that much raises as above; one longer still traps.

A `REF_TO` input is an address, where a record can come back too, or where a list passed in starts.
A STRUCT, an ARRAY or an instance input is refused (`E1502`): it would go as an address into rk's own layout, which no function of a WIT reads.

A host function WIT declares an `async func` is imported by a FUNCTION_BLOCK, with `{extern async 'module' 'name'}`, and so are a stream's read or write and a future's read (below).
`async` says how the import is lowered, as the component model's `[async-lower]` prefix does for calls and copies alike: its call returns at once, and its end comes later, as an event the block checks for.
A scan never waits for it: each call of the block takes the operation one step, starting it when none is running and checking it otherwise.

```st
{extern async 'wasi:clocks/monotonic-clock@0.3.0' 'wait-for'}
FUNCTION_BLOCK WAIT_FOR
	VAR_INPUT
		how_long: LTIME;
	END_VAR
	VAR_OUTPUT
		DONE: BOOL;
	END_VAR
END_FUNCTION_BLOCK

PROGRAM Main
	VAR
		wait: WAIT_FOR;
		ticks: DINT;
	END_VAR
	wait(how_long := LT#100ms);
	IF wait.DONE THEN
		ticks := ticks + 1;
	END_IF;
END_PROGRAM
```

- The block's `VAR_INPUT` are the call's parameters, read when the call starts. While the call runs, a call of the block leaves them as they are: it evaluates what it passes, and drops it.
- Its `DONE : BOOL` is its own and no part of the function's signature (`E1514`). It is TRUE in the call of the block that saw the call finish, and FALSE in every other.
- Its other `VAR_OUTPUT` are the fields of the result, written when the call finishes, as an `{extern}` FUNCTION's are.
- A block that is not called leaves its call running, and the next call of the block sees it finish before it starts another.
- The block is its call: it has no statements, METHOD, EXTENDS or IMPLEMENTS (`E1502`).

The host writes the result into the block's instance at a later scan, so the instance lives in a PROGRAM, a FUNCTION_BLOCK or a VAR_GLOBAL, never in a FUNCTION's or a METHOD's variables or a VAR_TEMP (`E1515`).
A FUNCTION can still call one it does not hold: the caller's, handed over as VAR_IN_OUT, or a global's, through VAR_EXTERNAL.
REQ, BUSY or any other control a block's users need is written in ST, by a block that calls it.
A call that has started cannot be cancelled: the component model's cancel needs a flag wasmtime has off by default.

For a function of a package's interface, the build checks the declaration against the package's WIT: `{extern async}` names an `async func`, and a plain `{extern}` a `func`, whose call a scan cannot wait for.
The build also checks that the interface has the function, and names the declaration when it does not.
It checks too that the outputs hold what the host writes in memory, a result past a call's values or a future's value: a declaration with too few would let the host write past them, over the variables that follow.
For a plain module, the WIT rk writes declares an `async func`, its result the record of the block's `VAR_OUTPUT` but `DONE`.

In the core module, the block's call is the import lowered async, `[async-lower]wait-for`: the parameters, or past 4 values the address of a tuple of them, then the address the result is written at, and a word back, the call's state and handle.
The block checks the call with the component model's built-ins, imported from `$root`: `[waitable-set-new]`, `[waitable-join]`, `[waitable-set-poll]`, which never waits, and `[subtask-drop]`.
A host that implements an async function asynchronously runs the component through wasmtime's async API, `instantiate_async` and `call_async`; the control interface's functions stay synchronous.

An import from a package's interface may be a resource's function, under the name WIT gives it: the constructor `[constructor]R`, a method `[method]R.f`, whose first parameter is the handle it is called on, and a static function `[static]R.f`.
A handle is a `UDINT`, and `[resource-drop]R`, an `{extern}` FUNCTION taking one, lets go of a handle the host gave (`E1516` otherwise).
`rk bindgen` names one type per resource, `TYPE {transient} TCP_SOCKET : UDINT; END_TYPE`, and declares each handle with it: a declaration says which resource it takes or gives.
Its drop, `TCP_SOCKET_DROP`, sets each variable of `TCP_SOCKET` kept between scans that holds the handle to 0 (`rk.forget`, see [Pragmas](pragmas.md)), then lets go of it through a `PRIVATE` import, `TCP_SOCKET_DROP_RAW`: the instance gives a number it got back to the next handle it makes, which a variable still holding it would name.
A function that gives the host a handle to own does the same before its call, which its `FUNCTION` makes through a `PRIVATE` import: an `own<R>` parameter, or the reading end of a stream or a future, as `write-via-stream` takes one, whole or inside a record, a tuple, an option, a result or a variant. One inside is forgotten when the call passes it: the case the variant's kind names, the value of an option that holds one. Before, since what the call gives back, an output written into the caller's variable, may take the number it frees. A `borrow<R>`, a method's `self` among them, stays the program's and is not forgotten. An `async func`'s block does it as a call starts, through a `PRIVATE` `FUNCTION`, `<NAME>_FORGET`, and passes the call a copy: the calls of the block that check the call under way forget nothing, and what they pass goes to no call. Once the call has started, the block sets its import's input to 0, since the host owns the handle from then on.
Only a package's interfaces have resources: a plain module's WIT is written from its declarations, which make none (`E1512`).
The build checks that the package's WIT declares the function, or the resource a drop names.

Such an import may also be a stream's or a future's built-in, under the name of the function whose type has the stream: `[stream-new-0]write-via-stream` makes the stream of `write-via-stream`'s type, and `[stream-drop-readable-0][method]descriptor.read-via-stream` drops the reading end a method made.
The number counts the streams and futures of the function's type from 0, its parameters first, as wit-component counts them, and the build checks that it names one of the built-in's kind.
A built-in that returns at once, a stream's or a future's `new` or one of their drops, is an `{extern}` FUNCTION.
A `new` declares the two ends it makes, a `UDINT` `VAR_OUTPUT` each, the reading end first, and no return type (`E1516`).
A stream's write waits for the reader, so it is an `{extern async}` FUNCTION_BLOCK, `[stream-write-N]f`: it takes the stream's writing end, a `UDINT`, and the bytes, a `STRING` whose length is passed as it is, unchecked, or where they are, a `REF_TO BYTE`, and how many, a `UDINT`, and after `DONE` gives how many went, a `UDINT`, and whether the reader left, a `BOOL` (`E1516` otherwise).
The bytes a reference points at are read where they are while the write runs, so they stay there, unchanged, until `DONE`: a block that writes from an array of its own keeps them so.
Its call is a copy into the stream, which ends when the reader has taken some of the bytes or left: the block waits on the stream's end as it would on a call.
The host reads the bytes from the block while the copy runs: a call made then checks the copy, and leaves the bytes as they are, whatever it passes.

A stream's read, `[stream-read-N]f`, is the write the other way: an `{extern async}` FUNCTION_BLOCK that takes the stream's reading end, a `UDINT`, and after `DONE` gives the bytes, how many came, a `UDINT`, and whether the writer left, a `BOOL` (`E1516` otherwise).
The bytes land in a `STRING`, whose length becomes how many came, or in an `ARRAY OF BYTE` of one dimension, a byte an element: either holds what a read takes at most, and the host writes into it while the read runs, so the bytes are whole in the call where `DONE` is `TRUE`.
A stream of a resource's handles is read the same way into an `ARRAY OF UDINT` of one dimension, a handle an element, each one the program's own to drop: a listening TCP socket hands over the connections it accepts in one, the stream `listen` gives.
The host writes each element as wide as the stream's own, so the build checks that the buffer holds what the stream carries, bytes or handles; a stream of anything else is read or written by no block yet.
A future's read, `[future-read-N]f`, takes the future's reading end and gives after `DONE` the fields of its value, laid out as an async call's result is; a future's writer gives its value before it lets go, so a read always gets one.
A future is a value, not a call: the function that gave it has returned, often with a stream beside it to read while the work runs, and the program reads the future when it wants, passes it on, or drops it, where a call that has started is followed to its end.
A future's write is not imported yet (`E1516`).

`rk bindgen` writes a type's built-ins for the ways the interface's functions pass it: its `new`, its writes and the drop of its writing end when a function takes one from the program, its reads when a function gives one to the program, and the drop of its reading end either way.
Each drop forgets the end first, as a resource's drop does: each variable of the end's `TYPE` kept between scans that holds it is set to 0, then a `PRIVATE` import, `BYTES_STREAM_DROP_READABLE_RAW`, lets go of it.
Beside these imports, `rk bindgen` writes two blocks in ST that manage an end for the program.
A future's `_GET`, `U32_FUTURE_GET` for a `future<u32>`, reads the future and lets go of its reading end in the call that sees `DONE`, setting the handle, an input and output, to 0: a later call does nothing.
A stream of bytes that a function takes from the program has a `BYTES_STREAM_WRITER`, which makes the stream at its first call and gives `readable` to hand to the function, writes `IN` on a rising edge of `REQ`, handing over the rest when the reader takes a part, and lets go of the writing end on a rising edge of `CLOSE`, once no write is under way.
A function that takes such a stream has a writer of its own, `WRITE_VIA_STREAM_WRITER` for `write-via-stream`, which holds both: at the first rising edge of `REQ` it makes the stream and calls the function with its reading end and with its other inputs, and writes as the stream's writer does.
A `func` that answers with a future or nothing is called once, and its future read with its `_GET`, the writer keeping its value; a future no read gives back is let go of unread.
The call of an `async func` is started the same way and its block called until it returns, once, the writer keeping its result.
When what it keeps is a `result`, an error turns the writer's `ERROR` TRUE and its value is `ERRORID`, as a stream the reader left does: `WRITE_VIA_STREAM_WRITER` gives the `error-code` of the `result<_, error-code>` that `write-via-stream`'s future holds.
A function that gives a stream of bytes, alone or in a tuple beside a future, has a reader, `READ_VIA_STREAM_READER` for stdin's `read-via-stream`: at the first rising edge of `REQ` it calls the function, then reads what comes at each rising edge with the stream's read into a STRING, `OUT`; once the stream has ended a request is done at once, `OUT` empty, and the reader lets go of the reading end once the writer left, or on a rising edge of `CLOSE`.
Its future is read with its `_GET`, as a writer's is.
`CLOSE` holds from the first call on: before any request it keeps the stream from opening, and a writer's request after it is an error, a reader's done at once with nothing.
A writer's `ERROR` stays TRUE until the next request, which turns it TRUE again when the stream cannot open: after `CLOSE`, and in the same instance of the component once the reader went or the function's answer was an error. A reader's, from a read a new instance cut, lasts until a request opens the stream again.
Each end of a stream or a future is of a `TYPE` of its own, marked `{transient}` as each resource's type is: `BYTES_STREAM_READABLE` and `BYTES_STREAM_WRITABLE` for a `stream<u8>`, `RESULT_FUTURE_READABLE` for a `future<result<_, error-code>>`, declared in the namespace of the interface whose functions take or give it, the second of two that would share a name numbered, `RESULT_FUTURE_READABLE_2`.
It converts to no other type and has no parts, so a handle stays in a variable of its `TYPE`, and a handle inside a result or a variant crosses its word through a `PRIVATE` helper the interface has for its `TYPE`, a `{wasm}` body: `DWORD_TO_TCP_SOCKET` reads one, `TCP_SOCKET_TO_DWORD` packs one.
Each interface has its own: an end one interface gives is not passed to another's function, though WASI allows it, stdin's stream to stdout's `write-via-stream` for one; a `TYPE` for each end of a WIT type, shared by the interfaces, would allow it.
What a writer or a reader knows of its stream, its ends, whether it opened it and the reader of its future, is `{transient}`, so a new instance of the component starts it over, see [Pragmas](pragmas.md).
The block opens a stream again at the next rising edge of `REQ`, unless `CLOSE` ended it; a request under way when the instance changed ends with `ERROR`, and is not made again on its own.
Each writer and reader has an array form beside it, for bytes that are no text: `WRITE_VIA_STREAM_ARRAY_WRITER` writes the first `COUNT` bytes of an `ARRAY[*] OF BYTE` passed as `IN`, whatever its bounds, from a reference to them, so the host reads them in place and they stay as they are until `DONE`; a `COUNT` past the array raises. The writer keeps the array past its call, so a call's own array, a FUNCTION's or a METHOD's variable or a `VAR_TEMP`, cannot be lent to it (`E0903`). `READ_VIA_STREAM_ARRAY_READER` reads into `OUT`, an `ARRAY[0..8191] OF BYTE`, and gives how many came in `COUNT`.

The clocks a module imports are WASI 0.3's, in their core forms, and the host provides them:

| Import | Signature | What it does |
|---|---|---|
| `wasi:clocks/monotonic-clock@0.3.0` `now` | `() -> i64` | nanoseconds of a clock that never goes back |
| `wasi:clocks/system-clock@0.3.0` `now` | `(i32)` | writes at the address the seconds since 1970-01-01 UTC as an `s64`, negative before, then the nanoseconds as a `u32` |
| `wasi:clocks/timezone@0.3.0` `utc-offset` | `(i64, i32, i32)` | takes an instant as its seconds and nanoseconds, and writes at the address whether the host has a zone, in one byte, and if it has, 8 bytes on, the nanoseconds the zone is east of UTC at that instant |

The time zone is still unstable in WASI 0.3, `@unstable(feature = clocks-timezone)`: a host has it only with that feature on, and its signature can change in a 0.3 release.
A build imports the functions the program calls, in debug as in release: a host provides those, and a host that has no zone still defines `utc-offset` for a program that reads it, answering that it has none, or the module does not instantiate. Where the monotonic clock starts is the host's choice, as WASI leaves it.

[`Std.Console`](console.md) writes to WASI 0.3's standard output and error, `wasi:cli/stdout@0.3.0` and `wasi:cli/stderr@0.3.0`, through the declarations `rk bindgen` writes for them.
Each is one function, `write-via-stream`, which takes a stream of bytes.
A block makes its stream at its first request, hands the reading end to the host, keeps the other end, and writes to it with the component model's stream built-ins:

| Import, beside `write-via-stream` | Signature | What it does |
|---|---|---|
| `[stream-new-0]write-via-stream` | `() -> i64` | a stream of bytes: its reading end in the low half, its writing end in the high half, which the call writes into the FUNCTION's two outputs |
| `write-via-stream` | `(i32) -> i32` | hands the reading end to the host, which answers with a future the module gives up |
| `[future-drop-readable-1]write-via-stream` | `(i32)` | gives that future up |
| `[async-lower][stream-write-0]write-via-stream` | `(i32, i32, i32) -> i32` | hands `len` bytes at `ptr` to the writing end, and returns at once |

A component's host provides all four by providing WASI's command line interfaces, as wasmtime-wasi does.
A scan never waits for a write: one the host has not taken stays pending in the block, `BUSY`, and a later scan sees it end.
The host's side of the stream runs while the host calls the component through wasmtime's async API; a synchronous call hands over only what the host takes within it.

Each output's stream is made and written, and its future read, with the built-ins named after its own `write-via-stream`, through its interface's `WRITE_VIA_STREAM_WRITER`. The built-ins come from the component model, not from the host: a release build that writes only to the standard error imports only that interface. A debug build imports both.
