// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Resources: a handle is its resource's own type, a UDINT under the name
//! of the resource, from another interface by its full name; a resource's
//! constructor, methods and static functions are FUNCTIONs named after it,
//! a method taking the handle it is called on first as `self`; an async
//! method is a block; the drop lets go of a handle the host gave.

use db::RootDatabase;
use insta::assert_snapshot;
use rstest::rstest;

use super::checked;
use crate::tests::utils::with_db;

/// Every kind of function a resource has, and its drop; an alias of the
/// resource names its type.
#[rstest]
fn a_resource_s_functions_and_its_drop(mut with_db: RootDatabase) {
    assert_snapshot!(checked(&mut with_db, r#"
        package acme:example@0.3.0;

        interface files {
            resource descriptor {
                constructor(mode: u32);
                size: func() -> u64;
                resize: func(to: u64) -> bool;
                open: static func(at: u32) -> descriptor;
                flush: async func();
                read-at: async func(offset: u64) -> u32;
            }
            type file = descriptor;
        }

        world example {
            import files;
        }
    "#), @r"
    // acme-example-files.st
    NAMESPACE INTERNAL Acme
    	NAMESPACE Example
    		NAMESPACE Files
    			TYPE {transient} DESCRIPTOR : UDINT; END_TYPE

    			/* Lets go of `handle` for `DESCRIPTOR_DROP`. */
    			{extern 'acme:example/files@0.3.0' '[resource-drop]descriptor'}
    			FUNCTION PRIVATE DESCRIPTOR_DROP_RAW
    			VAR_INPUT
    				handle : DESCRIPTOR;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `descriptor` the host gave. Each
    			   variable of `DESCRIPTOR` kept between scans that holds it is set to 0:
    			   the instance may give its number to a later handle. */
    			FUNCTION DESCRIPTOR_DROP
    			VAR_INPUT
    				handle : DESCRIPTOR;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				DESCRIPTOR_DROP_RAW(handle := handle);
    			END_FUNCTION

    			TYPE FILE : DESCRIPTOR; END_TYPE

    			{extern 'acme:example/files@0.3.0' '[constructor]descriptor'}
    			FUNCTION DESCRIPTOR_NEW : DESCRIPTOR
    			VAR_INPUT
    				mode : UDINT;
    			END_VAR
    			END_FUNCTION

    			{extern 'acme:example/files@0.3.0' '[method]descriptor.size'}
    			FUNCTION DESCRIPTOR_SIZE : ULINT
    			VAR_INPUT
    				self : DESCRIPTOR;
    			END_VAR
    			END_FUNCTION

    			{extern 'acme:example/files@0.3.0' '[method]descriptor.resize'}
    			FUNCTION DESCRIPTOR_RESIZE : BOOL
    			VAR_INPUT
    				self : DESCRIPTOR;
    				to_ : ULINT;
    			END_VAR
    			END_FUNCTION

    			{extern 'acme:example/files@0.3.0' '[static]descriptor.open'}
    			FUNCTION DESCRIPTOR_OPEN : DESCRIPTOR
    			VAR_INPUT
    				at_ : UDINT;
    			END_VAR
    			END_FUNCTION

    			{extern async 'acme:example/files@0.3.0' '[method]descriptor.flush'}
    			FUNCTION_BLOCK DESCRIPTOR_FLUSH
    			VAR_INPUT
    				self : DESCRIPTOR;
    			END_VAR
    			VAR_OUTPUT
    				DONE : BOOL;
    			END_VAR
    			END_FUNCTION_BLOCK

    			{extern async 'acme:example/files@0.3.0' '[method]descriptor.read-at'}
    			FUNCTION_BLOCK DESCRIPTOR_READ_AT
    			VAR_INPUT
    				self : DESCRIPTOR;
    				offset : ULINT;
    			END_VAR
    			VAR_OUTPUT
    				DONE : BOOL;
    				value : UDINT;
    			END_VAR
    			END_FUNCTION_BLOCK
    		END_NAMESPACE
    	END_NAMESPACE
    END_NAMESPACE
    ");
}

/// A constructor that takes nothing, and handles owned and borrowed, of
/// this interface's resources and of another's, in and out, each its
/// resource's type.
#[rstest]
fn handles_go_in_and_come_back_as_their_resource_s_type(mut with_db: RootDatabase) {
    assert_snapshot!(checked(&mut with_db, r#"
        package acme:example@0.3.0;

        interface types {
            resource socket;
        }

        interface network {
            use types.{socket};
            resource pool {
                constructor();
                take: func() -> socket;
                give: func(s: socket);
                peek: func(s: borrow<socket>) -> bool;
            }
            swap: func(a: pool, b: borrow<pool>) -> pool;
        }

        world example {
            import network;
        }
    "#), @r"
    // acme-example-types.st
    NAMESPACE INTERNAL Acme
    	NAMESPACE Example
    		NAMESPACE Types
    			TYPE {transient} SOCKET : UDINT; END_TYPE

    			/* Lets go of `handle` for `SOCKET_DROP`. */
    			{extern 'acme:example/types@0.3.0' '[resource-drop]socket'}
    			FUNCTION PRIVATE SOCKET_DROP_RAW
    			VAR_INPUT
    				handle : SOCKET;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `socket` the host gave. Each variable
    			   of `SOCKET` kept between scans that holds it is set to 0: the instance
    			   may give its number to a later handle. */
    			FUNCTION SOCKET_DROP
    			VAR_INPUT
    				handle : SOCKET;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				SOCKET_DROP_RAW(handle := handle);
    			END_FUNCTION
    		END_NAMESPACE
    	END_NAMESPACE
    END_NAMESPACE

    // acme-example-network.st
    NAMESPACE INTERNAL Acme
    	NAMESPACE Example
    		NAMESPACE Network
    			TYPE {transient} POOL : UDINT; END_TYPE

    			/* Lets go of `handle` for `POOL_DROP`. */
    			{extern 'acme:example/network@0.3.0' '[resource-drop]pool'}
    			FUNCTION PRIVATE POOL_DROP_RAW
    			VAR_INPUT
    				handle : POOL;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `pool` the host gave. Each variable of
    			   `POOL` kept between scans that holds it is set to 0: the instance may
    			   give its number to a later handle. */
    			FUNCTION POOL_DROP
    			VAR_INPUT
    				handle : POOL;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				POOL_DROP_RAW(handle := handle);
    			END_FUNCTION

    			{extern 'acme:example/network@0.3.0' '[constructor]pool'}
    			FUNCTION POOL_NEW : POOL
    			END_FUNCTION

    			{extern 'acme:example/network@0.3.0' '[method]pool.take'}
    			FUNCTION POOL_TAKE : Acme.Example.Types.SOCKET
    			VAR_INPUT
    				self : POOL;
    			END_VAR
    			END_FUNCTION

    			/* `[method]pool.give` as the host takes it: `POOL_GIVE` forgets `s_`,
    			   which the host owns from the call on, then calls it. */
    			{extern 'acme:example/network@0.3.0' '[method]pool.give'}
    			FUNCTION PRIVATE POOL_GIVE_RAW
    			VAR_INPUT
    				self : POOL;
    				s_ : Acme.Example.Types.SOCKET;
    			END_VAR
    			END_FUNCTION

    			FUNCTION POOL_GIVE
    			VAR_INPUT
    				self : POOL;
    				s_ : Acme.Example.Types.SOCKET;
    			END_VAR
    				// What the host takes to own: each variable kept between scans that
    				// holds it is set to 0 before the call, whose answer may take its
    				// number.
    				{wasm 'rk.forget' (params s_)}
    				POOL_GIVE_RAW(self := self, s_ := s_);
    			END_FUNCTION

    			{extern 'acme:example/network@0.3.0' '[method]pool.peek'}
    			FUNCTION POOL_PEEK : BOOL
    			VAR_INPUT
    				self : POOL;
    				s_ : Acme.Example.Types.SOCKET;
    			END_VAR
    			END_FUNCTION

    			/* `swap` as the host takes it: `SWAP` forgets `a`, which the host owns
    			   from the call on, then calls it. */
    			{extern 'acme:example/network@0.3.0' 'swap'}
    			FUNCTION PRIVATE SWAP_RAW : POOL
    			VAR_INPUT
    				a : POOL;
    				b : POOL;
    			END_VAR
    			END_FUNCTION

    			FUNCTION SWAP : POOL
    			VAR_INPUT
    				a : POOL;
    				b : POOL;
    			END_VAR
    				// What the host takes to own: each variable kept between scans that
    				// holds it is set to 0 before the call, whose answer may take its
    				// number.
    				{wasm 'rk.forget' (params a)}
    				SWAP := SWAP_RAW(a := a, b := b);
    			END_FUNCTION
    		END_NAMESPACE
    	END_NAMESPACE
    END_NAMESPACE
    ");
}

/// Two resources with a method of one name are two FUNCTIONs, each named
/// after its resource.
#[rstest]
fn methods_of_one_name_on_two_resources(mut with_db: RootDatabase) {
    assert_snapshot!(checked(&mut with_db, r#"
        package acme:example@0.3.0;

        interface pair {
            resource input { get: func() -> u32; }
            resource output { get: func() -> u32; }
        }

        world example {
            import pair;
        }
    "#), @r"
    // acme-example-pair.st
    NAMESPACE INTERNAL Acme
    	NAMESPACE Example
    		NAMESPACE Pair
    			TYPE {transient} INPUT : UDINT; END_TYPE

    			/* Lets go of `handle` for `INPUT_DROP`. */
    			{extern 'acme:example/pair@0.3.0' '[resource-drop]input'}
    			FUNCTION PRIVATE INPUT_DROP_RAW
    			VAR_INPUT
    				handle : INPUT;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `input` the host gave. Each variable of
    			   `INPUT` kept between scans that holds it is set to 0: the instance may
    			   give its number to a later handle. */
    			FUNCTION INPUT_DROP
    			VAR_INPUT
    				handle : INPUT;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				INPUT_DROP_RAW(handle := handle);
    			END_FUNCTION

    			TYPE {transient} OUTPUT : UDINT; END_TYPE

    			/* Lets go of `handle` for `OUTPUT_DROP`. */
    			{extern 'acme:example/pair@0.3.0' '[resource-drop]output'}
    			FUNCTION PRIVATE OUTPUT_DROP_RAW
    			VAR_INPUT
    				handle : OUTPUT;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `output` the host gave. Each variable
    			   of `OUTPUT` kept between scans that holds it is set to 0: the instance
    			   may give its number to a later handle. */
    			FUNCTION OUTPUT_DROP
    			VAR_INPUT
    				handle : OUTPUT;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				OUTPUT_DROP_RAW(handle := handle);
    			END_FUNCTION

    			{extern 'acme:example/pair@0.3.0' '[method]input.get'}
    			FUNCTION INPUT_GET : UDINT
    			VAR_INPUT
    				self : INPUT;
    			END_VAR
    			END_FUNCTION

    			{extern 'acme:example/pair@0.3.0' '[method]output.get'}
    			FUNCTION OUTPUT_GET : UDINT
    			VAR_INPUT
    				self : OUTPUT;
    			END_VAR
    			END_FUNCTION
    		END_NAMESPACE
    	END_NAMESPACE
    END_NAMESPACE
    ");
}

/// A handle given to the host is forgotten before the call: an answer that
/// comes back in an output, written into the caller's variable during the
/// call, may take the number the call frees, and keeps it.
#[rstest]
fn a_handle_given_is_forgotten_before_the_call(mut with_db: RootDatabase) {
    assert_snapshot!(checked(&mut with_db, r#"
        package acme:example@0.3.0;

        interface pool {
            resource sock;
            maybe: func(s: sock) -> option<sock>;
        }

        world example {
            import pool;
        }
    "#), @r"
    // acme-example-pool.st
    NAMESPACE INTERNAL Acme
    	NAMESPACE Example
    		NAMESPACE Pool
    			TYPE {transient} SOCK : UDINT; END_TYPE

    			/* Lets go of `handle` for `SOCK_DROP`. */
    			{extern 'acme:example/pool@0.3.0' '[resource-drop]sock'}
    			FUNCTION PRIVATE SOCK_DROP_RAW
    			VAR_INPUT
    				handle : SOCK;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `sock` the host gave. Each variable of
    			   `SOCK` kept between scans that holds it is set to 0: the instance may
    			   give its number to a later handle. */
    			FUNCTION SOCK_DROP
    			VAR_INPUT
    				handle : SOCK;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				SOCK_DROP_RAW(handle := handle);
    			END_FUNCTION

    			/* `maybe` as the host takes it: `MAYBE` forgets `s_`, which the host owns
    			   from the call on, then calls it. */
    			{extern 'acme:example/pool@0.3.0' 'maybe'}
    			FUNCTION PRIVATE MAYBE_RAW
    			VAR_INPUT
    				s_ : SOCK;
    			END_VAR
    			VAR_OUTPUT
    				is_some : BOOL;
    				value : SOCK;
    			END_VAR
    			END_FUNCTION

    			FUNCTION MAYBE
    			VAR_INPUT
    				s_ : SOCK;
    			END_VAR
    			VAR_OUTPUT
    				is_some : BOOL;
    				value : SOCK;
    			END_VAR
    				// What the host takes to own: each variable kept between scans that
    				// holds it is set to 0 before the call, whose answer may take its
    				// number.
    				{wasm 'rk.forget' (params s_)}
    				MAYBE_RAW(s_ := s_, is_some => is_some, value => value);
    			END_FUNCTION
    		END_NAMESPACE
    	END_NAMESPACE
    END_NAMESPACE
    ");
}

/// An async call that gives the host a handle forgets it as the call
/// starts: its block, `KEEP`, calls a FUNCTION that forgets it, since a
/// `{wasm}` body is a FUNCTION's, passes a copy, and sets its call's input to
/// 0 once the call started. Its calls while the call runs forget nothing.
#[rstest]
fn an_async_call_that_takes_a_handle_forgets_it_as_the_call_starts(mut with_db: RootDatabase) {
    assert_snapshot!(checked(&mut with_db, r#"
        package acme:pool@0.3.0;

        interface slots {
            resource slot {
                constructor();
            }
            keep: async func(item: slot);
        }

        world example {
            import slots;
        }
    "#), @r"
    // acme-pool-slots.st
    NAMESPACE INTERNAL Acme
    	NAMESPACE Pool
    		NAMESPACE Slots
    			TYPE {transient} SLOT : UDINT; END_TYPE

    			/* Lets go of `handle` for `SLOT_DROP`. */
    			{extern 'acme:pool/slots@0.3.0' '[resource-drop]slot'}
    			FUNCTION PRIVATE SLOT_DROP_RAW
    			VAR_INPUT
    				handle : SLOT;
    			END_VAR
    			END_FUNCTION

    			/* Lets go of `handle`, a handle of `slot` the host gave. Each variable of
    			   `SLOT` kept between scans that holds it is set to 0: the instance may
    			   give its number to a later handle. */
    			FUNCTION SLOT_DROP
    			VAR_INPUT
    				handle : SLOT;
    			END_VAR
    				{wasm 'rk.forget' (params handle)}
    				SLOT_DROP_RAW(handle := handle);
    			END_FUNCTION

    			{extern 'acme:pool/slots@0.3.0' '[constructor]slot'}
    			FUNCTION SLOT_NEW : SLOT
    			END_FUNCTION

    			/* `keep` as the host takes it: `KEEP` forgets `item`, which the host owns
    			   from the call's start on, then starts it. */
    			{extern async 'acme:pool/slots@0.3.0' 'keep'}
    			FUNCTION_BLOCK KEEP_RAW
    			VAR_INPUT
    				item : SLOT;
    			END_VAR
    			VAR_OUTPUT
    				DONE : BOOL;
    			END_VAR
    			END_FUNCTION_BLOCK

    			/* Sets to 0 each variable kept between scans that holds what `keep` gives
    			   the host to own, which `KEEP` does as a call starts. */
    			FUNCTION PRIVATE KEEP_FORGET
    			VAR_INPUT
    				item : SLOT;
    			END_VAR
    				{wasm 'rk.forget' (params item)}
    			END_FUNCTION

    			FUNCTION_BLOCK KEEP
    			VAR_INPUT
    				item : SLOT;
    			END_VAR
    			VAR_OUTPUT
    				DONE : BOOL;
    			END_VAR
    			VAR
    				call : KEEP_RAW;
    				{transient} running : BOOL;
    			END_VAR
    			VAR_TEMP
    				item_held : SLOT;
    			END_VAR
    				// A call starts when none runs. What it gives the host to own is
    				// set to 0 first in each variable kept between scans that holds it,
    				// whose number the call's answer may take; the call passes a copy.
    				IF NOT running THEN
    					item_held := item;
    					KEEP_FORGET(item := item_held);
    				END_IF;
    				call(item := item_held);
    				IF NOT running THEN
    					// The host's from the call's start on: the call keeps no number
    					// of it.
    					call.item := 0;
    				END_IF;
    				running := NOT call.DONE;
    				DONE := call.DONE;
    			END_FUNCTION_BLOCK
    		END_NAMESPACE
    	END_NAMESPACE
    END_NAMESPACE
    ");
}

/// A handle inside a parameter is forgotten when the call passes it: a
/// record's field through a local of its TYPE, since a `{wasm}` operand
/// names a variable, the case a variant's kind names, an option's value when
/// it holds one. A borrowed one is not; an async call's block hands the
/// STRUCT to its FUNCTION, which forgets as the packing passes.
#[rstest]
fn a_handle_inside_a_parameter_is_forgotten_as_the_call_passes_it(mut with_db: RootDatabase) {
    let text = checked(
        &mut with_db,
        r#"
        package acme:pool@0.3.0;

        interface slots {
            resource slot {
                constructor();
            }
            record pair { item: slot, count: u32 }
            variant pick { one(slot), none }
            record look { item: borrow<slot> }
            give-pair: func(given: pair);
            give-pick: func(choice: pick);
            give-maybe: func(maybe: option<slot>);
            peek: func(seen: look);
            keep-pair: async func(given: pair);
            keep-pick: async func(choice: pick);
        }

        world example {
            import slots;
        }
    "#,
    );
    let shown: String = text
        .split("\n\n")
        .filter(|block| {
            [
                "FUNCTION GIVE_PAIR\n",
                "FUNCTION GIVE_PICK\n",
                "FUNCTION GIVE_MAYBE\n",
                "FUNCTION PEEK\n",
                "_FORGET\n",
                "FUNCTION_BLOCK KEEP_PAIR\n",
                "FUNCTION_BLOCK KEEP_PICK\n",
            ]
            .iter()
            .any(|name| block.contains(name))
        })
        .map(|block| format!("{}\n\n", block.trim_matches('\n')))
        .collect();
    assert_snapshot!(shown, @r"
    FUNCTION GIVE_PAIR
    VAR_INPUT
    	given : PAIR;
    END_VAR
    VAR
    	forgotten : SLOT;
    END_VAR
    	// What the host takes to own: each variable kept between scans that
    	// holds it is set to 0 before the call, whose answer may take its
    	// number.
    	forgotten := given.item;
    	{wasm 'rk.forget' (params forgotten)}
    	GIVE_PAIR_RAW(given_item := given.item, given_count := given.count);
    END_FUNCTION

    FUNCTION GIVE_PICK
    VAR_INPUT
    	choice : PICK;
    END_VAR
    VAR
    	a0 : DWORD;
    	a1 : DWORD;
    	forgotten : SLOT;
    END_VAR
    	a0 := 0;
    	a1 := 0;
    	a0.%B0 := USINT_TO_BYTE(choice.kind);
    	CASE choice.kind OF
    		PICK_KIND#ONE:
    			a1 := SLOT_TO_DWORD(choice.one);
    	END_CASE;
    	// What the host takes to own: each variable kept between scans that
    	// holds it is set to 0 before the call, whose answer may take its
    	// number.
    	CASE choice.kind OF
    		PICK_KIND#ONE:
    			forgotten := choice.one;
    			{wasm 'rk.forget' (params forgotten)}
    	END_CASE;
    	GIVE_PICK_RAW(a0 := a0, a1 := a1);
    END_FUNCTION

    FUNCTION GIVE_MAYBE
    VAR_INPUT
    	maybe_is_some : BOOL;
    	maybe : SLOT := 0;
    END_VAR
    VAR
    	a0 : DWORD;
    	a1 : DWORD;
    	forgotten : SLOT;
    END_VAR
    	a0 := 0;
    	a1 := 0;
    	a0.%X0 := maybe_is_some;
    	IF maybe_is_some THEN
    		a1 := SLOT_TO_DWORD(maybe);
    	END_IF;
    	// What the host takes to own: each variable kept between scans that
    	// holds it is set to 0 before the call, whose answer may take its
    	// number.
    	IF maybe_is_some THEN
    		{wasm 'rk.forget' (params maybe)}
    	END_IF;
    	GIVE_MAYBE_RAW(a0 := a0, a1 := a1);
    END_FUNCTION

    FUNCTION PEEK
    VAR_INPUT
    	seen : LOOK;
    END_VAR
    	PEEK_RAW(seen_item := seen.item);
    END_FUNCTION

    /* Sets to 0 each variable kept between scans that holds what `keep-pair`
       gives the host to own, which `KEEP_PAIR` does as a call starts. */
    FUNCTION PRIVATE KEEP_PAIR_FORGET
    VAR_INPUT
    	given_item : SLOT;
    END_VAR
    	{wasm 'rk.forget' (params given_item)}
    END_FUNCTION

    FUNCTION_BLOCK KEEP_PAIR
    VAR_INPUT
    	given : PAIR;
    END_VAR
    VAR_OUTPUT
    	DONE : BOOL;
    END_VAR
    VAR
    	call : KEEP_PAIR_RAW;
    	{transient} running : BOOL;
    END_VAR
    VAR_TEMP
    	given_item_held : SLOT;
    END_VAR
    	// A call starts when none runs. What it gives the host to own is
    	// set to 0 first in each variable kept between scans that holds it,
    	// whose number the call's answer may take; the call passes a copy.
    	IF NOT running THEN
    		given_item_held := given.item;
    		KEEP_PAIR_FORGET(given_item := given_item_held);
    	END_IF;
    	call(given_item := given_item_held, given_count := given.count);
    	IF NOT running THEN
    		// The host's from the call's start on: the call keeps no number
    		// of it.
    		call.given_item := 0;
    	END_IF;
    	running := NOT call.DONE;
    	DONE := call.DONE;
    END_FUNCTION_BLOCK

    /* Sets to 0 each variable kept between scans that holds what `keep-pick`
       gives the host to own, which `KEEP_PICK` does as a call starts. */
    FUNCTION PRIVATE KEEP_PICK_FORGET
    VAR_INPUT
    	choice : PICK;
    END_VAR
    VAR
    	forgotten : SLOT;
    END_VAR
    	CASE choice.kind OF
    		PICK_KIND#ONE:
    			forgotten := choice.one;
    			{wasm 'rk.forget' (params forgotten)}
    	END_CASE;
    END_FUNCTION

    FUNCTION_BLOCK KEEP_PICK
    VAR_INPUT
    	choice : PICK;
    END_VAR
    VAR_OUTPUT
    	DONE : BOOL;
    END_VAR
    VAR
    	a0 : DWORD;
    	a1 : DWORD;
    	call : KEEP_PICK_RAW;
    	{transient} running : BOOL;
    END_VAR
    	a0 := 0;
    	a1 := 0;
    	a0.%B0 := USINT_TO_BYTE(choice.kind);
    	CASE choice.kind OF
    		PICK_KIND#ONE:
    			a1 := SLOT_TO_DWORD(choice.one);
    	END_CASE;
    	// A call starts when none runs. What it gives the host to own is
    	// set to 0 first in each variable kept between scans that holds it,
    	// whose number the call's answer may take; the words keep it.
    	IF NOT running THEN
    		KEEP_PICK_FORGET(choice := choice);
    	END_IF;
    	call(a0 := a0, a1 := a1);
    	running := NOT call.DONE;
    	DONE := call.DONE;
    END_FUNCTION_BLOCK
    ");
}
