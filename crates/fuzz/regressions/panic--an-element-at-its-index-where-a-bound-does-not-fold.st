(* `low` is no constant: the bound does not fold, and the element at its
   index is placed nowhere. Its values, given by place, never reached the
   leaves, and the assertion that no value is dropped panicked on a program
   that never compiles. *)

TYPE Point : STRUCT x : INT; y : INT; END_STRUCT; END_TYPE

PROGRAM P
VAR
    low : INT;
    rows : ARRAY[low..3] OF Point := [[2] := (5, 6)];
END_VAR
END_PROGRAM
