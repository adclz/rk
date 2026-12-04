# Language server

rk's language server answers the requests of the Language Server Protocol, and two messages of its own, named `rk/…`, for what the protocol has no message for.
The VS Code extension starts it, and any other client can send or receive these messages as it does the protocol's own.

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
| `name` | The name `rk test` prints the test under, and runs it by: its namespaces and its own name, `Plant.test_valve`, which `rk test Plant.test_valve` runs alone. An overloaded test FUNCTION has its signature after its name, `check$:INT`. |
| `kind` | `function` for a FUNCTION, which runs once, or `functionBlock` for a FUNCTION_BLOCK, which runs cycle by cycle until its `DONE` is TRUE. |
| `uri` | The document that declares it. |
| `range` | From its `{test}` to the end of its declaration. |
| `selectionRange` | Its name. |

Only what `rk test` runs is listed.
A `{test}` that `E1503` refuses is not: one on a PROGRAM, on a METHOD, or on an ABSTRACT or `{extern}` FUNCTION_BLOCK.
Neither is an `{extern}` FUNCTION, which is an import, nor a library's test, which `rk test` leaves out of a program.

The server does not say when the tests change: a client asks again after a file changes.
A test's name can change with another file: a FUNCTION of the same name declared elsewhere makes a test FUNCTION an overload, and adds its signature to its name.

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
