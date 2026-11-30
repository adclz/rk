---
name: programming-st
description: Write IEC 61131-3 Structured Text for the `rk` compiler — POUs, VAR
  sections, types, literals, expressions, statements and pragmas. Use when
  creating or editing a .st file, or when ST syntax or a type name is uncertain.
---

## Summary

This is the syntax `rk` actually accepts, verified against the compiler and not against the IEC standard.
Keywords and identifiers are case-insensitive: `end_if` and `END_IF` are the same token, and `speed` and `Speed` are the same name.
A trailing `;` on a statement or a declaration is optional; The canonical style is tabs, `name: TYPE` with no space before the colon, and variable sections indented inside their POU.
A workspace is a directory holding a `config.toml` and any number of `.st` files found recursively.
`Std.*` resolves out of the box: the library is built into `rk` and read from its copy in the cache.
`RK_STDLIB_PATH` names another folder to read in its place (environment, or a `.env` at the workspace root); `rk env stdlib` prints the one in use, empty if there is none.

## POU kinds

Each POU is terminated by its own `END_` keyword, and every one of them lives at file top level (or inside a `NAMESPACE`, except `PROGRAM` and `CONFIGURATION`).

```iecst
FUNCTION Clamp: INT          // stateless; return type optional
	VAR_INPUT
		v: INT;
		lo: INT := 0;
		hi: INT := 100;
	END_VAR
	IF v < lo THEN
		Clamp := lo;         // the return value IS the function's own name
	ELSIF v > hi THEN
		Clamp := hi;
	ELSE
		Clamp := v;
	END_IF;
END_FUNCTION

FUNCTION_BLOCK Counter       // stateful; declare an instance, then call it
	VAR_INPUT
		CU: BOOL;
		PV: INT := 10;
	END_VAR
	VAR_OUTPUT
		Q: BOOL;
		CV: INT;
	END_VAR
	VAR
		prev: BOOL;
	END_VAR
	METHOD Reset             // methods go after the variables, before the body
		CV := 0;
	END_METHOD
	IF CU AND NOT prev THEN
		CV := CV + 1;
	END_IF;
	prev := CU;
	Q := CV >= PV;
END_FUNCTION_BLOCK

PROGRAM Main                 // top-level entry, bound to a task by a CONFIGURATION
	VAR RETAIN
		cycles: DINT;
	END_VAR
	cycles := cycles + 1;
END_PROGRAM

CLASS Motor IMPLEMENTS IMotor
	VAR
		running: BOOL;
	END_VAR
	METHOD PUBLIC Start: BOOL
		running := TRUE;
		Start := running;
	END_METHOD
END_CLASS

INTERFACE IMotor
	METHOD Start: BOOL
	END_METHOD
END_INTERFACE

TYPE                         // one TYPE block holds many declarations
	Level: INT(0..100);
END_TYPE
```

`FUNCTION` may declare a return type or not.
`RETURN` takes no argument — `RETURN 1;` is a syntax error.
Access specifiers `PUBLIC` / `PRIVATE` / `PROTECTED` / `INTERNAL` go after the POU keyword (`FUNCTION PRIVATE Helper: INT`), after `METHOD`, and after `VAR`.
Default is `PUBLIC`.
See `programming-oop` for how they are enforced.
Order inside `FUNCTION_BLOCK` and `CLASS` is fixed: variable sections, then methods, then the body.
A `METHOD` written after a statement is E0028.

## Variable sections

Every section is a `VAR…`/`END_VAR` pair.
`VAR_INPUT`, `VAR_OUTPUT` and `VAR` take an optional qualifier on the same line: `VAR CONSTANT`, `VAR RETAIN`, `VAR NON_RETAIN`, `VAR_INPUT RETAIN`, `VAR_GLOBAL CONSTANT`.

| Section | FUNCTION | METHOD | FUNCTION_BLOCK | PROGRAM | CLASS | CONFIGURATION |
| --- | --- | --- | --- | --- | --- | --- |
| `VAR` (+ `CONSTANT`) | yes | yes | yes | yes | yes | no |
| `VAR_INPUT` | yes | yes | yes | yes | no | no |
| `VAR_INPUT` `BOOL R_EDGE` / `F_EDGE` | no (E0210) | no (E0210) | yes | yes | no | no |
| `VAR_OUTPUT` | yes | yes | yes | yes | no | no |
| `VAR_IN_OUT` | yes | yes | yes | yes | no (E0018) | no |
| `VAR_TEMP` | yes | yes | yes | yes | no (E0019) | no |
| `VAR_EXTERNAL` | yes | yes | yes | yes | yes | no |
| `VAR RETAIN` / `NON_RETAIN` | no | no | yes | yes | yes | no |
| `VAR_GLOBAL` | no | no | no | no | no | yes |

`VAR_GLOBAL` only exists inside a `CONFIGURATION`; anywhere else it is a syntax error.
A POU reaches a global by declaring the same name in `VAR_EXTERNAL`; if no `CONFIGURATION` declares it, that is E0206.

`VAR_CONSTANT … END_VAR` at the top of a file or in a `NAMESPACE` declares constants of that namespace, named like its TYPEs: bare, qualified (`Limits.HIGH`) or through `USING`.
A TYPE can name them in its bounds, lengths and values; an array bound of a TYPE that names a `VAR_GLOBAL CONSTANT` is E0502.

`VAR_IN_OUT` passes by reference in both `FUNCTION` and `FUNCTION_BLOCK` — the callee writes through to the caller's variable.

Input defaults (`a: INT := 3;`) apply when the argument is omitted, in `FUNCTION`, `FUNCTION_BLOCK` and `PROGRAM` alike.

An input declared `start : BOOL R_EDGE;` reads as its rising edge in the body and the methods of its block, counted as `R_TRIG` counts it. `F_EDGE` reads the falling edge, counted as `F_TRIG` counts it.
The edge is computed once, when the call starts. Inside its block, the input cannot be written, referenced or passed to a VAR_IN_OUT (E0211).
From outside the block, `fb.start` is the value the caller passed. An input left out of a call keeps its value and makes no edge.
A retained instance keeps the previous value across a power cycle. A copy of the instance carries it too.
A cold start, or a warm start of an instance that is not retained, starts the previous value over: an input held TRUE rises on the first scan, as with R_TRIG. This is intended.
Only a BOOL has an edge (E0321).

What an initial value can be depends on where it is declared:

| Declared in | Initial value |
| --- | --- |
| `TYPE`, STRUCT field, FB or CLASS member, `PROGRAM`, `VAR_GLOBAL` | a constant (E0401) |
| `FUNCTION`/`METHOD` `VAR`, `VAR_OUTPUT` | any expression, computed at every call, naming only variables declared before it (E0406) |
| `FUNCTION`/`METHOD` `VAR_INPUT` | a constant (E0401): the caller passes it for an omitted argument |
| `VAR_TEMP`, `VAR_IN_OUT`, `VAR_EXTERNAL` | none (E0004) |

A constant is a literal, an enum value, `NULL`, a `CONSTANT` declared beside it or imported with `VAR_EXTERNAL CONSTANT`, a namespace's `VAR_CONSTANT`, arithmetic over those, or `REF()` of a global.
On integers and on BOOLs, `AND`, `OR`, `XOR` and `NOT` count as arithmetic.
A comparison does not.
A member or STRUCT field default may also be `REF()` of a member beside it: it points into the same instance.
A call inside an array or STRUCT initializer is E0402.
In a `FUNCTION` or `METHOD` the variables take their values at every call, in declaration order: an initial value can name another of them only if it is declared first, else E0406. Inputs, `VAR_EXTERNAL`s, `CONSTANT`s and `REF()` can be named in any order.

```iecst continues
CONFIGURATION Plant
	VAR_GLOBAL
		speed: INT := 5;
	END_VAR
	RESOURCE Cpu ON CPU
		TASK Fast(INTERVAL := T#10ms, PRIORITY := 1);
		PROGRAM p1 WITH Fast: Main;
	END_RESOURCE
END_CONFIGURATION
```

A workspace may declare exactly one `CONFIGURATION` (E1402).
See `programming-config`.

## Overloading

Several `FUNCTION`s may share a name.
The compiler picks one by the ARGUMENTS; this is what replaced the removed `ANY_*` type classes, and it is how the standard library declares `MAX`, `MIN`, `SEL`, `MUX` and the conversion families.

```iecst
FUNCTION Scale : INT
	VAR_INPUT v : INT; END_VAR
	Scale := v * 2;
END_FUNCTION

FUNCTION Scale : REAL
	VAR_INPUT v : REAL; END_VAR
	Scale := v * 2.0;
END_FUNCTION

FUNCTION Use : INT
	VAR x : INT; y : REAL; END_VAR
	x := Scale(v := INT#3);        // the INT overload
	y := Scale(v := REAL#1.5);     // the REAL overload
	Use := x;
END_FUNCTION
```

Only `FUNCTION` overloads.
Two `FUNCTION_BLOCK`s with one name are a duplicate (E0102).

Overloads may differ by parameter type, by parameter COUNT, or by RETURN type.
Two that differ in nothing are a duplicate overload (E0117).

A set that differs only in its return type is resolved by the CONSUMING site — the type the call is being assigned to picks the overload:

```iecst
FUNCTION f : INT
	VAR_INPUT a : INT; END_VAR
	f := 111;
END_FUNCTION
FUNCTION f : DINT
	VAR_INPUT a : INT; END_VAR
	f := 222;
END_FUNCTION

FUNCTION Use : INT
	VAR i : INT; d : DINT; END_VAR
	i := f(a := INT#1);        // i : INT  -> 111
	d := f(a := INT#1);        // d : DINT -> 222
	Use := i;
END_FUNCTION
```

A site with no expected type cannot pick, and is E0809 rather than a guess.

An argument that matches no overload exactly is widened, so a lone `DINT` overload accepts an `INT` argument.
If widening reaches more than one candidate the call is ambiguous (E0809) and the compiler refuses to guess:

```iecst expect=E0809
FUNCTION h : DINT
	VAR_INPUT a : DINT; END_VAR
	h := 1;
END_FUNCTION
FUNCTION h : DINT
	VAR_INPUT a : LINT; END_VAR
	h := 2;
END_FUNCTION

FUNCTION Use : INT
	VAR d : DINT; END_VAR
	d := h(a := 5);            // E0809: 5 widens to DINT and to LINT alike
	d := h(a := DINT#5);       // fine: an exact match beats every widening
	Use := 0;
END_FUNCTION
```

A typed literal is the cheapest fix.
When an exact match exists it always wins, so `INT#5` and `DINT#5` each select their own overload even where both are declared.

Two overloads must differ in something the CALL can see.
Differing only by a parameter's or an output's NAME is a duplicate overload (E0117) — the overload set is keyed on the types of the inputs, of the outputs and of the return.

A default value does not blur an arity overload: given a 1-parameter and a 2-parameter version, `f(a := 1)` takes the 1-parameter one and `f(a := 1, b := 2)` the other, even when the longer one could have defaulted its second input.

The arguments are bound to each overload as to any call: named ones by name, in any order, so `f(b := x, a := y)` is judged by what `a` and `b` receive.
A `VAR_IN_OUT` parameter takes only a variable of its own type, so a literal or a wider variable leaves that overload out.

**An overload set does not span namespaces.** Two same-named FUNCTIONs in different namespaces are not an overload set — they are an ambiguity (E0205) the moment both are imported, even when only one of them could possibly match the arguments:

```iecst expect=E0205
NAMESPACE A
	FUNCTION f : INT
		VAR_INPUT a : INT; END_VAR
		f := 1;
	END_FUNCTION
END_NAMESPACE
NAMESPACE B
	FUNCTION f : REAL
		VAR_INPUT a : REAL; END_VAR
		f := 2.0;
	END_FUNCTION
END_NAMESPACE

FUNCTION Use : INT
	USING A;
	USING B;
	Use := f(a := INT#1);        // E0205, though only A.f takes an INT
	Use := A.f(a := INT#1);      // qualify instead
END_FUNCTION
```

Keep an overload set inside one namespace.

A workspace file that reopens a library namespace and redeclares one of its overloads silently WINS — see the `programming-namespaces` skill; the same silence applies here.

## Variadics

A `FUNCTION` or `METHOD` input declared `name : T...` collects the positional arguments left in the call, and `...` is the only way to read it (E0816): a fold, or `...name[i]` for one argument, counting from 0 (E0819); a `PROGRAM` or `FUNCTION_BLOCK` takes none (E0029).

```iecst
FUNCTION Sum : INT
	VAR_INPUT values : INT...; END_VAR
	Sum := ...values+;
END_FUNCTION

FUNCTION Use : INT
	Use := Sum(1, 2, 3) + Sum(7);   // one copy of Sum per argument count
END_FUNCTION
```

The fold operators are `+ - * / % **` (left to right), `& | ^`, `= <> < > <= >=`, which test each adjacent pair and give a `BOOL`, and `MIN` and `MAX`, written after a space (`...values MAX`), which give the smallest or the largest argument.
The variadic parameter must be elementary, not a `STRING` nor a subrange (E0811), and the last `VAR_INPUT` (E0812, E0815); an input before it takes its argument first, and anything else goes in `VAR_OUTPUT` or `VAR_IN_OUT`, by name. `...` reads that parameter and nothing else (E0814), with a fold or by position: `...values[i]` counts from 0, and an index out of range reads the first or the last argument.
A call passes it at least one argument (E0813).

## Gotchas

A `CHAR` does not widen to `STRING` implicitly, although IEC lists that conversion: `s := c` is E0301, which names `CHAR_TO_STRING(c)`.
The widening is an encoding, and the compiler asks for the call.

Names are case-insensitive: `VAR i, I: INT;` is a duplicate (E0101), and a variable `p` shadows a type named `P`.

These short words are reserved and cannot be identifiers: `AT`, `BY`, `DO`, `TO`, `OF`, `REF`, `REF_TO`, `VAR`, `TYPE`, `CASE` — plus every other keyword.
A variable named `by` or `at` fails with E0001, which reads as a confusing "unexpected token" on the *next* line.

`RETURN` never carries a value; assign to the function's own name instead.

Enum variants are always `Type#Variant`.

Bit tests need parentheses around the mask.

A value takes its own size in memory: `BOOL`, `SINT` and `BYTE` one byte, `INT` and `WORD` two, `CHAR` four (a code point).
Arithmetic and shifts wrap at the declared IEC width (8 or 16 bits).

`REAL_TO_INT(3.7)` is 4: real-to-integer rounds to nearest, ties to even, and saturates at the target's bounds.
`TRUNC` is the one that drops the fraction.

Date and time comparisons are signed, matching the encodings: `T#-5s < T#0s`, and a pre-epoch `D#1969-12-31` orders before `D#1970-01-01`.

`Std.Math` has no `ADD`/`SUB`/`MUL`/`DIV`/`MOD` — those are operators.
It has `ABS`, `SQRT`, `LN`, `LOG`, `EXP`, `EXPT`, the trig functions, and `IS_NAN`/`NOT_OK` to test a REAL before converting it.
`Std.Strings` has `LEN`/`FIND`/`LEFT`/`RIGHT`/`MID`/`INSERT`/`DELETE`/`REPLACE`/`CONCAT` counting bytes and their `CHAR_` twins counting characters (plus `CHAR_AT`, `IS_UTF8`).
`Std.Convert` holds the `X_TO_Y` casts and `TRUNC`, `Std.Selection` has `SEL`/`MIN`/`MAX`/`LIMIT`/`MUX`, `Std.Comparison` has `GT`/`GE`/`EQ`/`LE`/`LT`/`NE`, `Std.Bits` has `SHL`/`SHR`/`ROL`/`ROR`, `Std.Bytes` `TO_BIG_ENDIAN`/`FROM_BIG_ENDIAN`/`TO_LITTLE_ENDIAN`/`FROM_LITTLE_ENDIAN` and the BCD conversions (`WORD_BCD_TO_UINT`/`UINT_TO_BCD_WORD` and their siblings, `IS_VALID_BCD`), `Std.Timers` has `TP_TIME`/`TON_TIME`/`TOF_TIME` (and `_LTIME` variants), `Std.Counters` `CTU`/`CTD`/`CTUD`, `Std.Edge` `R_TRIG`/`F_TRIG`, `Std.Bistable` `SR`/`RS`/`SEMA`, `Std.Memory` `MOVE`, `Std.Arrays` `LOWER_BOUND`/`UPPER_BOUND` and `GET_DWORD_BE`/`PUT_DWORD_LE` and their siblings (a WORD, DWORD, LWORD, REAL or LREAL read from or written to an `ARRAY[*] OF BYTE` at a subscript, in either byte order), `Std.Unit` `ASSERT`/`ASSERT_EQ`/`ASSERT_NEQ`, `Std.Console` `STDOUT`/`STDERR` (blocks that write a `STRING[4096]` to the host's standard output or error on a rising edge of `REQ`, with `BUSY`, `DONE` and `ERROR`; a scan never waits for the host, and an edge while `BUSY` is ignored).

## Reference files

Read the one that covers the question; each is self-contained.

- `references/types.md` — elementary types, literals, date/time encodings, `TYPE` declarations (STRUCT, ENUM, ARRAY, subrange, REF_TO)
- `references/syntax.md` — expressions and precedence, every statement form, call syntax, and a namespace sketch (the `programming-namespaces` skill covers scoping, `USING` and visibility in full)
- `references/pragmas.md` — `{test}`, `{extern}`, `{wasm}` and the extern contract
- `references/runtime.md` — the checks the compiler inserts and their messages, how a `STRING` is stored and compared, and what the arithmetic does
