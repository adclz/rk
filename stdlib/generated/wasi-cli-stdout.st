/* Generated from the WIT of wasi:cli@0.3.0. DO NOT EDIT! */
NAMESPACE INTERNAL Wasi
	NAMESPACE Cli
		NAMESPACE Stdout
			/* The reading end of a stream of `u8`. */
			TYPE {transient} BYTES_STREAM_READABLE : UDINT; END_TYPE

			/* The writing end of a stream of `u8`. */
			TYPE {transient} BYTES_STREAM_WRITABLE : UDINT; END_TYPE

			/* The reading end of a future of `result<_, error-code>`. */
			TYPE {transient} RESULT_FUTURE_READABLE : UDINT; END_TYPE

			/* `write-via-stream` as the host takes it: `WRITE_VIA_STREAM` forgets
			   `data`, which the host owns from the call on, then calls it. */
			{extern 'wasi:cli/stdout@0.3.0' 'write-via-stream'}
			FUNCTION PRIVATE WRITE_VIA_STREAM_RAW : RESULT_FUTURE_READABLE
			VAR_INPUT
				data : BYTES_STREAM_READABLE;
			END_VAR
			END_FUNCTION

			/* Write the given stream to stdout.

			   If the stream's writable end is dropped this function will either return
			   success once the entire contents of the stream have been written or an
			   error-code representing a failure.

			   Otherwise if there is an error the readable end of the stream will be
			   dropped and this function will return an error-code. */
			FUNCTION WRITE_VIA_STREAM : RESULT_FUTURE_READABLE
			VAR_INPUT
				data : BYTES_STREAM_READABLE;
			END_VAR
				// What the host takes to own: each variable kept between scans that
				// holds it is set to 0 before the call, whose answer may take its
				// number.
				{wasm 'rk.forget' (params data)}
				WRITE_VIA_STREAM := WRITE_VIA_STREAM_RAW(data := data);
			END_FUNCTION

			/* Makes a stream of `u8`, and gives its reading end, then its writing end. */
			{extern 'wasi:cli/stdout@0.3.0' '[stream-new-0]write-via-stream'}
			FUNCTION BYTES_STREAM_NEW
			VAR_OUTPUT
				readable : BYTES_STREAM_READABLE;
				writable : BYTES_STREAM_WRITABLE;
			END_VAR
			END_FUNCTION

			/* Writes the bytes of `data`, as many as the reader takes: `written` of
			   them, after `DONE`. `closed` is TRUE once the reader has let go. */
			{extern async 'wasi:cli/stdout@0.3.0' '[stream-write-0]write-via-stream'}
			FUNCTION_BLOCK BYTES_STREAM_WRITE
			VAR_INPUT
				stream : BYTES_STREAM_WRITABLE;
				data : STRING[4096];
			END_VAR
			VAR_OUTPUT
				DONE : BOOL;
				written : UDINT;
				closed : BOOL;
			END_VAR
			END_FUNCTION_BLOCK

			/* Writes the `count` bytes from the one `data` points at, as many as the
			   reader takes: `written` of them, after `DONE`. The host reads them where
			   they are while the write runs, so they stay there, unchanged, until
			   `DONE`. `closed` is TRUE once the reader has let go. */
			{extern async 'wasi:cli/stdout@0.3.0' '[stream-write-0]write-via-stream'}
			FUNCTION_BLOCK BYTES_STREAM_WRITE_ARRAY
			VAR_INPUT
				stream : BYTES_STREAM_WRITABLE;
				data : REF_TO BYTE;
				count : UDINT;
			END_VAR
			VAR_OUTPUT
				DONE : BOOL;
				written : UDINT;
				closed : BOOL;
			END_VAR
			END_FUNCTION_BLOCK

			/* Lets go of `stream` for `BYTES_STREAM_DROP_READABLE`. */
			{extern 'wasi:cli/stdout@0.3.0' '[stream-drop-readable-0]write-via-stream'}
			FUNCTION PRIVATE BYTES_STREAM_DROP_READABLE_RAW
			VAR_INPUT
				stream : BYTES_STREAM_READABLE;
			END_VAR
			END_FUNCTION

			/* Lets go of the stream's reading end, `stream`. Each variable of its TYPE
			   kept between scans that holds it is set to 0 first: the instance may
			   give its number to a later handle. */
			FUNCTION BYTES_STREAM_DROP_READABLE
			VAR_INPUT
				stream : BYTES_STREAM_READABLE;
			END_VAR
				{wasm 'rk.forget' (params stream)}
				BYTES_STREAM_DROP_READABLE_RAW(stream := stream);
			END_FUNCTION

			/* Lets go of `stream` for `BYTES_STREAM_DROP_WRITABLE`. */
			{extern 'wasi:cli/stdout@0.3.0' '[stream-drop-writable-0]write-via-stream'}
			FUNCTION PRIVATE BYTES_STREAM_DROP_WRITABLE_RAW
			VAR_INPUT
				stream : BYTES_STREAM_WRITABLE;
			END_VAR
			END_FUNCTION

			/* Lets go of the stream's writing end, `stream`. Each variable of its TYPE
			   kept between scans that holds it is set to 0 first: the instance may
			   give its number to a later handle. */
			FUNCTION BYTES_STREAM_DROP_WRITABLE
			VAR_INPUT
				stream : BYTES_STREAM_WRITABLE;
			END_VAR
				{wasm 'rk.forget' (params stream)}
				BYTES_STREAM_DROP_WRITABLE_RAW(stream := stream);
			END_FUNCTION

			/* The bytes `IN` holds, which `BYTES_STREAM_WRITER` counts. */
			FUNCTION PRIVATE BYTES_STREAM_TEXT_LEN : UDINT
			VAR_INPUT
				IN : STRING[4096];
			END_VAR
				{wasm 'str.byte_len' (params IN) (result BYTES_STREAM_TEXT_LEN)}
			END_FUNCTION

			/* `IN` without its first `L` bytes: what `BYTES_STREAM_WRITER` has left to
			   write. */
			FUNCTION PRIVATE BYTES_STREAM_TEXT_AFTER : STRING[4096]
			VAR_INPUT
				IN : STRING[4096];
				L : UDINT;
			END_VAR
			VAR
				P : UDINT := 1;
			END_VAR
				{wasm 'str.byte_delete' (params IN L P) (result BYTES_STREAM_TEXT_AFTER)}
			END_FUNCTION

			/* Writes text to a stream of bytes it makes at its first call, for the
			   function `readable` is handed to. */
			FUNCTION_BLOCK BYTES_STREAM_WRITER
			VAR_INPUT
				/* A rising edge writes `IN`. An edge while `BUSY` is ignored. */
				REQ : BOOL;
				/* The text to write. */
				IN : STRING[4096];
				/* A rising edge ends the stream, once no write is under way, or before it
				   opens: a request after it is an error. */
				CLOSE : BOOL;
			END_VAR
			VAR_OUTPUT
				/* The stream's reading end, to hand to the function that reads it. A new
				   instance of the component makes a new one, to hand over again. */
				readable : BYTES_STREAM_READABLE;
				/* TRUE while the reader has not taken all of `IN`. */
				BUSY : BOOL;
				/* TRUE in the call where the reader has taken all of `IN`, at once for an
				   empty text. */
				DONE : BOOL;
				/* TRUE once a write finds the reader gone, a request comes after `CLOSE`,
				   or a new instance of the component cut the write under way, and until
				   the next request. The stream does not open again after `CLOSE`, nor in
				   the same instance of the component once the reader went, and a request
				   then turns it TRUE again. */
				ERROR : BOOL;
			END_VAR
			VAR
				writable : BYTES_STREAM_WRITABLE;
				requested : BOOL;
				closing : BOOL;
				shut : BOOL;
				closed : BOOL;
				{transient} gone : BOOL;
				rest : STRING[4096];
				write : BYTES_STREAM_WRITE;
			END_VAR
			VAR_TEMP
				again : BOOL;
			END_VAR
				// A new instance of the component cut the write under way: the
				// stream went with the old one, and the request ends with ERROR.
				IF BUSY AND writable = 0 THEN
					BUSY := FALSE;
					ERROR := TRUE;
				END_IF;
				IF writable = 0 AND NOT closed AND NOT gone THEN
					BYTES_STREAM_NEW(readable => readable, writable => writable);
				END_IF;
				DONE := FALSE;
				// An edge while BUSY is ignored.
				IF REQ AND NOT requested AND NOT BUSY THEN
					ERROR := closed OR gone;
					IF NOT (closed OR gone) THEN
						// A write of no bytes asks the reader whether it is ready,
						// which it may answer late: an empty text is done here.
						IF BYTES_STREAM_TEXT_LEN(IN) = 0 THEN
							DONE := TRUE;
						ELSE
							rest := IN;
							BUSY := TRUE;
						END_IF;
					END_IF;
				END_IF;
				requested := REQ;
				IF BUSY THEN
					// Each pass after the first hands over a byte at least, so the
					// loop ends.
					REPEAT
						again := FALSE;
						// Starts the write of the rest, or checks the one running.
						write(stream := writable, data := rest);
						IF write.DONE THEN
							IF write.closed THEN
								// The reader left: the writing end goes too.
								BYTES_STREAM_DROP_WRITABLE(stream := writable);
								writable := 0;
								gone := TRUE;
								BUSY := FALSE;
								ERROR := TRUE;
							ELSIF write.written < BYTES_STREAM_TEXT_LEN(rest) THEN
								// The reader took a part: the rest goes next, at once while
								// it takes some.
								rest := BYTES_STREAM_TEXT_AFTER(rest, write.written);
								again := write.written > 0;
							ELSE
								BUSY := FALSE;
								DONE := TRUE;
							END_IF;
						END_IF;
					UNTIL NOT again
					END_REPEAT;
				END_IF;
				// The writing end goes once no write is under way.
				IF CLOSE AND NOT closing THEN
					shut := TRUE;
				END_IF;
				closing := CLOSE;
				IF shut AND NOT BUSY THEN
					IF writable <> 0 THEN
						BYTES_STREAM_DROP_WRITABLE(stream := writable);
						writable := 0;
					END_IF;
					closed := TRUE;
					shut := FALSE;
				END_IF;
			END_FUNCTION_BLOCK

			/* The subscript of the first byte of `IN`, which
			   `BYTES_STREAM_ARRAY_WRITER` writes from. */
			FUNCTION PRIVATE BYTES_STREAM_ARRAY_FIRST : LINT
			VAR_INPUT
				IN : ARRAY[*] OF BYTE;
			END_VAR
			VAR
				DIM : DINT := 1;
			END_VAR
				{wasm 'array.lower_bound' (params IN DIM) (result BYTES_STREAM_ARRAY_FIRST)}
			END_FUNCTION

			/* How many bytes `IN` holds, which `BYTES_STREAM_ARRAY_WRITER` writes at
			   most. */
			FUNCTION PRIVATE BYTES_STREAM_ARRAY_LEN : LINT
			VAR_INPUT
				IN : ARRAY[*] OF BYTE;
			END_VAR
			VAR
				DIM : DINT := 1;
				lower : LINT;
				upper : LINT;
			END_VAR
				{wasm 'array.lower_bound' (params IN DIM) (result lower)}
				{wasm 'array.upper_bound' (params IN DIM) (result upper)}
				BYTES_STREAM_ARRAY_LEN := upper - lower + 1;
			END_FUNCTION

			/* Writes bytes from an array to a stream of bytes it makes at its first
			   call, for the function `readable` is handed to. */
			FUNCTION_BLOCK BYTES_STREAM_ARRAY_WRITER
			VAR_INPUT
				/* A rising edge writes the first `COUNT` bytes of `IN`. An edge while
				   `BUSY` is ignored. */
				REQ : BOOL;
				/* How many bytes of `IN` a request writes, from its first on. */
				COUNT : UDINT;
				/* A rising edge ends the stream, once no write is under way, or before it
				   opens: a request after it is an error. */
				CLOSE : BOOL;
			END_VAR
			VAR_IN_OUT
				/* The bytes to write. The host reads them where they are while `BUSY`:
				   they stay as they are until `DONE`. */
				IN : ARRAY[*] OF BYTE;
			END_VAR
			VAR_OUTPUT
				/* The stream's reading end, to hand to the function that reads it. A new
				   instance of the component makes a new one, to hand over again. */
				readable : BYTES_STREAM_READABLE;
				/* TRUE while the reader has not taken all `COUNT` bytes. */
				BUSY : BOOL;
				/* TRUE in the call where the reader has taken all `COUNT` bytes, at once
				   for none. */
				DONE : BOOL;
				/* TRUE once a write finds the reader gone, a request comes after `CLOSE`,
				   or a new instance of the component cut the write under way, and until
				   the next request. The stream does not open again after `CLOSE`, nor in
				   the same instance of the component once the reader went, and a request
				   then turns it TRUE again. */
				ERROR : BOOL;
			END_VAR
			VAR
				writable : BYTES_STREAM_WRITABLE;
				requested : BOOL;
				closing : BOOL;
				shut : BOOL;
				closed : BOOL;
				{transient} gone : BOOL;
				total : UDINT;
				sent : UDINT;
				base : LINT;
				write : BYTES_STREAM_WRITE_ARRAY;
			END_VAR
			VAR_TEMP
				again : BOOL;
				offset : LINT;
			END_VAR
				// A new instance of the component cut the write under way: the
				// stream went with the old one, and the request ends with ERROR.
				IF BUSY AND writable = 0 THEN
					BUSY := FALSE;
					ERROR := TRUE;
				END_IF;
				IF writable = 0 AND NOT closed AND NOT gone THEN
					BYTES_STREAM_NEW(readable => readable, writable => writable);
				END_IF;
				DONE := FALSE;
				// An edge while BUSY is ignored.
				IF REQ AND NOT requested AND NOT BUSY THEN
					ERROR := closed OR gone;
					IF NOT (closed OR gone) THEN
						// A write of no bytes asks the reader whether it is ready,
						// which it may answer late: none is done here.
						IF COUNT = 0 THEN
							DONE := TRUE;
						ELSIF COUNT > BYTES_STREAM_ARRAY_LEN(IN) THEN
							__RAISE('COUNT is past the end of IN');
						ELSE
							total := COUNT;
							sent := 0;
							base := BYTES_STREAM_ARRAY_FIRST(IN);
							BUSY := TRUE;
						END_IF;
					END_IF;
				END_IF;
				requested := REQ;
				IF BUSY THEN
					// Each pass after the first hands over a byte at least, so the
					// loop ends.
					REPEAT
						again := FALSE;
						offset := sent;
						// Starts the write of the bytes not taken yet, from where they
						// are, or checks the one running.
						write(stream := writable, data := REF(IN[base + offset]), count := total - sent);
						IF write.DONE THEN
							IF write.closed THEN
								// The reader left: the writing end goes too.
								BYTES_STREAM_DROP_WRITABLE(stream := writable);
								writable := 0;
								gone := TRUE;
								BUSY := FALSE;
								ERROR := TRUE;
							ELSIF write.written < total - sent THEN
								// The reader took a part: the rest goes next, at once while
								// it takes some.
								sent := sent + write.written;
								again := write.written > 0;
							ELSE
								BUSY := FALSE;
								DONE := TRUE;
							END_IF;
						END_IF;
					UNTIL NOT again
					END_REPEAT;
				END_IF;
				// The writing end goes once no write is under way.
				IF CLOSE AND NOT closing THEN
					shut := TRUE;
				END_IF;
				closing := CLOSE;
				IF shut AND NOT BUSY THEN
					IF writable <> 0 THEN
						BYTES_STREAM_DROP_WRITABLE(stream := writable);
						writable := 0;
					END_IF;
					closed := TRUE;
					shut := FALSE;
				END_IF;
			END_FUNCTION_BLOCK

			/* Reads the value the future holds, which comes back after `DONE`. */
			{extern async 'wasi:cli/stdout@0.3.0' '[future-read-1]write-via-stream'}
			FUNCTION_BLOCK RESULT_FUTURE_READ
			VAR_INPUT
				future : RESULT_FUTURE_READABLE;
			END_VAR
			VAR_OUTPUT
				DONE : BOOL;
				failed : BOOL;
				error : Wasi.Cli.Types.ERROR_CODE;
			END_VAR
			END_FUNCTION_BLOCK

			/* Lets go of `future` for `RESULT_FUTURE_DROP_READABLE`. */
			{extern 'wasi:cli/stdout@0.3.0' '[future-drop-readable-1]write-via-stream'}
			FUNCTION PRIVATE RESULT_FUTURE_DROP_READABLE_RAW
			VAR_INPUT
				future : RESULT_FUTURE_READABLE;
			END_VAR
			END_FUNCTION

			/* Lets go of the future's reading end, `future`. Each variable of its TYPE
			   kept between scans that holds it is set to 0 first: the instance may
			   give its number to a later handle. */
			FUNCTION RESULT_FUTURE_DROP_READABLE
			VAR_INPUT
				future : RESULT_FUTURE_READABLE;
			END_VAR
				{wasm 'rk.forget' (params future)}
				RESULT_FUTURE_DROP_READABLE_RAW(future := future);
			END_FUNCTION

			/* Reads the value the future holds, which comes back after `DONE`, then
			   lets go of the future's reading end: `future` is 0 from then on, and a
			   call with `future` 0 does nothing. */
			FUNCTION_BLOCK RESULT_FUTURE_GET
			VAR_IN_OUT
				future : RESULT_FUTURE_READABLE;
			END_VAR
			VAR_OUTPUT
				DONE : BOOL;
				failed : BOOL;
				error : Wasi.Cli.Types.ERROR_CODE;
			END_VAR
			VAR
				call : RESULT_FUTURE_READ;
			END_VAR
				DONE := FALSE;
				IF future <> 0 THEN
					call(future := future);
					IF call.DONE THEN
						failed := call.failed;
						error := call.error;
						RESULT_FUTURE_DROP_READABLE(future := future);
						future := 0;
						DONE := TRUE;
					END_IF;
				END_IF;
			END_FUNCTION_BLOCK

			/* Writes text to `write-via-stream` through a stream of bytes it opens at
			   the first request. */
			FUNCTION_BLOCK WRITE_VIA_STREAM_WRITER
			VAR_INPUT
				/* A rising edge writes `IN`; the first opens the stream and calls
				   `write-via-stream` with it. An edge while `BUSY` is ignored. */
				REQ : BOOL;
				/* The text to write. */
				IN : STRING[4096];
				/* A rising edge ends the stream, once no write is under way, or before it
				   opens: a request after it is an error. */
				CLOSE : BOOL;
			END_VAR
			VAR_OUTPUT
				/* TRUE while the reader has not taken all of `IN`. */
				BUSY : BOOL;
				/* TRUE in the call where the reader has taken all of `IN`, at once for an
				   empty text. */
				DONE : BOOL;
				/* TRUE once a write finds the reader gone, a request comes after `CLOSE`,
				   a new instance of the component cut the request under way, or the
				   `result<_, error-code>` from `write-via-stream` is an error, whose
				   `error-code` is in `ERRORID`. It stays TRUE until the next request,
				   which turns it TRUE again after `CLOSE`, and in the same instance of the
				   component once the reader went or the `result<_, error-code>` was an
				   error. */
				ERROR : BOOL;
				/* The `error-code` of the `result<_, error-code>` from `write-via-stream`,
				   when it is an error, which turns `ERROR` TRUE. */
				ERRORID : Wasi.Cli.Types.ERROR_CODE;
				/* TRUE once the `future<result<_, error-code>>` from `write-via-stream`
				   has its value. */
				ENDED : BOOL;
			END_VAR
			VAR
				{transient} open : BOOL;
				requested : BOOL;
				closed : BOOL;
				stream : BYTES_STREAM_WRITER;
				future : RESULT_FUTURE_READABLE;
				{transient} answer : RESULT_FUTURE_GET;
			END_VAR
				DONE := FALSE;
				// A new instance of the component cut the request under way: the
				// stream went with the old one, and the request ends with ERROR.
				IF BUSY AND NOT open THEN
					BUSY := FALSE;
					ERROR := TRUE;
				END_IF;
				// The stream, made at the first request and handed to the function,
				// and again at the first request a new instance of the component
				// sees. After CLOSE, none is made, and a request is an error.
				IF REQ AND NOT requested AND NOT open THEN
					IF closed THEN
						ERROR := TRUE;
					ELSE
						stream(REQ := FALSE, IN := IN, CLOSE := FALSE);
						future := Wasi.Cli.Stdout.WRITE_VIA_STREAM(data := stream.readable);
						ENDED := FALSE;
						open := TRUE;
					END_IF;
				END_IF;
				requested := REQ;
				IF CLOSE THEN
					closed := TRUE;
				END_IF;
				IF open THEN
					stream(REQ := REQ, IN := IN, CLOSE := CLOSE);
					BUSY := stream.BUSY;
					DONE := stream.DONE;
					// The answer, read once it comes, and kept.
					answer(future := future);
					IF answer.DONE THEN
						ERRORID := answer.error;
						ENDED := TRUE;
					END_IF;
					ERROR := stream.ERROR OR answer.failed;
				END_IF;
			END_FUNCTION_BLOCK

			/* Writes bytes from an array to `write-via-stream` through a stream of
			   bytes it opens at the first request. */
			FUNCTION_BLOCK WRITE_VIA_STREAM_ARRAY_WRITER
			VAR_INPUT
				/* A rising edge writes the first `COUNT` bytes of `IN`; the first opens
				   the stream and calls `write-via-stream` with it. An edge while `BUSY` is
				   ignored. */
				REQ : BOOL;
				/* How many bytes of `IN` a request writes, from its first on. */
				COUNT : UDINT;
				/* A rising edge ends the stream, once no write is under way, or before it
				   opens: a request after it is an error. */
				CLOSE : BOOL;
			END_VAR
			VAR_IN_OUT
				/* The bytes to write. The host reads them where they are while `BUSY`:
				   they stay as they are until `DONE`. */
				IN : ARRAY[*] OF BYTE;
			END_VAR
			VAR_OUTPUT
				/* TRUE while the reader has not taken all `COUNT` bytes. */
				BUSY : BOOL;
				/* TRUE in the call where the reader has taken all `COUNT` bytes, at once
				   for none. */
				DONE : BOOL;
				/* TRUE once a write finds the reader gone, a request comes after `CLOSE`,
				   a new instance of the component cut the request under way, or the
				   `result<_, error-code>` from `write-via-stream` is an error, whose
				   `error-code` is in `ERRORID`. It stays TRUE until the next request,
				   which turns it TRUE again after `CLOSE`, and in the same instance of the
				   component once the reader went or the `result<_, error-code>` was an
				   error. */
				ERROR : BOOL;
				/* The `error-code` of the `result<_, error-code>` from `write-via-stream`,
				   when it is an error, which turns `ERROR` TRUE. */
				ERRORID : Wasi.Cli.Types.ERROR_CODE;
				/* TRUE once the `future<result<_, error-code>>` from `write-via-stream`
				   has its value. */
				ENDED : BOOL;
			END_VAR
			VAR
				{transient} open : BOOL;
				requested : BOOL;
				closed : BOOL;
				stream : BYTES_STREAM_ARRAY_WRITER;
				future : RESULT_FUTURE_READABLE;
				{transient} answer : RESULT_FUTURE_GET;
			END_VAR
				DONE := FALSE;
				// A new instance of the component cut the request under way: the
				// stream went with the old one, and the request ends with ERROR.
				IF BUSY AND NOT open THEN
					BUSY := FALSE;
					ERROR := TRUE;
				END_IF;
				// The stream, made at the first request and handed to the function,
				// and again at the first request a new instance of the component
				// sees. After CLOSE, none is made, and a request is an error.
				IF REQ AND NOT requested AND NOT open THEN
					IF closed THEN
						ERROR := TRUE;
					ELSE
						stream(REQ := FALSE, COUNT := COUNT, CLOSE := FALSE, IN := IN);
						future := Wasi.Cli.Stdout.WRITE_VIA_STREAM(data := stream.readable);
						ENDED := FALSE;
						open := TRUE;
					END_IF;
				END_IF;
				requested := REQ;
				IF CLOSE THEN
					closed := TRUE;
				END_IF;
				IF open THEN
					stream(REQ := REQ, COUNT := COUNT, CLOSE := CLOSE, IN := IN);
					BUSY := stream.BUSY;
					DONE := stream.DONE;
					// The answer, read once it comes, and kept.
					answer(future := future);
					IF answer.DONE THEN
						ERRORID := answer.error;
						ENDED := TRUE;
					END_IF;
					ERROR := stream.ERROR OR answer.failed;
				END_IF;
			END_FUNCTION_BLOCK
		END_NAMESPACE
	END_NAMESPACE
END_NAMESPACE
/* Not generated:
   - `BYTES_STREAM_CANCEL_WRITE`: rk has no asynchronous cancel yet, and a
     synchronous one traps on an end a copy waits on.
   - `RESULT_FUTURE_CANCEL_READ`: rk has no asynchronous cancel yet, and a
     synchronous one traps on an end a copy waits on. */
