// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use crate::tests::utils::{add_source, with_db};
use auto_lsp::core::document::Document;
use db::RootDatabase;
use formatter::TOPIARY_LANG;
use insta::assert_snapshot;
use rstest::rstest;
use topiary_core::{Operation, formatter};

pub fn fmt(document: &Document) -> String {
    let source = formatter::supply_terminators(&document.texter.text).unwrap();
    let mut output = vec![];
    formatter(
        &mut source.as_bytes(),
        &mut output,
        &TOPIARY_LANG,
        Operation::Format {
            skip_idempotence: false,
            tolerate_parsing_errors: false,
        },
    )
    .unwrap();

    String::from_utf8(output).unwrap()
}

/// A task's parameters keep their paths and addresses whole.
#[rstest]
pub fn task_with_a_single(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION Cfg
RESOURCE Res ON CPU
TASK A(SINGLE:=Res.flags.go,INTERVAL:=T#10ms,PRIORITY:=1);
TASK B(SINGLE:=inst.bits[ 2 ],PRIORITY:=2);
TASK C(SINGLE:=%IX0.1,PRIORITY:=3);
TASK D(SINGLE:=FALSE,INTERVAL:=T#10ms,PRIORITY:=4);
TASK E(SINGLE:=status.%X3,PRIORITY:=5);
TASK F(SINGLE:=inst.word.3,PRIORITY:=6);
END_RESOURCE
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);
    assert_snapshot!(fmt(file.document(&with_db)), @r"
    CONFIGURATION Cfg
    	RESOURCE Res ON CPU
    		TASK A(SINGLE := Res.flags.go, INTERVAL := T#10ms, PRIORITY := 1);
    		TASK B(SINGLE := inst.bits[2], PRIORITY := 2);
    		TASK C(SINGLE := %IX0.1, PRIORITY := 3);
    		TASK D(SINGLE := FALSE, INTERVAL := T#10ms, PRIORITY := 4);
    		TASK E(SINGLE := status.%X3, PRIORITY := 5);
    		TASK F(SINGLE := inst.word.3, PRIORITY := 6);
    	END_RESOURCE
    END_CONFIGURATION
    ");
}

/// A subrange written in place in a located VAR, a VAR_GLOBAL and a
/// VAR_CONFIG entry is laid out as a VAR's.
#[rstest]
pub fn subrange_in_place_in_a_configuration(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM P
VAR x : INT( 0 ..10 ); y AT %IW0 : INT( 0..10 ); END_VAR
END_PROGRAM
CONFIGURATION Cfg
VAR_GLOBAL g:INT(0..10):=5; END_VAR
RESOURCE Res ON CPU
TASK T(INTERVAL:=T#10ms,PRIORITY:=1);
PROGRAM P1 WITH T : P;
END_RESOURCE
VAR_CONFIG
Res.P1.x:INT( 0 .. 10 ):=5;
END_VAR
END_CONFIGURATION
"#;
    let file = add_source(&mut with_db, source);
    assert_snapshot!(fmt(file.document(&with_db)), @r"
    PROGRAM P
    	VAR
    		x: INT(0..10);
    		y AT %IW0: INT(0..10);
    	END_VAR
    END_PROGRAM
    CONFIGURATION Cfg
    	VAR_GLOBAL
    		g: INT(0..10) := 5;
    	END_VAR
    	RESOURCE Res ON CPU
    		TASK T(INTERVAL := T#10ms, PRIORITY := 1);
    		PROGRAM P1 WITH T: P;
    	END_RESOURCE
    	VAR_CONFIG
    		Res.P1.x: INT(0..10) := 5;
    	END_VAR
    END_CONFIGURATION
    ");
}

#[rstest]
pub fn declaration_of_variables(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK myFB

VAR_INPUT IN: BOOL  T1: TIME END_VAR

VAR_OUTPUT OUT: BOOL; ET_OFF: TIME; END_VAR

VAR_IN_OUT A: INT; END_VAR

VAR_TEMP I: INT; END_VAR

VAR B: REAL; END_VAR

VAR_EXTERNAL B: REAL; END_VAR

VAR_EXTERNAL CONSTANT B: REAL; END_VAR
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK myFB

    	VAR_INPUT
    		IN: BOOL;
    		T1: TIME;
    	END_VAR

    	VAR_OUTPUT
    		OUT: BOOL;
    		ET_OFF: TIME;
    	END_VAR

    	VAR_IN_OUT
    		A: INT;
    	END_VAR

    	VAR_TEMP
    		I: INT;
    	END_VAR

    	VAR
    		B: REAL;
    	END_VAR

    	VAR_EXTERNAL
    		B: REAL;
    	END_VAR

    	VAR_EXTERNAL CONSTANT
    		B: REAL;
    	END_VAR
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn class_definition(mut with_db: RootDatabase) {
    let source = r#"
        CLASS CCounter
	VAR
		m_iCurrentValue: INT; (* Default = 0 *) m_bCountUp: BOOL:=TRUE
	END_VAR

	VAR PUBLIC m_iUpperLimit: INT:=+10000
		        m_iLowerLimit: INT:=-10000
	END_VAR

	METHOD Count (* Only body *)
		IF (m_bCountUp AND m_iCurrentValue<m_iUpperLimit) THEN
	m_iCurrentValue:= m_iCurrentValue+1
		END_IF

		IF (NOT m_bCountUp AND m_iCurrentValue>m_iLowerLimit) THEN
			        m_iCurrentValue:= m_iCurrentValue-1
		END_IF
	END_METHOD

	METHOD SetDirection

            VAR_INPUT
		bCountUp: BOOL;
	END_VAR

            m_bCountUp:=bCountUp;

	END_METHOD
        END_CLASS
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    CLASS CCounter
    	VAR
    		m_iCurrentValue: INT; (* Default = 0 *)
    		m_bCountUp: BOOL := TRUE;
    	END_VAR

    	VAR PUBLIC
    		m_iUpperLimit: INT := +10000;
    		m_iLowerLimit: INT := -10000;
    	END_VAR

    	METHOD Count (* Only body *)
    		IF (m_bCountUp AND m_iCurrentValue < m_iUpperLimit) THEN
    			m_iCurrentValue := m_iCurrentValue + 1;
    		END_IF;
    		IF (NOT m_bCountUp AND m_iCurrentValue > m_iLowerLimit) THEN
    			m_iCurrentValue := m_iCurrentValue - 1;
    		END_IF;
    	END_METHOD

    	METHOD SetDirection

    		VAR_INPUT
    			bCountUp: BOOL;
    		END_VAR

    		m_bCountUp := bCountUp;

    	END_METHOD
    END_CLASS
    ");
}

#[rstest]
pub fn class_definition2(mut with_db: RootDatabase) {
    let source = r#"
 CLASS COUNTER
VAR
CV: UINT;
Max: UINT:= 1000;
END_VAR
// Current value of counter
METHOD PUBLIC UP: UINT
VAR_INPUT INC: UINT; END_VAR
VAR_OUTPUT QU: BOOL; END_VAR
IF CV <= Max - INC
THEN CV:= CV + INC;
QU:= FALSE;
ELSE QU:= TRUE;
END_IF
UP:= CV;
END_METHOD
METHOD PUBLIC UP5: UINT
VAR_OUTPUT QU: BOOL; END_VAR
UP5:= THIS.UP(INC:= 5, QU => QU);
END_METHOD
END_CLASS
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    CLASS COUNTER
    	VAR
    		CV: UINT;
    		Max: UINT := 1000;
    	END_VAR
    	// Current value of counter
    	METHOD PUBLIC UP: UINT
    		VAR_INPUT
    			INC: UINT;
    		END_VAR
    		VAR_OUTPUT
    			QU: BOOL;
    		END_VAR
    		IF CV <= Max - INC THEN
    			CV := CV + INC;
    			QU := FALSE;
    		ELSE
    			QU := TRUE;
    		END_IF;
    		UP := CV;
    	END_METHOD
    	METHOD PUBLIC UP5: UINT
    		VAR_OUTPUT
    			QU: BOOL;
    		END_VAR
    		UP5 := THIS.UP(INC := 5, QU => QU);
    	END_METHOD
    END_CLASS
    ");
}

#[rstest]
pub fn case_statement(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
	TW:= WORD_BCD_TO_INT(THUMBWHEEL)

	TW_ERROR:= 0

CASE TW OF 1,5: DISPLAY:= OVEN_TEMP
2: DISPLAY:= MOTOR_SPEED
3: DISPLAY:= GROSS - TARE
4,6..10: DISPLAY:= STATUS(TW - 4)
ELSE DISPLAY := 0
TW_ERROR:= 1
END_CASE
QW100:= INT_TO_BCD(DISPLAY)
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn
    	TW := WORD_BCD_TO_INT(THUMBWHEEL);
    	TW_ERROR := 0;
    	CASE TW OF
    		1, 5: DISPLAY := OVEN_TEMP;
    		2: DISPLAY := MOTOR_SPEED;
    		3: DISPLAY := GROSS - TARE;
    		4, 6..10: DISPLAY := STATUS(TW - 4);
    	ELSE
    		DISPLAY := 0;
    		TW_ERROR := 1;
    	END_CASE;
    	QW100 := INT_TO_BCD(DISPLAY);
    END_FUNCTION
    ");
}

#[rstest]
pub fn while_statement(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
J:= 1;
WHILE J <= 100 DO
J:= J+2;
END_WHILE
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn
    	J := 1;
    	WHILE J <= 100 DO
    		J := J + 2;
    	END_WHILE;
    END_FUNCTION
    ");
}

#[rstest]
pub fn for_statement(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
J:= 101;
FOR I:= 1 TO 100 BY 2 DO
IF WORDS[I] = 'KEY' THEN
J:= I;
EXIT;
END_IF;
END_FOR;
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn
    	J := 101;
    	FOR I := 1 TO 100 BY 2 DO
    		IF WORDS[I] = 'KEY' THEN
    			J := I;
    			EXIT;
    		END_IF;
    	END_FOR;
    END_FUNCTION
    ");
}

#[rstest]
pub fn repeat_statement(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
J:= -1;
REPEAT
J:= J+2;
UNTIL J = 101 OR WORDS[J] = 'KEY'
END_REPEAT;
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn
    	J := -1;
    	REPEAT
    		J := J + 2;
    	UNTIL J = 101 OR WORDS[J] = 'KEY'
    	END_REPEAT;
    END_FUNCTION
    ");
}

#[rstest]
pub fn comments(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn // comment should stay here
	VAR_INPUT
		(* This one stays on top *)
		IN: BOOL; /* This comment stays right */
	END_VAR
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn // comment should stay here
    	VAR_INPUT
    		(* This one stays on top *)
    		IN: BOOL; /* This comment stays right */
    	END_VAR
    END_FUNCTION
    ");
}

#[rstest]
pub fn function_call_single_line(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
	dfgdfg(a := 1,b:=2,c:=3)
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn
    	dfgdfg(a := 1, b := 2, c := 3);
    END_FUNCTION
    ");
}

#[rstest]
pub fn function_call_multi_line(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
	dfgdfg(
	    a := 1,
					b:=2,
				c:=3)
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn
    	dfgdfg(
    		a := 1,
    		b := 2,
    		c := 3
    	);
    END_FUNCTION
    ");
}

#[rstest]
pub fn invocation_single_line(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1

	THIS.dfgdfg(a := 1,      b:=2,    c:=3)

END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK fb1

    	THIS.dfgdfg(a := 1, b := 2, c := 3);

    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn invocation_multi_line(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1
	THIS.dfgdfg(
	    a := 1,
					b:=2,
				c:=3)
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK fb1
    	THIS.dfgdfg(
    		a := 1,
    		b := 2,
    		c := 3
    	);
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn init_expr_single_line(mut with_db: RootDatabase) {
    let source = r#"
        TYPE Engine: STRUCT
		power: INT
		oil: REAL
	END_STRUCT
        END_TYPE

        FUNCTION StartEngine
	VAR Base: Engine := (power := 100, oil := 10.0); END_VAR END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Engine: STRUCT
    		power: INT;
    		oil: REAL;
    	END_STRUCT;
    END_TYPE

    FUNCTION StartEngine
    	VAR
    		Base: Engine := (power := 100, oil := 10.0);
    	END_VAR
    END_FUNCTION
    ");
}

#[rstest]
pub fn init_expr_multi_line(mut with_db: RootDatabase) {
    let source = r#"
        TYPE Engine: STRUCT
		power: INT;
		oil: REAL;
	END_STRUCT
        END_TYPE

        FUNCTION StartEngine
	VAR
		Base: Engine := (power := 100,
		oil := 10.0);
	END_VAR
        END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Engine: STRUCT
    		power: INT;
    		oil: REAL;
    	END_STRUCT;
    END_TYPE

    FUNCTION StartEngine
    	VAR
    		Base: Engine := (
    			power := 100,
    			oil := 10.0
    		);
    	END_VAR
    END_FUNCTION
    ");
}

#[rstest]
pub fn type_declarations(mut with_db: RootDatabase) {
    let source = r#"
TYPE  Typ :BOOL;
Type2: ARRAY [0..10, 1..5] OF INT;
Type1: INT
Engine: STRUCT 		power: INT;  oil: REAL;
END_STRUCT
        END_TYPE
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Typ: BOOL;
    	Type2: ARRAY[0..10, 1..5] OF INT;
    	Type1: INT;
    	Engine: STRUCT
    		power: INT;
    		oil: REAL;
    	END_STRUCT;
    END_TYPE
    ");
}

/// `{transient}` stays on the line of the names it marks, or of the TYPE's,
/// one space before them.
#[rstest]
pub fn transient_pragma(mut with_db: RootDatabase) {
    let source = r#"
TYPE {transient}SOCKET :UDINT; END_TYPE
FUNCTION_BLOCK Writer
VAR
{transient}    writable, readable : UDINT;
rest : STRING;
END_VAR
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	{transient} SOCKET: UDINT;
    END_TYPE
    FUNCTION_BLOCK Writer
    	VAR
    		{transient} writable, readable: UDINT;
    		rest: STRING;
    	END_VAR
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn struct_init(mut with_db: RootDatabase) {
    let source = r#"
TYPE Engine: STRUCT 		power: INT;  oil: REAL;
END_STRUCT
        END_TYPE
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Engine: STRUCT
    		power: INT;
    		oil: REAL;
    	END_STRUCT;
    END_TYPE
    ");
}

#[rstest]
pub fn class_and_fb_with_invocations(mut with_db: RootDatabase) {
    let source = r#"
CLASS base METHOD super_method
		VAR_INPUT
			test: INT;
		END_VAR
	END_METHOD
END_CLASS

FUNCTION_BLOCK fb1 EXTENDS base METHOD decl
	END_METHOD

	THIS.decl();
	SUPER.super_method(test := 0);
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    CLASS base
    	METHOD super_method
    		VAR_INPUT
    			test: INT;
    		END_VAR
    	END_METHOD
    END_CLASS

    FUNCTION_BLOCK fb1 EXTENDS base
    	METHOD decl
    	END_METHOD

    	THIS.decl();
    	SUPER.super_method(test := 0);
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn namespaces_and_using_directives(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE ns1 NAMESPACE nested 
	USING nh, llkn
    USING ng,
    	  	        df
    USING j;
	FUNCTION dffd: BOOL
		END_FUNCTION
	END_NAMESPACE
END_NAMESPACE

NAMESPACE ns2
END_NAMESPACE

"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    NAMESPACE ns1
    	NAMESPACE nested
    		USING nh, llkn;
    		USING ng,
    			df;
    		USING j;
    		FUNCTION dffd: BOOL
    		END_FUNCTION
    	END_NAMESPACE
    END_NAMESPACE

    NAMESPACE ns2
    END_NAMESPACE
    ");
}

#[rstest]
pub fn single_line_path_expression(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION dffd: BOOL

    test . sdf . sdf   [   0 ] . dd

END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION dffd: BOOL

    	test.sdf.sdf[0].dd;

    END_FUNCTION
    ");
}

#[rstest]
pub fn references(mut with_db: RootDatabase) {
    let source = r#"
TYPE
S1: STRUCT
SC1: INT;
SC2: REAL;
END_STRUCT;
A1: ARRAY[1..99] OF INT;
END_TYPE

FUNCTION_BLOCK fb1
VAR
myS1: S1;
myA1: A1;
myRefS1: REF_TO S1:= REF(myS1);
myRefA1: REF_TO A1:= REF(myA1);
myRefInt: REF_TO INT:= REF(myA1[1]);
END_VAR
myRefS1^.SC1:= myRefA1^[12]; // in this case, equivalent to S1.SC1:= A1[12];
myRefInt:= REF(A1[11]);
S1.SC1:= myRefInt^; // assigns the value of A1[11] to S1.SC1

END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	S1: STRUCT
    		SC1: INT;
    		SC2: REAL;
    	END_STRUCT;
    	A1: ARRAY[1..99] OF INT;
    END_TYPE

    FUNCTION_BLOCK fb1
    	VAR
    		myS1: S1;
    		myA1: A1;
    		myRefS1: REF_TO S1 := REF(myS1);
    		myRefA1: REF_TO A1 := REF(myA1);
    		myRefInt: REF_TO INT := REF(myA1[1]);
    	END_VAR
    	myRefS1^.SC1 := myRefA1^[12]; // in this case, equivalent to S1.SC1:= A1[12];
    	myRefInt := REF(A1[11]);
    	S1.SC1 := myRefInt^; // assigns the value of A1[11] to S1.SC1

    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn dw_variables(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1
VAR
test: REAL;
END_VAR

test := %IX0.0
A := COUNTER.UP( 
        ENO=> %MX1
        ); 

END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK fb1
    	VAR
    		test: REAL;
    	END_VAR

    	test := %IX0.0;
    	A := COUNTER.UP(
    		ENO => %MX1
    	);

    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn program_with_dw_variables(mut with_db: RootDatabase) {
    let source = r#"
PROGRAM myPrg
    VAR_ACCESS
        ABLE: STATION_1.%IX1.1: BOOL READ_ONLY;
        BAKER: STATION_1.P1.x2: UINT READ_WRITE;
    END_VAR
END_PROGRAM
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    PROGRAM myPrg
    	VAR_ACCESS
    		ABLE: STATION_1.%IX1.1: BOOL READ_ONLY;
    		BAKER: STATION_1.P1.x2: UINT READ_WRITE;
    	END_VAR
    END_PROGRAM
    ");
}

#[rstest]
pub fn blank_line_between_declarations_in_namespace(mut with_db: RootDatabase) {
    // Blank line between NAMESPACE header and FUNCTION should be preserved
    let source = r#"
NAMESPACE ns

FUNCTION fn1 : INT
END_FUNCTION

FUNCTION fn2 : INT
END_FUNCTION
END_NAMESPACE
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    NAMESPACE ns

    	FUNCTION fn1: INT
    	END_FUNCTION

    	FUNCTION fn2: INT
    	END_FUNCTION
    END_NAMESPACE
    ");
}

#[rstest]
pub fn blank_line_between_top_level_declarations(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1 : INT
END_FUNCTION

FUNCTION fn2 : INT
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1: INT
    END_FUNCTION

    FUNCTION fn2: INT
    END_FUNCTION
    ");
}

#[rstest]
pub fn any_type_spec_formatting(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn2 : ANY_NUM
    VAR_INPUT
        x :  ANY_NUM ;
    END_VAR
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn2: ANY_NUM
    	VAR_INPUT
    		x: ANY_NUM;
    	END_VAR
    END_FUNCTION
    ");
}

#[rstest]
pub fn configuration_and_resource(mut with_db: RootDatabase) {
    let source = r#"
CONFIGURATION MyCfg
    VAR_GLOBAL
        missing : INT;
        m: INT;
    END_VAR

    RESOURCE res ON CPU1

        TASK t2(PRIORITY := 1);
            PROGRAM RETAIN inst22 WITH t2 : MyProg; 

        TASK task(PRIORITY := 0)
    
    END_RESOURCE
END_CONFIGURATION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    CONFIGURATION MyCfg
    	VAR_GLOBAL
    		missing: INT;
    		m: INT;
    	END_VAR
    	RESOURCE res ON CPU1

    		TASK t2(PRIORITY := 1);
    		PROGRAM RETAIN inst22 WITH t2: MyProg;

    		TASK task(PRIORITY := 0);

    	END_RESOURCE
    END_CONFIGURATION
    ");
}

#[rstest]
pub fn empty_pou_no_double_blank_line(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fn1
	VAR
	
	END_VAR

END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK fn1
    	VAR
    	END_VAR

    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn string_literal_single_quote_preserved(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    x := 'Hello World';
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1
    	x := 'Hello World';
    END_FUNCTION
    ");
}

#[rstest]
pub fn string_literal_double_quote_preserved(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    x := "Hello World";
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r#"
    FUNCTION fn1
    	x := "Hello World";
    END_FUNCTION
    "#);
}

#[rstest]
pub fn string_literal_with_special_chars(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    x := 'It$'s a test $0A';
    y := "double$"quote";
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r#"
    FUNCTION fn1
    	x := 'It$'s a test $0A';
    	y := "double$"quote";
    END_FUNCTION
    "#);
}

#[rstest]
pub fn empty_string_preserved(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    x := '';
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1
    	x := '';
    END_FUNCTION
    ");
}

#[rstest]
pub fn numeric_literals_preserved(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    VAR
        a: DWORD;
        b: DWORD;
        c: INT;
        d: INT;
        e: REAL;
    END_VAR

    a := 16#FF00FF00;
    b := 16#DEADBEEF;
    c := 2#1010_0101;
    d := 8#777;
    e := 2E-3;

END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1
    	VAR
    		a: DWORD;
    		b: DWORD;
    		c: INT;
    		d: INT;
    		e: REAL;
    	END_VAR

    	a := 16#FF00FF00;
    	b := 16#DEADBEEF;
    	c := 2#1010_0101;
    	d := 8#777;
    	e := 2E-3;

    END_FUNCTION
    ");
}

#[rstest]
pub fn negative_integers_preserved(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    VAR
        a: INT;
        b: REAL;
    END_VAR

    a := -1;
    b := -3.14;
    a := 10 + -2;

END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1
    	VAR
    		a: INT;
    		b: REAL;
    	END_VAR

    	a := -1;
    	b := -3.14;
    	a := 10 + -2;

    END_FUNCTION
    ");
}

#[rstest]
pub fn keyword_operators_spacing(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1
    VAR
        a: BOOL;
        b: DWORD;
        c: INT;
    END_VAR

    a := a XOR TRUE;
    b := b AND b OR b XOR b;
    c := c MOD 3;
    c := c * 2 MOD 5;

END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1
    	VAR
    		a: BOOL;
    		b: DWORD;
    		c: INT;
    	END_VAR

    	a := a XOR TRUE;
    	b := b AND b OR b XOR b;
    	c := c MOD 3;
    	c := c * 2 MOD 5;

    END_FUNCTION
    ");
}

#[rstest]
pub fn var_qualifier_on_same_line(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn1 : REAL
    VAR CONSTANT
        A: REAL := 3.14;
        B: REAL := 2.71;
    END_VAR
    VAR
        x: REAL;
    END_VAR

    x := A + B;
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION fn1: REAL
    	VAR CONSTANT
    		A: REAL := 3.14;
    		B: REAL := 2.71;
    	END_VAR
    	VAR
    		x: REAL;
    	END_VAR

    	x := A + B;
    END_FUNCTION
    ");
}

#[rstest]
pub fn var_retain_and_non_retain_qualifiers(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK fb1
    VAR_INPUT RETAIN
        a: INT;
    END_VAR

    VAR_INPUT NON_RETAIN
        b: INT;
    END_VAR

    VAR_OUTPUT RETAIN
        c: INT;
    END_VAR

    VAR_OUTPUT NON_RETAIN
        d: INT;
    END_VAR

    VAR RETAIN
        e: INT;
    END_VAR

    VAR NON_RETAIN
        f: INT;
    END_VAR

    VAR_GLOBAL CONSTANT
        g: INT;
    END_VAR

    VAR_GLOBAL RETAIN
        h: INT;
    END_VAR

    VAR_EXTERNAL CONSTANT
        i: INT;
    END_VAR
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK fb1
    	VAR_INPUT RETAIN
    		a: INT;
    	END_VAR

    	VAR_INPUT NON_RETAIN
    		b: INT;
    	END_VAR

    	VAR_OUTPUT RETAIN
    		c: INT;
    	END_VAR

    	VAR_OUTPUT NON_RETAIN
    		d: INT;
    	END_VAR
    	VAR RETAIN
    		e: INT;
    	END_VAR
    	VAR NON_RETAIN
    		f: INT;
    	END_VAR
    	VAR_GLOBAL CONSTANT
    		g: INT;
    	END_VAR
    	VAR_GLOBAL RETAIN
    		h: INT;
    	END_VAR

    	VAR_EXTERNAL CONSTANT
    		i: INT;
    	END_VAR
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn extern_pragma_formatting(mut with_db: RootDatabase) {
    // Bad formatting: missing spaces
    let source = r#"
{extern'math''abs'}
FUNCTION test : INT
VAR_INPUT IN : INT; END_VAR
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {extern 'math' 'abs'}
    FUNCTION test: INT
    	VAR_INPUT
    		IN: INT;
    	END_VAR
    END_FUNCTION
    ");
}

/// A pragma above a POU starts its own line, after a POU that ends on the
/// line before as well, and formatting again leaves it there: an `extern`
/// written over two lines took its own line once and joined the previous
/// `END_FUNCTION` the second time, the others joined it at once.
#[rstest]
#[case::extern_pragma_over_two_lines("{\nextern 'm' 'n'}")]
#[case::extern_pragma("{extern 'm' 'n'}")]
#[case::test_pragma("{test}")]
#[case::export_pragma("{export}")]
#[case::once_pragma("{once}")]
#[case::must_call_pragma("{must_call}")]
#[case::allow_pragma("{allow 'L0201'}")]
pub fn a_pou_pragma_starts_its_own_line(mut with_db: RootDatabase, #[case] pragma: &str) {
    let source =
        format!("FUNCTION B : INT\nEND_FUNCTION{pragma}\nFUNCTION C : INT\nEND_FUNCTION\n");
    let once = fmt(add_source(&mut with_db, &source).document(&with_db));
    let pragma = once.lines().nth(2).unwrap_or_default().to_string();
    assert_eq!(
        once.lines().take(4).collect::<Vec<_>>(),
        [
            "FUNCTION B: INT",
            "END_FUNCTION",
            pragma.as_str(),
            "FUNCTION C: INT"
        ],
        "{once}"
    );
    assert!(pragma.starts_with('{') && pragma.ends_with('}'), "{once}");
    let mut again = crate::tests::utils::with_db();
    let twice = fmt(add_source(&mut again, &once).document(&again));
    assert_eq!(twice, once);
}

/// `async` sits between `extern` and the module, a space on each side.
#[rstest]
pub fn async_extern_pragma_formatting(mut with_db: RootDatabase) {
    let source = r#"
{extern  async'wasi:clocks/monotonic-clock@0.3.0''wait-for'}
FUNCTION_BLOCK WAIT_FOR
VAR_OUTPUT DONE : BOOL; END_VAR
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {extern async 'wasi:clocks/monotonic-clock@0.3.0' 'wait-for'}
    FUNCTION_BLOCK WAIT_FOR
    	VAR_OUTPUT
    		DONE: BOOL;
    	END_VAR
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn test_pragma_formatting(mut with_db: RootDatabase) {
    let source = r#"
{test}
FUNCTION my_test : INT
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {test}
    FUNCTION my_test: INT
    END_FUNCTION
    ");
}

/// `{export}` and `{once}` each take their own line, like `{test}`, and two
/// above one FUNCTION do not glue onto each other.
#[rstest]
pub fn export_pragma_formatting(mut with_db: RootDatabase) {
    let source = r#"
{once}   {export}
FUNCTION   Setup : INT
    Setup := 1;
END_FUNCTION

NAMESPACE Plant
    // Called by the host on a recipe change.
{export}   FUNCTION Reset : INT
Reset := 0;
END_FUNCTION

{once}
{export}
FUNCTION Other : INT
Other := 0;
END_FUNCTION
END_NAMESPACE
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {once}
    {export}
    FUNCTION Setup: INT
    	Setup := 1;
    END_FUNCTION

    NAMESPACE Plant
    	// Called by the host on a recipe change.
    	{export}
    	FUNCTION Reset: INT
    		Reset := 0;
    	END_FUNCTION

    	{once}
    	{export}
    	FUNCTION Other: INT
    		Other := 0;
    	END_FUNCTION
    END_NAMESPACE
    ");
}

/// `{export 'name'}` is spaced as `{extern}` is: one space before the
/// name, none inside the braces.
#[rstest]
pub fn export_pragma_with_a_name_formatting(mut with_db: RootDatabase) {
    let source = r#"
{  export    'read-coils'  }   FUNCTION ReadCoils : INT
ReadCoils := 0;
END_FUNCTION

{once} {export 'reset-all'}
FUNCTION Reset : INT
Reset := 0;
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {export 'read-coils'}
    FUNCTION ReadCoils: INT
    	ReadCoils := 0;
    END_FUNCTION

    {once}
    {export 'reset-all'}
    FUNCTION Reset: INT
    	Reset := 0;
    END_FUNCTION
    ");
}

#[rstest]
pub fn test_pragma_on_program(mut with_db: RootDatabase) {
    let source = r#"
{test}
PROGRAM my_test
    x := 1;
END_PROGRAM
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {test}
    PROGRAM my_test
    	x := 1;
    END_PROGRAM
    ");
}

#[rstest]
pub fn no_double_blank_line_before_end_namespace(mut with_db: RootDatabase) {
    let source = r#"
NAMESPACE Foo

    FUNCTION_BLOCK Bar
    VAR
        x: INT;
    END_VAR
    END_FUNCTION_BLOCK

END_NAMESPACE
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    NAMESPACE Foo

    	FUNCTION_BLOCK Bar
    		VAR
    			x: INT;
    		END_VAR
    	END_FUNCTION_BLOCK

    END_NAMESPACE
    ");
}

#[rstest]
pub fn long_chained_expression(mut with_db: RootDatabase) {
    // Only one line break in the chain — formatter should break ALL OR operators
    let source = r#"
FUNCTION REVERSE: BYTE
    VAR_INPUT
        IN: BYTE;
    END_VAR

    REVERSE :=
    SHL(IN, 7) OR
    SHR(IN, 7) OR (ROR(IN, 3) AND 2#01000100) OR (ROL(IN, 3) AND 2#00100010) OR (SHL(IN, 1) AND 2#00010000) OR (SHR(IN, 1) AND 2#00001000);
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION REVERSE: BYTE
    	VAR_INPUT
    		IN: BYTE;
    	END_VAR

    	REVERSE := SHL(IN, 7)
    		OR SHR(IN, 7)
    		OR (ROR(IN, 3) AND 2#01000100)
    		OR (ROL(IN, 3) AND 2#00100010)
    		OR (SHL(IN, 1) AND 2#00010000)
    		OR (SHR(IN, 1) AND 2#00001000);
    END_FUNCTION
    ");
}

#[rstest]
pub fn enum_type_formatting(mut with_db: RootDatabase) {
    let source = r#"
TYPE Color : (Red, Green, Blue)
END_TYPE

TYPE Status : INT (Running := 1, Stopped := 2, Error := 3)
END_TYPE
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Color: (Red, Green, Blue);
    END_TYPE

    TYPE
    	Status: INT(Running := 1, Stopped := 2, Error := 3);
    END_TYPE
    ");
}

#[rstest]
pub fn enum_value_formatting(mut with_db: RootDatabase) {
    let source = r#"
TYPE Color : (Red, Green, Blue)
END_TYPE

FUNCTION test : INT
VAR
    c : Color := Color#Red;
END_VAR
    c := Color#Green;
    test := 0;
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Color: (Red, Green, Blue);
    END_TYPE

    FUNCTION test: INT
    	VAR
    		c: Color := Color#Red;
    	END_VAR
    	c := Color#Green;
    	test := 0;
    END_FUNCTION
    ");
}

#[rstest]
pub fn allow_pragma_survives_formatting(mut with_db: RootDatabase) {
    // Both positions: above the POU, above a METHOD, and as a statement —
    // the formatter must keep each on its own line and not touch the names.
    let source = r#"
{allow 'input-assignment'   'self-assignment'}
FUNCTION_BLOCK rebinder
VAR_INPUT x: INT; END_VAR
{allow 'dead-code'}
METHOD poke: INT
{allow   'unused-variable'}
poke := 1;
END_METHOD
x := x;
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    {allow 'input-assignment' 'self-assignment'}
    FUNCTION_BLOCK rebinder
    	VAR_INPUT
    		x: INT;
    	END_VAR
    	{allow 'dead-code'}
    	METHOD poke: INT
    		{allow 'unused-variable'}
    		poke := 1;
    	END_METHOD
    	x := x;
    END_FUNCTION_BLOCK
    ");
}

/// The gate every caller shares. Topiary refused ERROR nodes but formatted a
/// file whose only defect was a MISSING node, which is what `check` reports
/// as E0002; both are refused now, and the message says where.
#[rstest]
#[case::missing_node(
    "FUNCTION f : INT\nVAR acc : INT; END_VAR\n    f := acc + INT#some_call(1, 2, 3);\nEND_FUNCTION\n",
    "line 3"
)]
#[case::error_node("FUNCTION f : INT\n    f := ;;; @@ 1\nEND_FUNCTION\n", "line 2")]
fn an_unparseable_source_is_refused(#[case] source: &str, #[case] where_: &str) {
    let err = formatter::format_source(source).expect_err("must refuse");
    let msg = err.to_string();
    assert!(msg.starts_with("syntax error at "), "{msg}");
    assert!(msg.contains(where_), "names the line: {msg}");
}

#[rstest]
fn a_parseable_source_is_formatted() {
    let out = formatter::format_source("FUNCTION g : INT  g := 2; END_FUNCTION\n").unwrap();
    assert!(out.contains("END_FUNCTION"));
    assert_ne!(out, "FUNCTION g : INT  g := 2; END_FUNCTION\n", "reflowed");
}

/// Every place the grammar makes the terminator optional, written without
/// one. The formatter supplies it, and supplies it once: each case is
/// formatted again from its own output and has to land on the same text.
/// A statement before a jump with its own `;` was left without one: the
/// guard skipped the `RETURN`, a keyword, and saw that `;`.
#[rstest]
pub fn a_missing_terminator_is_supplied_once() {
    const CASES: &[(&str, &str)] = &[
        (
            "type declarations",
            r#"
TYPE t : INT
u : BOOL
END_TYPE
"#,
        ),
        (
            "struct elements",
            r#"
TYPE r :
STRUCT
    a : INT
    b : BOOL
END_STRUCT
END_TYPE
"#,
        ),
        (
            "variable declarations",
            r#"
FUNCTION_BLOCK fb
VAR_INPUT
    a : INT
END_VAR
VAR
    b : BOOL
END_VAR
END_FUNCTION_BLOCK
"#,
        ),
        (
            "an input named R after a BOOL one",
            r#"
FUNCTION_BLOCK ctu
VAR_INPUT
    CU : BOOL
    R : BOOL
    F : BOOL
END_VAR
END_FUNCTION_BLOCK
"#,
        ),
        (
            "a using directive",
            r#"
NAMESPACE ns
END_NAMESPACE
USING ns
"#,
        ),
        (
            "one naming several",
            r#"
NAMESPACE a
END_NAMESPACE
NAMESPACE b
END_NAMESPACE
USING a, b
"#,
        ),
        (
            "assignments and calls",
            r#"
FUNCTION g : INT
END_FUNCTION

FUNCTION f : INT
VAR
    x : INT;
END_VAR
    x := 1
    g()
    RETURN
END_FUNCTION
"#,
        ),
        (
            "inside a case branch",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1: x := 1
    ELSE
        x := 2
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "inside loops",
            r#"
FUNCTION f : INT
VAR
    i : INT;
END_VAR
    FOR i := 1 TO 3 DO
        WHILE TRUE DO
            EXIT
        END_WHILE
    END_FOR
END_FUNCTION
"#,
        ),
        (
            "configuration members",
            r#"
PROGRAM prog
END_PROGRAM

CONFIGURATION c
VAR_GLOBAL
    g : INT
END_VAR
RESOURCE r ON cpu
    TASK t(PRIORITY := 1)
    PROGRAM p WITH t : prog
END_RESOURCE
END_CONFIGURATION
"#,
        ),
        (
            "already terminated",
            r#"
FUNCTION_BLOCK fb
VAR
    a : INT;
END_VAR
    a := 1;
END_FUNCTION_BLOCK
"#,
        ),
        (
            "SUPER, THIS, a call, a path, a raise, EXIT and CONTINUE",
            r#"
FUNCTION_BLOCK base
END_FUNCTION_BLOCK

FUNCTION_BLOCK fb EXTENDS base
VAR
    i : INT;
    inner : base;
END_VAR
METHOD m
END_METHOD
    SUPER()
    THIS.m()
    inner()
    inner
    __RAISE('stop')
    FOR i := 0 TO 1 DO
        EXIT
    END_FOR
    WHILE TRUE DO
        CONTINUE
    END_WHILE
END_FUNCTION_BLOCK
"#,
        ),
        (
            "before a jump that has one",
            r#"
FUNCTION f : INT
VAR
    i : INT;
END_VAR
    FOR i := 1 TO 3 DO
        i := 2 EXIT;
    END_FOR
    WHILE TRUE DO
        i := 3 CONTINUE;
    END_WHILE
    i := 1 RETURN;
END_FUNCTION
"#,
        ),
        (
            "a REPEAT",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    REPEAT
        x := x + 1
    UNTIL x > 3
    END_REPEAT
END_FUNCTION
"#,
        ),
    ];

    assert_snapshot!(formatted(CASES), @r"
    --- type declarations
    TYPE
    	t: INT;
    	u: BOOL;
    END_TYPE
    --- struct elements
    TYPE
    	r: STRUCT
    		a: INT;
    		b: BOOL;
    	END_STRUCT;
    END_TYPE
    --- variable declarations
    FUNCTION_BLOCK fb
    	VAR_INPUT
    		a: INT;
    	END_VAR
    	VAR
    		b: BOOL;
    	END_VAR
    END_FUNCTION_BLOCK
    --- an input named R after a BOOL one
    FUNCTION_BLOCK ctu
    	VAR_INPUT
    		CU: BOOL;
    		R: BOOL;
    		F: BOOL;
    	END_VAR
    END_FUNCTION_BLOCK
    --- a using directive
    NAMESPACE ns
    END_NAMESPACE
    USING ns;
    --- one naming several
    NAMESPACE a
    END_NAMESPACE
    NAMESPACE b
    END_NAMESPACE
    USING a, b;
    --- assignments and calls
    FUNCTION g: INT
    END_FUNCTION

    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	x := 1;
    	g();
    	RETURN;
    END_FUNCTION
    --- inside a case branch
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1: x := 1;
    	ELSE
    		x := 2;
    	END_CASE;
    END_FUNCTION
    --- inside loops
    FUNCTION f: INT
    	VAR
    		i: INT;
    	END_VAR
    	FOR i := 1 TO 3 DO
    		WHILE TRUE DO
    			EXIT;
    		END_WHILE;
    	END_FOR;
    END_FUNCTION
    --- configuration members
    PROGRAM prog
    END_PROGRAM
    CONFIGURATION c
    	VAR_GLOBAL
    		g: INT;
    	END_VAR
    	RESOURCE r ON cpu
    		TASK t(PRIORITY := 1);
    		PROGRAM p WITH t: prog;
    	END_RESOURCE
    END_CONFIGURATION
    --- already terminated
    FUNCTION_BLOCK fb
    	VAR
    		a: INT;
    	END_VAR
    	a := 1;
    END_FUNCTION_BLOCK
    --- SUPER, THIS, a call, a path, a raise, EXIT and CONTINUE
    FUNCTION_BLOCK base
    END_FUNCTION_BLOCK

    FUNCTION_BLOCK fb EXTENDS base
    	VAR
    		i: INT;
    		inner: base;
    	END_VAR
    	METHOD m
    	END_METHOD
    	SUPER();
    	THIS.m();
    	inner();
    	inner;
    	__RAISE('stop');
    	FOR i := 0 TO 1 DO
    		EXIT;
    	END_FOR;
    	WHILE TRUE DO
    		CONTINUE;
    	END_WHILE;
    END_FUNCTION_BLOCK
    --- before a jump that has one
    FUNCTION f: INT
    	VAR
    		i: INT;
    	END_VAR
    	FOR i := 1 TO 3 DO
    		i := 2;
    		EXIT;
    	END_FOR;
    	WHILE TRUE DO
    		i := 3;
    		CONTINUE;
    	END_WHILE;
    	i := 1;
    	RETURN;
    END_FUNCTION
    --- a REPEAT
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	REPEAT
    		x := x + 1;
    	UNTIL x > 3
    	END_REPEAT;
    END_FUNCTION
    ");
}

/// A USING directive carries its own terminator, so the guard that stops a
/// second one has to look inside the node. Every shape the grammar allows,
/// including the places a directive may stand.
#[rstest]
pub fn a_using_directive_is_terminated_once() {
    const CASES: &[(&str, &str)] = &[
        (
            "one name",
            r#"
NAMESPACE a
END_NAMESPACE
USING a
"#,
        ),
        (
            "several names",
            r#"
NAMESPACE a
END_NAMESPACE
NAMESPACE b
END_NAMESPACE
NAMESPACE c
END_NAMESPACE
USING a, b, c
"#,
        ),
        (
            "a dotted path",
            r#"
NAMESPACE a
NAMESPACE b
END_NAMESPACE
END_NAMESPACE
USING a.b
"#,
        ),
        (
            "a dotted path among names",
            r#"
NAMESPACE a
NAMESPACE b
END_NAMESPACE
END_NAMESPACE
USING a.b, a
"#,
        ),
        (
            "one directive already terminated",
            r#"
NAMESPACE a
END_NAMESPACE
NAMESPACE b
END_NAMESPACE
USING a;
USING b
"#,
        ),
        (
            "inside a namespace",
            r#"
NAMESPACE a
END_NAMESPACE

NAMESPACE outer
USING a
FUNCTION f : INT
END_FUNCTION
END_NAMESPACE
"#,
        ),
        (
            "inside a POU",
            r#"
NAMESPACE a
END_NAMESPACE

FUNCTION_BLOCK fb
USING a
END_FUNCTION_BLOCK
"#,
        ),
    ];

    assert_snapshot!(formatted(CASES), @r"
    --- one name
    NAMESPACE a
    END_NAMESPACE
    USING a;
    --- several names
    NAMESPACE a
    END_NAMESPACE
    NAMESPACE b
    END_NAMESPACE
    NAMESPACE c
    END_NAMESPACE
    USING a, b, c;
    --- a dotted path
    NAMESPACE a
    	NAMESPACE b
    	END_NAMESPACE
    END_NAMESPACE
    USING a.b;
    --- a dotted path among names
    NAMESPACE a
    	NAMESPACE b
    	END_NAMESPACE
    END_NAMESPACE
    USING a.b, a;
    --- one directive already terminated
    NAMESPACE a
    END_NAMESPACE
    NAMESPACE b
    END_NAMESPACE
    USING a;
    USING b;
    --- inside a namespace
    NAMESPACE a
    END_NAMESPACE

    NAMESPACE outer
    	USING a;
    	FUNCTION f: INT
    	END_FUNCTION
    END_NAMESPACE
    --- inside a POU
    NAMESPACE a
    END_NAMESPACE

    FUNCTION_BLOCK fb
    	USING a;
    END_FUNCTION_BLOCK
    ");
}

/// A CASE branch holds a statement list, and the statement itself takes a
/// terminator after END_CASE. An empty branch has nothing to terminate.
#[rstest]
pub fn a_case_statement_is_terminated_once() {
    const CASES: &[(&str, &str)] = &[
        (
            "ranges and lists",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1..5: x := 1
    6, 8: x := 2
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "an else branch only",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    ELSE
        x := 9
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "an empty branch",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1:
    2: x := 2
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "several statements in a branch",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1:
        x := 1
        x := 2
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "a nested case",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1:
        CASE x OF
        2: x := 2
        END_CASE
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "a branch holding an IF",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1:
        IF TRUE THEN
            x := 1
        END_IF
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "inside a loop",
            r#"
FUNCTION f : INT
VAR
    i : INT;
END_VAR
    FOR i := 1 TO 3 DO
        CASE i OF
        1: i := 1
        END_CASE
    END_FOR
END_FUNCTION
"#,
        ),
        (
            "enum selectors",
            r#"
TYPE m : (a, b); END_TYPE

FUNCTION f : INT
VAR
    x : m;
END_VAR
    CASE x OF
    m#a: x := m#b
    END_CASE
END_FUNCTION
"#,
        ),
        (
            "already terminated",
            r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    CASE x OF
    1: x := 1;
    END_CASE;
END_FUNCTION
"#,
        ),
    ];

    assert_snapshot!(formatted(CASES), @r"
    --- ranges and lists
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1..5: x := 1;
    		6, 8: x := 2;
    	END_CASE;
    END_FUNCTION
    --- an else branch only
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    	ELSE
    		x := 9;
    	END_CASE;
    END_FUNCTION
    --- an empty branch
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1:
    		2: x := 2;
    	END_CASE;
    END_FUNCTION
    --- several statements in a branch
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1:
    			x := 1;
    			x := 2;
    	END_CASE;
    END_FUNCTION
    --- a nested case
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1:
    			CASE x OF
    				2: x := 2;
    			END_CASE;
    	END_CASE;
    END_FUNCTION
    --- a branch holding an IF
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1:
    			IF TRUE THEN
    				x := 1;
    			END_IF;
    	END_CASE;
    END_FUNCTION
    --- inside a loop
    FUNCTION f: INT
    	VAR
    		i: INT;
    	END_VAR
    	FOR i := 1 TO 3 DO
    		CASE i OF
    			1: i := 1;
    		END_CASE;
    	END_FOR;
    END_FUNCTION
    --- enum selectors
    TYPE
    	m: (a, b);
    END_TYPE

    FUNCTION f: INT
    	VAR
    		x: m;
    	END_VAR
    	CASE x OF
    		m#a: x := m#b;
    	END_CASE;
    END_FUNCTION
    --- already terminated
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR
    	CASE x OF
    		1: x := 1;
    	END_CASE;
    END_FUNCTION
    ");
}

/// Formats each case and its own output, refusing any that does not land on
/// the same text twice, and renders them for one snapshot.
fn formatted(cases: &[(&str, &str)]) -> String {
    let mut rendered = String::new();
    for (label, source) in cases {
        let once = formatter::format_source(source).expect("formats");
        let twice = formatter::format_source(&once).expect("formats again");
        assert_eq!(once, twice, "{label}: a second pass changed the text");
        assert!(!once.contains(";;"), "{label}: wrote a second terminator");

        rendered.push_str(&format!("--- {label}\n{once}"));
    }
    rendered
}

/// The `;` is a terminator and nothing else: a source with every `;` and the
/// same source with none format to one text, and that text formats to
/// itself. The layout used to hang on the `;` token, so the two differed,
/// and a file settled only on its second pass, once the `;` the first pass
/// wrote in had become a token. Every statement kind, blocks on one line and
/// on several, CASE branches, declarations and comments after a statement or
/// a closing keyword.
#[rstest]
#[case::statements(
    r#"
FUNCTION_BLOCK base
END_FUNCTION_BLOCK

FUNCTION_BLOCK fb EXTENDS base
VAR
    x : INT;
    y : INT;
    inner : base;
END_VAR
METHOD m
END_METHOD
    x := 1;
    y := x + 2;
    inner();
    inner;
    THIS.m();
    SUPER();
    __RAISE('stop');
    {allow 'self-assignment'}
    x := x;
    RETURN;
END_FUNCTION_BLOCK
"#
)]
#[case::blocks(
    r#"
FUNCTION f : INT
VAR
    x : INT;
    y : INT;
END_VAR
    IF x = 1 THEN
        y := 1;
    ELSIF x = 2 THEN
        y := 2;
    ELSE
        y := 3;
    END_IF;
    FOR x := 0 TO 2 DO
        IF x = 1 THEN
            CONTINUE;
        END_IF;
        y := y + 1;
    END_FOR;
    WHILE x > 5 DO
        x := x - 1;
        IF x = 7 THEN
            EXIT;
        END_IF;
    END_WHILE;
    REPEAT
        x := x + 1;
    UNTIL x > 3
    END_REPEAT;
    f := y;
END_FUNCTION
"#
)]
#[case::blocks_on_one_line(
    r#"
FUNCTION f : INT
VAR
    x : INT;
END_VAR
    WHILE x > 5 DO x := x - 1; IF x = 7 THEN EXIT; END_IF; END_WHILE;
    IF x = 1 THEN x := 2; ELSE x := 3; END_IF;
    FOR x := 0 TO 2 DO x := 1; END_FOR;
    REPEAT x := x + 1; UNTIL x > 3 END_REPEAT;
    CASE x OF 1: x := 1; 2: x := 2; ELSE x := 0; END_CASE;
    f := x;
END_FUNCTION
"#
)]
#[case::case_branches(
    r#"
FUNCTION f : INT
VAR
    x : INT;
    y : INT;
END_VAR
    CASE x OF
        1: y := 1;
        2:
            y := 2;
            x := 3;
        3, 4: y := 3;
           x := 4;
        5: IF y = 1 THEN y := 5; END_IF;
        6:
            CASE y OF
                1: y := 6;
            END_CASE;
    ELSE
        y := 0;
    END_CASE;
    f := y;
END_FUNCTION
"#
)]
#[case::declarations(
    r#"
USING Std.Unit;
TYPE
    Pt : STRUCT x : INT; y : INT; END_STRUCT;
    Row : ARRAY[0..1] OF INT;
    Mode : (Off, On);
END_TYPE

FUNCTION_BLOCK Fb
VAR_INPUT a : INT; b : INT := 2; END_VAR
VAR_OUTPUT q : INT; END_VAR
VAR n : INT; END_VAR
VAR_TEMP t : INT; END_VAR
    q := a + b + n;
END_FUNCTION_BLOCK

FUNCTION_BLOCK Drive
VAR out AT %Q* : INT; END_VAR
END_FUNCTION_BLOCK

PROGRAM Main
VAR fb : Fb; d : Drive; END_VAR
    fb(a := 1);
END_PROGRAM

CONFIGURATION Cfg
VAR_GLOBAL g : INT; END_VAR
VAR_CONFIG
    Res.P1.d.out AT %QW0 : INT;
END_VAR
    RESOURCE Res ON CPU
        TASK T(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM P1 WITH T : Main;
    END_RESOURCE
END_CONFIGURATION
"#
)]
#[case::using_directives(
    r#"
NAMESPACE Lib
END_NAMESPACE
USING Lib; // after
USING Lib; (* after too *)
FUNCTION f : INT
USING Lib; // in a body
VAR x : INT; END_VAR
    x := 1; // one
    f := x;
END_FUNCTION
"#
)]
#[case::comments(
    r#"
FUNCTION f : INT
VAR
    x : INT; // one
    y : INT; (* two *)
END_VAR // after the section
    x := 1; // one
    y := 2; (* two *)
    IF x = 1 THEN // why
        x := 3; // three
        // alone
    ELSE // other
        x := 4;
    END_IF; // closed
    // alone again
    f := x; /* last */
END_FUNCTION // done
"#
)]
fn a_terminator_carries_no_layout(#[case] with: &str) {
    let without = with.replace(';', "");
    let once = formatter::format_source(with).expect("formats");
    let bare = formatter::format_source(&without).expect("formats without terminators");
    assert_eq!(once, bare, "the layout depended on the `;`");
    let twice = formatter::format_source(&once).expect("formats again");
    assert_eq!(once, twice, "a second pass changed the text");
    assert!(!once.contains(";;"), "wrote a second terminator:\n{once}");
}

/// The empty statement, a `;` of its own, is kept where it stands: on its
/// line, after a statement's own `;`, or alone in a branch. The formatter
/// adds nothing to it and takes nothing from it.
#[rstest]
fn an_empty_statement_keeps_its_line() {
    let source = r#"
FUNCTION f : INT
VAR x : INT; END_VAR;
    ;
    x := 1;;
    IF x = 1 THEN ; END_IF;
    CASE x OF
        1: ;
        2: x := 2;;
    ELSE ;
    END_CASE;
    ;;
    f := x;
END_FUNCTION
"#;
    let once = formatter::format_source(source).expect("formats");
    let twice = formatter::format_source(&once).expect("formats again");
    assert_eq!(once, twice, "a second pass changed the text");
    assert_snapshot!(once, @r"
    FUNCTION f: INT
    	VAR
    		x: INT;
    	END_VAR;
    	;
    	x := 1;;
    	IF x = 1 THEN
    		;
    	END_IF;
    	CASE x OF
    		1: ;
    		2: x := 2;;
    	ELSE
    		;
    	END_CASE;
    	;;
    	f := x;
    END_FUNCTION
    ");
}

/// A comment after a `;`, or after a closing keyword with no `;` yet, stays
/// on its line. The comment is the function's child, not the statement
/// list's, so a rule on the `;` could not see it and broke the line before
/// it on the second pass.
#[rstest]
fn a_comment_after_a_terminator_stays_on_its_line() {
    let source = r#"
FUNCTION MyFn
    VAR
        test: INT //;
        test2: INT //;
    END_VAR //;

    IF test > test2 THEN
        //;
    END_IF  //;
    test := test2; // assigns
END_FUNCTION
"#;
    let once = formatter::format_source(source).expect("formats");
    let twice = formatter::format_source(&once).expect("formats again");
    assert_eq!(once, twice, "a second pass changed the text");
    assert_snapshot!(once, @r"
    FUNCTION MyFn
    	VAR
    		test: INT; //;
    		test2: INT; //;
    	END_VAR //;

    	IF test > test2 THEN
    		//;
    	END_IF; //;
    	test := test2; // assigns
    END_FUNCTION
    ");
}

/// What a recovery rule of the grammar parsed is a syntax error `check`
/// reports, and nothing to format: `x := ;` was written `x :=;`.
#[rstest]
#[case::empty_right_hand_side(
    "FUNCTION f : INT
VAR x : INT; END_VAR
    x := ;
END_FUNCTION
",
    "line 3"
)]
#[case::assignment_in_a_condition(
    "FUNCTION f : INT
VAR x : INT; END_VAR
    IF x := 1 THEN
    END_IF;
END_FUNCTION
",
    "line 3"
)]
fn a_recovered_syntax_error_is_refused(#[case] source: &str, #[case] where_: &str) {
    let err = formatter::format_source(source).expect_err("must refuse");
    let msg = err.to_string();
    assert!(msg.starts_with("syntax error at "), "{msg}");
    assert!(msg.contains(where_), "names the line: {msg}");
}

/// Two tokens the spacing rules missed: `REF_TO` in a VAR_TEMP, where the
/// grammar keeps the bare keyword, was glued to its type as `REF_TOINT`,
/// and the `*` of a partial address was spaced like a multiplication,
/// `%Q *`.
#[rstest]
fn a_var_temp_reference_and_a_partial_address_keep_their_spelling() {
    let source = r#"
FUNCTION_BLOCK D
VAR_TEMP p : REF_TO INT; END_VAR
VAR q : REF_TO INT; out AT %Q* : INT; END_VAR
END_FUNCTION_BLOCK
"#;
    let once = formatter::format_source(source).expect("formats");
    assert_snapshot!(once, @r"
    FUNCTION_BLOCK D
    	VAR_TEMP
    		p: REF_TO INT;
    	END_VAR
    	VAR
    		q: REF_TO INT;
    		out AT %Q*: INT;
    	END_VAR
    END_FUNCTION_BLOCK
    ");
}

/// A sign before a based literal is the unary operator and is spaced as one,
/// where the sign of `-16` is part of its token. Either spelling formats to the
/// same text, which parses again.
#[rstest]
#[case::written_together("-16#10")]
#[case::written_apart("- 16#10")]
fn a_sign_before_a_based_literal_is_spaced_as_an_operator(#[case] literal: &str) {
    let source = format!(
        "PROGRAM m\nVAR a : INT := {literal}; END_VAR\na := a - {literal};\na := -16;\nCASE a OF\n{literal}: a := 1;\nEND_CASE;\nEND_PROGRAM\n"
    );
    let once = formatter::format_source(&source).expect("formats");
    assert_snapshot!(once, @r"
    PROGRAM m
    	VAR
    		a: INT := - 16#10;
    	END_VAR
    	a := a - - 16#10;
    	a := -16;
    	CASE a OF
    		- 16#10: a := 1;
    	END_CASE;
    END_PROGRAM
    ");
    assert_eq!(formatter::format_source(&once).expect("formats"), once);
}

/// A fold by a word keeps its space, where `valuesMIN` would be another name.
#[rstest]
fn a_fold_by_a_word_keeps_its_space() {
    let source = r#"
FUNCTION F : INT
VAR_INPUT values : INT...; END_VAR
F := ...values MIN;
F := ...values   max   + 1;
F := ...values+;
END_FUNCTION
"#;
    let once = formatter::format_source(source).expect("formats");
    assert_snapshot!(once, @r"
    FUNCTION F: INT
    	VAR_INPUT
    		values: INT...;
    	END_VAR
    	F := ...values MIN;
    	F := ...values max + 1;
    	F := ...values+;
    END_FUNCTION
    ");
    assert_eq!(formatter::format_source(&once).expect("formats"), once);
}

/// A read by position stays together, `...` against its name and the index
/// against its brackets.
#[rstest]
fn a_read_by_position_stays_together() {
    let source = r#"
FUNCTION F : INT
VAR_INPUT k : INT; values : INT...; END_VAR
F := ...values[k];
F := ... values [ k + 1 ] ;
F := ...values[...values[0]] + ...values[1] * 2;
F := - ...values[0];
END_FUNCTION
"#;
    let once = formatter::format_source(source).expect("formats");
    assert_snapshot!(once, @r"
    FUNCTION F: INT
    	VAR_INPUT
    		k: INT;
    		values: INT...;
    	END_VAR
    	F := ...values[k];
    	F := ...values[k + 1];
    	F := ...values[...values[0]] + ...values[1] * 2;
    	F := - ...values[0];
    END_FUNCTION
    ");
    assert_eq!(formatter::format_source(&once).expect("formats"), once);
}

/// A terminator behind a comment or a pragma is seen, in every section, and
/// one missing there goes before the comment. The guard looked at the next
/// node only, so `x : INT (* c *);` was given a second `;`, which TYPE,
/// STRUCT and VAR sections refuse: a file that checked clean stopped
/// parsing. A pragma the grammar has no rule for keeps its text and its
/// line: `{attribute 'hide'}` came out as `{}`, pulled onto the `VAR` line.
#[rstest]
fn a_terminator_behind_a_comment_or_a_pragma_is_seen() {
    let source = r#"
TYPE
    Pt : STRUCT x : INT (* c *); y : INT {attribute 'z'}; END_STRUCT;
    Mode : (Off, On) (* c *);
    Row : ARRAY[0..1] OF INT {attribute 'r'};
END_TYPE

FUNCTION_BLOCK Fb
VAR
    {attribute 'hide'}
    a : INT (* c *);
    b : INT {attribute 'b'};
    c : INT; // ok
    d : INT (* none *)
END_VAR
    a := 1 (* c *);
    b := 2 // none
    IF a = 1 THEN
        c := 3;
    END_IF; // closed
    // alone
    d := 4;
END_FUNCTION_BLOCK
"#;
    let once = formatter::format_source(source).expect("formats");
    let twice = formatter::format_source(&once).expect("its output formats");
    assert_eq!(once, twice, "a second pass changed the text");
    assert!(
        formatter::accepts(&once),
        "the output does not parse:\n{once}"
    );
    assert_snapshot!(once, @r"
    TYPE
    	Pt: STRUCT
    		x: INT (* c *);
    		y: INT {attribute 'z'};
    	END_STRUCT;
    	Mode: (Off, On) (* c *);
    	Row: ARRAY[0..1] OF INT {attribute 'r'};
    END_TYPE

    FUNCTION_BLOCK Fb
    	VAR
    		{attribute 'hide'}
    		a: INT (* c *);
    		b: INT {attribute 'b'};
    		c: INT; // ok
    		d: INT; (* none *)
    	END_VAR
    	a := 1 (* c *);
    	b := 2; // none
    	IF a = 1 THEN
    		c := 3;
    	END_IF; // closed
    	// alone
    	d := 4;
    END_FUNCTION_BLOCK
    ");
}

/// A comment counts its own nesting, and the formatter writes it as it
/// stands, nested comments included.
#[rstest]
fn a_nested_comment_is_written_as_it_stands() {
    let source = r#"
(* outer (* inner *) still outer *)
FUNCTION f : INT
    /* a /* b */ c */ f := 1;
END_FUNCTION
"#;
    let once = formatter::format_source(source).expect("formats");
    assert_eq!(
        once,
        formatter::format_source(&once).expect("formats again")
    );
    assert_snapshot!(once, @r"
    (* outer (* inner *) still outer *)
    FUNCTION f: INT
    	/* a /* b */ c */
    	f := 1;
    END_FUNCTION
    ");
}

/// A `__TRY`: its clauses at its level, each body under its clause, a
/// nested one in a `__CATCH`, and a `__FINALLY` with no `__CATCH`. The
/// result formats to itself.
#[rstest]
pub fn try_statement(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION fn
VAR e : STRING; END_VAR
__TRY
__RAISE('x');
__CATCH (e)
fn := 1;
__TRY fn := 3; __CATCH fn := 4; __END_TRY;
__FINALLY
fn := 2;
__END_TRY
__TRY
fn := 5;
__FINALLY
__END_TRY
END_FUNCTION
"#;

    let document = add_source(&mut with_db, source).document(&with_db);
    let formatted = fmt(document);
    assert_snapshot!(formatted, @r"
    FUNCTION fn
    	VAR
    		e: STRING;
    	END_VAR
    	__TRY
    		__RAISE('x');
    	__CATCH(e)
    		fn := 1;
    		__TRY
    			fn := 3;
    		__CATCH
    			fn := 4;
    		__END_TRY;
    	__FINALLY
    		fn := 2;
    	__END_TRY;
    	__TRY
    		fn := 5;
    	__FINALLY
    	__END_TRY;
    END_FUNCTION
    ");

    let again = add_source(&mut with_db, &formatted).document(&with_db);
    assert_eq!(fmt(again), formatted, "a fixed point");
}

/// `[3] := 7` is written as read: the index against its brackets, the
/// `:=` spaced.
#[rstest]
pub fn an_element_at_its_index(mut with_db: RootDatabase) {
    let source = "FUNCTION f\nVAR\na : ARRAY[0..9] OF INT := [ [ 3 ]:=7,8,[ 5 ] := 1 ];\nEND_VAR\nEND_FUNCTION\n";

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION f
    	VAR
    		a: ARRAY[0..9] OF INT := [[3] := 7, 8, [5] := 1];
    	END_VAR
    END_FUNCTION
    ");
}

/// `SUPER()` is written against its parentheses however it was spaced: they
/// are two tokens, as a call's are.
#[rstest]
pub fn the_base_body_s_call_spaced(mut with_db: RootDatabase) {
    let source = "FUNCTION_BLOCK base\nEND_FUNCTION_BLOCK\nFUNCTION_BLOCK a EXTENDS base\nSUPER ( );\nEND_FUNCTION_BLOCK\nFUNCTION_BLOCK b EXTENDS base\nSUPER(   );\nEND_FUNCTION_BLOCK\n";

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK base
    END_FUNCTION_BLOCK
    FUNCTION_BLOCK a EXTENDS base
    	SUPER();
    END_FUNCTION_BLOCK
    FUNCTION_BLOCK b EXTENDS base
    	SUPER();
    END_FUNCTION_BLOCK
    ");
}

/// A struct element's `RETAIN` keeps its space from the name.
#[rstest]
pub fn a_retained_struct_element(mut with_db: RootDatabase) {
    let source = "TYPE\nCounter : STRUCT\nRETAIN count:DINT;\nNON_RETAIN   scratch : INT;\nEND_STRUCT;\nEND_TYPE\n";

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	Counter: STRUCT
    		RETAIN count: DINT;
    		NON_RETAIN scratch: INT;
    	END_STRUCT;
    END_TYPE
    ");
}

/// The qualifier on an element of a struct written in place, on one
/// holding a struct of its own, and split from its name.
#[rstest]
pub fn a_retained_element_of_a_struct_written_in_place(mut with_db: RootDatabase) {
    let source = "TYPE\nA : STRUCT\nRETAIN e : STRUCT x : DINT; NON_RETAIN y : DINT; END_STRUCT;\nRETAIN\ni : DINT;\nEND_STRUCT;\nEND_TYPE\nCONFIGURATION Cfg\nVAR_GLOBAL\nk : STRUCT RETAIN a : DINT; b : DINT; END_STRUCT;\nEND_VAR\nRESOURCE Res ON CPU\nTASK T(INTERVAL := T#10ms, PRIORITY := 1);\nEND_RESOURCE\nEND_CONFIGURATION\n";

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    TYPE
    	A: STRUCT
    		RETAIN e: STRUCT
    			x: DINT;
    			NON_RETAIN y: DINT;
    		END_STRUCT;
    		RETAIN i: DINT;
    	END_STRUCT;
    END_TYPE
    CONFIGURATION Cfg
    	VAR_GLOBAL
    		k: STRUCT
    			RETAIN a: DINT;
    			b: DINT;
    		END_STRUCT;
    	END_VAR
    	RESOURCE Res ON CPU
    		TASK T(INTERVAL := T#10ms, PRIORITY := 1);
    	END_RESOURCE
    END_CONFIGURATION
    ");
}

#[rstest]
pub fn in_out_section_with_a_qualifier(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION_BLOCK Counter
VAR_IN_OUT RETAIN count: INT := 0; END_VAR
VAR_IN_OUT NON_RETAIN
step: INT := 1;
END_VAR
count := count + step;
END_FUNCTION_BLOCK
"#;

    let document = add_source(&mut with_db, source).document(&with_db);

    assert_snapshot!(fmt(document), @r"
    FUNCTION_BLOCK Counter
    	VAR_IN_OUT RETAIN
    		count: INT := 0;
    	END_VAR
    	VAR_IN_OUT NON_RETAIN
    		step: INT := 1;
    	END_VAR
    	count := count + step;
    END_FUNCTION_BLOCK
    ");
}

#[rstest]
pub fn assignment_chain(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION f : INT
VAR a,b,c:INT; w : WORD; arr : ARRAY[0..3] OF BOOL; END_VAR
a:=b:=c:=1;
w.%X3:=arr[a]:=  TRUE;
f:=a;
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    assert_snapshot!(fmt(file.document(&with_db)), @r"
    FUNCTION f: INT
    	VAR
    		a, b, c: INT;
    		w: WORD;
    		arr: ARRAY[0..3] OF BOOL;
    	END_VAR
    	a := b := c := 1;
    	w.%X3 := arr[a] := TRUE;
    	f := a;
    END_FUNCTION
    ");
}

/// A chain with operators in it is laid out as one: each operator spaced,
/// the `;` written in.
#[rstest]
pub fn assignment_chain_with_operators(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION f : INT
VAR a,b,c:INT; arr : ARRAY[0..3] OF INT; END_VAR
a:=b+=1;arr[a]+=c:=  2
a+=b-=c*=2;
f:=a;
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    assert_snapshot!(fmt(file.document(&with_db)), @r"
    FUNCTION f: INT
    	VAR
    		a, b, c: INT;
    		arr: ARRAY[0..3] OF INT;
    	END_VAR
    	a := b += 1;
    	arr[a] += c := 2;
    	a += b -= c *= 2;
    	f := a;
    END_FUNCTION
    ");
}

#[rstest]
pub fn compound_assignment(mut with_db: RootDatabase) {
    let source = r#"
FUNCTION f : INT
VAR a,b:INT; arr : ARRAY[0..3] OF INT; END_VAR
a+=1;arr[a]   -=b*2;
b*=   3;a/=2;
CASE a OF 1: b+=1; END_CASE
f:=a;
END_FUNCTION
"#;
    let file = add_source(&mut with_db, source);
    assert_snapshot!(fmt(file.document(&with_db)), @r"
    FUNCTION f: INT
    	VAR
    		a, b: INT;
    		arr: ARRAY[0..3] OF INT;
    	END_VAR
    	a += 1;
    	arr[a] -= b * 2;
    	b *= 3;
    	a /= 2;
    	CASE a OF
    		1: b += 1;
    	END_CASE;
    	f := a;
    END_FUNCTION
    ");
}

/// `VAR_CONSTANT` at the top of a file and in a NAMESPACE is laid out as a
/// POU's sections are: its keyword on its own line, a declaration a line.
#[rstest]
pub fn constant_sections(mut with_db: RootDatabase) {
    let source = r#"
VAR_CONSTANT ROWS:INT:=10; LEN : INT := 32; END_VAR
NAMESPACE Limits
VAR_CONSTANT LOW,HIGH:DINT:=4;END_VAR
TYPE Span : ARRAY[LOW..HIGH] OF BYTE; END_TYPE
END_NAMESPACE
"#;
    let file = add_source(&mut with_db, source);
    assert_snapshot!(fmt(file.document(&with_db)), @r"
    VAR_CONSTANT
    	ROWS: INT := 10;
    	LEN: INT := 32;
    END_VAR
    NAMESPACE Limits
    	VAR_CONSTANT
    		LOW, HIGH: DINT := 4;
    	END_VAR
    	TYPE
    		Span: ARRAY[LOW..HIGH] OF BYTE;
    	END_TYPE
    END_NAMESPACE
    ");
}

/// Values without a name in a struct's parentheses are spaced as a list,
/// wherever they nest, and the text is formatted once.
#[rstest]
pub fn values_without_a_name(mut with_db: RootDatabase) {
    let source = "FUNCTION f\nVAR\nrows : ARRAY[0..1] OF Point := [(1,2),(3,  4)];\nkept : ARRAY[0..0] OF Point := [ ( (),4 ) ];\nnested : Holder := (p := (y := 3,4) , 5);\nEND_VAR\nEND_FUNCTION\n";

    let document = add_source(&mut with_db, source).document(&with_db);
    let formatted = fmt(document);
    assert_snapshot!(formatted, @r"
    FUNCTION f
    	VAR
    		rows: ARRAY[0..1] OF Point := [(1, 2), (3, 4)];
    		kept: ARRAY[0..0] OF Point := [((), 4)];
    		nested: Holder := (p := (y := 3, 4), 5);
    	END_VAR
    END_FUNCTION
    ");

    let again = add_source(&mut with_db, &formatted).document(&with_db);
    assert_eq!(fmt(again), formatted, "a fixed point");
}
