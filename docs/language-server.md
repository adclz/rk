# Language server

rk's language server answers the requests of the Language Server Protocol, and two messages of its own, named `rk/…`, for what the protocol has no message for.
The VS Code extension starts it, and any other client can send or receive these messages as it does the protocol's own.
This page also describes rk's answer to one request of the protocol, `textDocument/inlineValue`, which an editor reads values by.

## `rk/tests`

A request from the client: the tests `rk test` runs, so that an editor lists them, and runs one by its name, without reading the files itself.

Its params name a document, or none:

```json
{ "textDocument": { "uri": "file:///plant/valves.st" } }
```

With a `textDocument`, the answer is the tests that document declares, in the order it writes them.
A document the workspace does not hold, a library's or one outside the workspace's folder, has none.
With no params, or no `textDocument`, it is the tests of the whole workspace: file by file in the order of their URIs, and each file's in the order it writes them.

```json
[
  {
    "name": "Plant.test_valve",
    "kind": "functionBlock",
    "uri": "file:///plant/valves.st",
    "range": { "start": { "line": 5, "character": 0 }, "end": { "line": 9, "character": 18 } },
    "selectionRange": { "start": { "line": 6, "character": 15 }, "end": { "line": 6, "character": 25 } }
  }
]
```

| Field | What it holds |
| --- | --- |
| `name` | The name `rk test` prints the test under, and runs it by: its namespaces and its own name, `Plant.test_valve`, which `rk test Plant.test_valve` runs alone. |
| `kind` | `function` for a FUNCTION, which runs once, or `functionBlock` for a FUNCTION_BLOCK, which runs cycle by cycle until its `DONE` is TRUE. |
| `uri` | The document that declares it. |
| `range` | From its `{test}` to the end of its declaration. |
| `selectionRange` | Its name. |

Only what `rk test` runs is listed.
A `{test}` that `E1503` refuses is not: one on a PROGRAM, on a METHOD, on an `{extern}` FUNCTION, which is an import, or on an ABSTRACT or `{extern}` FUNCTION_BLOCK.
Neither is an overloaded test FUNCTION (`E1519`), nor a library's test, which `rk test` leaves out of a program.

The server does not say when the tests change: a client asks again after a file changes.
A test can leave the list because of another file: a FUNCTION of the same name declared elsewhere makes a test FUNCTION an overload, which `E1519` refuses.

The VS Code extension sends this request for its command `rk.tests`, which an editor built on VS Code's extension API calls: `executeCommand("rk.tests", uri)` gives the tests of the document at `uri`, a string or a `Uri`, and with no `uri` the workspace's, in the shape above.

## `rk/serverStatus`

A notification from the server, sent each time it reads the workspace's `config.toml`: when it starts, and when the file changes.

```json
{ "status": "warning", "message": "configuration file not found at path: /plant/config.toml" }
```

| `status` | When | `message` |
| --- | --- | --- |
| `ok` | The configuration was read with no error and no notice. | Empty. |
| `warning` | Something is wrong that has no place in a file: no `config.toml`, or a standard library that could not be read. | The notices, joined by `; `. Each is also shown with `window/showMessage`. |
| `error` | `config.toml` has errors. | `config.toml: ` and the errors, joined by `; `. Each is also a diagnostic of `config.toml`. |

The VS Code extension shows it in its status bar.

## `textDocument/inlineValue`

A request from the client: where an editor shows the value of a variable beside the code, and what it reads the value by.
The values come from a debugger stopped in the program, or from the running program an editor shows; the server never sees one.

The request gives where execution stopped, `context.stoppedLocation`, and the `range` of the document the editor shows.
The answer is for the innermost POU or METHOD that holds the end of `stoppedLocation`, from its first line down to the line of the stop: below that line, a value is the previous scan's.
Another POU's names are left out, and so are the METHODs of a FUNCTION_BLOCK whose body holds the stop: a METHOD runs in a frame of its own.
To show a block and its METHODs, a client asks once for the block and once for each METHOD, each time with the stop on its last line.
Only the values on the lines of `range` are given.

Each value is one of the protocol's two kinds:

| Kind | Given for | What the client reads |
| --- | --- | --- |
| `InlineValueVariableLookup` | A name alone: a variable of the frame, a member, a global. | `variableName`, among the variables the stopped frame shows. `caseSensitiveLookup` is false. |
| `InlineValueEvaluatableExpression` | A chain, and an address the code writes. | `expression`, evaluated in the stopped frame. |

A client matches a lookup's name with the frame's variables and does not split it on dots, so a chain is an expression, `p.x` of a FUNCTION's own `p` too.
An editor that shows the running program reads both kinds the same way, below.

```iecst
FUNCTION_BLOCK Counter
VAR
    count : INT;
END_VAR
METHOD Bump
VAR_INPUT amount : INT; END_VAR
    THIS.count := THIS.count + amount;
END_METHOD
END_FUNCTION_BLOCK
```

Stopped on `END_METHOD`, the answer is `amount` on its declaration, a lookup, then `THIS.count` twice, an expression, and `amount`, a lookup.

A value covers its whole chain, and spells each step as it is declared, whatever case the code writes it in:

| In the code | Read by |
| --- | --- |
| `HEATER.OUT` | `heater.Out` |
| `p^.x` | `p^.x` |
| `buf[LIMIT + 1]`, with `LIMIT` a constant 3 | `buf[4]` |
| `m[2][3]`, with `m` of two dimensions | `m[2, 3]` |
| `rows[1][2]`, with `rows` an array of arrays | `rows[1][2]` |
| `w.%X3` | `w` |
| `THIS^.count` | `THIS.count` |
| `%ix0.1` | `%IX0.1` |

An index that folds to a constant names its element, written as `debug_format::element_path` writes one: one list of subscripts per array.
`THIS.` is kept, because in a METHOD `count` alone could be one of the METHOD's own variables.
An address is spelled as the module's `located-map` section spells it ([direct variables](direct-variables.md)): in capitals, with the size letter a bit may leave out written in.

These show no value:

- **What holds many values**: an instance, a STRUCT, an array, a part of an array of several dimensions (`m[2]`), and what a reference to one of them points at. Their parts show theirs.
- **A chain through an index that does not fold**, `buf[i]`: no element is named before the program runs. `i` shows its own value.
- **An index outside its array.**
- **A namespace's constant**, which has no storage: its value is folded where it is read, as its hover shows.

For a running program, a value whose first name is a member, or a global the PROGRAM or the block reads, with a `VAR_EXTERNAL` or without, is read in the instance the code runs on, whichever its kind.
The instance's path, a `.` and the text are the path the [debug symbols](debug-symbols.md) give the value: `count` in the instance `Run.counter` is `Run.counter.count`.
A leading `THIS.` stands for the instance, so the client puts the instance's path in its place: `THIS.count` is `Run.counter.count` too.
The debug symbols read a name the instance has no member of as its code does: `total`, a global of the configuration, is `Run.total`, the global `total`, whether the PROGRAM declares `VAR_EXTERNAL total` or not.
A PROGRAM's located variable, `lamp AT %QX0.0`, is read in the instance as a member is: `Run.lamp`.
An address is its own path, which no instance holds: `%IX0.1` is read as `%IX0.1`.
A FUNCTION's and a METHOD's variables, and a VAR_TEMP, live in the frame of a call, which only a debugger reads, and so does a chain from one of them, `p.x` of a FUNCTION's own `p`.
A FUNCTION's or a METHOD's own `VAR_EXTERNAL` is read by the global's own path, `total`.
The outline lists a FUNCTION's and a METHOD's variables as its children (`textDocument/documentSymbol`), its `VAR_EXTERNAL`s among them, which tells them from the names of the instance.
