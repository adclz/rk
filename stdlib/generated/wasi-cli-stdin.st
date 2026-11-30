/* Generated from the WIT of wasi:cli@0.3.0. DO NOT EDIT! */
NAMESPACE INTERNAL Wasi
	NAMESPACE Cli
		NAMESPACE Stdin
			/* The reading end of a stream of `u8`. */
			TYPE {transient} BYTES_STREAM_READABLE : UDINT; END_TYPE

			/* The reading end of a future of `result<_, error-code>`. */
			TYPE {transient} RESULT_FUTURE_READABLE : UDINT; END_TYPE

			/* Return a stream for reading from stdin.

			   This function returns a stream which provides data read from stdin,
			   and a future to signal read results.

			   If the stream's readable end is dropped the future will resolve to success.

			   If the stream's writable end is dropped the future will either resolve to
			   success if stdin was closed by the writer or to an error-code if reading
			   failed for some other reason.

			   Multiple streams may be active at the same time. The behavior of concurrent
			   reads is implementation-specific. */
			{extern 'wasi:cli/stdin@0.3.0' 'read-via-stream'}
			FUNCTION READ_VIA_STREAM
			VAR_OUTPUT
				item0 : BYTES_STREAM_READABLE;
				item1 : RESULT_FUTURE_READABLE;
			END_VAR
			END_FUNCTION

			/* Reads the bytes that come next into `data`, as many as it holds at most:
			   `read` of them, after `DONE`. `closed` is TRUE once the writer has let
			   go. */
			{extern async 'wasi:cli/stdin@0.3.0' '[stream-read-0]read-via-stream'}
			FUNCTION_BLOCK BYTES_STREAM_READ
			VAR_INPUT
				stream : BYTES_STREAM_READABLE;
			END_VAR
			VAR_OUTPUT
				DONE : BOOL;
				data : STRING[4096];
				read : UDINT;
				closed : BOOL;
			END_VAR
			END_FUNCTION_BLOCK

			/* Reads the bytes that come next into `data`, as many as it holds at most:
			   `read` of them, after `DONE`. `closed` is TRUE once the writer has let
			   go. */
			{extern async 'wasi:cli/stdin@0.3.0' '[stream-read-0]read-via-stream'}
			FUNCTION_BLOCK BYTES_STREAM_READ_ARRAY
			VAR_INPUT
				stream : BYTES_STREAM_READABLE;
			END_VAR
			VAR_OUTPUT
				DONE : BOOL;
				data : ARRAY[0..8191] OF BYTE;
				read : UDINT;
				closed : BOOL;
			END_VAR
			END_FUNCTION_BLOCK

			/* Lets go of `stream` for `BYTES_STREAM_DROP_READABLE`. */
			{extern 'wasi:cli/stdin@0.3.0' '[stream-drop-readable-0]read-via-stream'}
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

			/* Reads the value the future holds, which comes back after `DONE`. */
			{extern async 'wasi:cli/stdin@0.3.0' '[future-read-1]read-via-stream'}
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
			{extern 'wasi:cli/stdin@0.3.0' '[future-drop-readable-1]read-via-stream'}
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

			/* Reads what `read-via-stream` gives through a stream of bytes, a request
			   at a time. */
			FUNCTION_BLOCK READ_VIA_STREAM_READER
			VAR_INPUT
				/* A rising edge reads what comes next, 4096 bytes at most; the first calls
				   `read-via-stream`. An edge while `BUSY` is ignored, and one after the
				   stream ended is `DONE` at once, `OUT` empty. */
				REQ : BOOL;
				/* A rising edge lets go of the stream, once no read is under way, or
				   before it is given: a request after it is `DONE` at once, with nothing. */
				CLOSE : BOOL;
			END_VAR
			VAR_OUTPUT
				/* TRUE while a read waits for bytes. */
				BUSY : BOOL;
				/* TRUE in the call where a read has given what came, in `OUT`. */
				DONE : BOOL;
				/* What the last read gave: empty once the stream has ended, nothing more
				   coming. */
				OUT : STRING[4096];
				/* TRUE once a new instance of the component cut the read under way, or the
				   `result<_, error-code>` from `read-via-stream` is an error, whose
				   `error-code` is in `ERRORID`. A cut read leaves it TRUE until a request
				   opens the stream again, and an error of the `result<_, error-code>`
				   keeps it TRUE in the same instance of the component. */
				ERROR : BOOL;
				/* The `error-code` of the `result<_, error-code>` from `read-via-stream`,
				   when it is an error, which turns `ERROR` TRUE. */
				ERRORID : Wasi.Cli.Types.ERROR_CODE;
				/* TRUE once the stream has ended and the `future<result<_, error-code>>`
				   from `read-via-stream` has its value. */
				ENDED : BOOL;
			END_VAR
			VAR
				{transient} open : BOOL;
				requested : BOOL;
				closing : BOOL;
				shut : BOOL;
				closed : BOOL;
				stream : BYTES_STREAM_READABLE;
				future : RESULT_FUTURE_READABLE;
				read : BYTES_STREAM_READ;
				{transient} answer : RESULT_FUTURE_GET;
				{transient} came : BOOL;
			END_VAR
				DONE := FALSE;
				// A new instance of the component cut the read under way: the
				// stream went with the old one, and the request ends with ERROR.
				IF BUSY AND NOT open THEN
					BUSY := FALSE;
					ERROR := TRUE;
				END_IF;
				// The stream, given by the function at the first request, and again
				// at the first request a new instance of the component sees, unless
				// CLOSE ended it.
				IF REQ AND NOT requested AND NOT open AND NOT closed THEN
					Wasi.Cli.Stdin.READ_VIA_STREAM(item0 => stream, item1 => future);
					ENDED := FALSE;
					ERROR := FALSE;
					open := TRUE;
				END_IF;
				IF open OR closed THEN
					// An edge while BUSY is ignored.
					IF REQ AND NOT requested AND NOT BUSY THEN
						IF stream <> 0 THEN
							BUSY := TRUE;
						ELSE
							// The stream has ended: nothing more comes.
							OUT := '';
							DONE := TRUE;
						END_IF;
					END_IF;
					IF BUSY THEN
						// Starts the read, or checks the one running.
						read(stream := stream);
						IF read.DONE THEN
							OUT := read.data;
							BUSY := FALSE;
							DONE := TRUE;
							IF read.closed THEN
								// The writer left: the reading end goes too.
								BYTES_STREAM_DROP_READABLE(stream := stream);
								stream := 0;
							END_IF;
						END_IF;
					END_IF;
				END_IF;
				// The reading end goes on CLOSE, once no read is under way, and none
				// is given after it.
				IF CLOSE AND NOT closing THEN
					shut := TRUE;
				END_IF;
				closing := CLOSE;
				IF shut AND NOT BUSY THEN
					IF stream <> 0 THEN
						BYTES_STREAM_DROP_READABLE(stream := stream);
						stream := 0;
					END_IF;
					shut := FALSE;
					closed := TRUE;
				END_IF;
				IF open THEN
					// The answer, read once it comes, and kept.
					answer(future := future);
					IF answer.DONE THEN
						ERRORID := answer.error;
						came := TRUE;
					END_IF;
					ENDED := stream = 0 AND came;
					ERROR := answer.failed;
				END_IF;
				requested := REQ;
			END_FUNCTION_BLOCK

			/* Reads what `read-via-stream` gives through a stream of bytes into an
			   array, a request at a time. */
			FUNCTION_BLOCK READ_VIA_STREAM_ARRAY_READER
			VAR_INPUT
				/* A rising edge reads what comes next, 8192 bytes at most; the first calls
				   `read-via-stream`. An edge while `BUSY` is ignored, and one after the
				   stream ended is `DONE` at once, `COUNT` 0. */
				REQ : BOOL;
				/* A rising edge lets go of the stream, once no read is under way, or
				   before it is given: a request after it is `DONE` at once, with nothing. */
				CLOSE : BOOL;
			END_VAR
			VAR_OUTPUT
				/* TRUE while a read waits for bytes. */
				BUSY : BOOL;
				/* TRUE in the call where a read has given what came, in `OUT`. */
				DONE : BOOL;
				/* The bytes the last read gave, its first `COUNT`. */
				OUT : ARRAY[0..8191] OF BYTE;
				/* How many bytes the last read gave: 0 once the stream has ended, nothing
				   more coming. */
				COUNT : UDINT;
				/* TRUE once a new instance of the component cut the read under way, or the
				   `result<_, error-code>` from `read-via-stream` is an error, whose
				   `error-code` is in `ERRORID`. A cut read leaves it TRUE until a request
				   opens the stream again, and an error of the `result<_, error-code>`
				   keeps it TRUE in the same instance of the component. */
				ERROR : BOOL;
				/* The `error-code` of the `result<_, error-code>` from `read-via-stream`,
				   when it is an error, which turns `ERROR` TRUE. */
				ERRORID : Wasi.Cli.Types.ERROR_CODE;
				/* TRUE once the stream has ended and the `future<result<_, error-code>>`
				   from `read-via-stream` has its value. */
				ENDED : BOOL;
			END_VAR
			VAR
				{transient} open : BOOL;
				requested : BOOL;
				closing : BOOL;
				shut : BOOL;
				closed : BOOL;
				stream : BYTES_STREAM_READABLE;
				future : RESULT_FUTURE_READABLE;
				read : BYTES_STREAM_READ_ARRAY;
				{transient} answer : RESULT_FUTURE_GET;
				{transient} came : BOOL;
			END_VAR
				DONE := FALSE;
				// A new instance of the component cut the read under way: the
				// stream went with the old one, and the request ends with ERROR.
				IF BUSY AND NOT open THEN
					BUSY := FALSE;
					ERROR := TRUE;
				END_IF;
				// The stream, given by the function at the first request, and again
				// at the first request a new instance of the component sees, unless
				// CLOSE ended it.
				IF REQ AND NOT requested AND NOT open AND NOT closed THEN
					Wasi.Cli.Stdin.READ_VIA_STREAM(item0 => stream, item1 => future);
					ENDED := FALSE;
					ERROR := FALSE;
					open := TRUE;
				END_IF;
				IF open OR closed THEN
					// An edge while BUSY is ignored.
					IF REQ AND NOT requested AND NOT BUSY THEN
						IF stream <> 0 THEN
							BUSY := TRUE;
						ELSE
							// The stream has ended: nothing more comes.
							COUNT := 0;
							DONE := TRUE;
						END_IF;
					END_IF;
					IF BUSY THEN
						// Starts the read, or checks the one running.
						read(stream := stream);
						IF read.DONE THEN
							OUT := read.data;
							COUNT := read.read;
							BUSY := FALSE;
							DONE := TRUE;
							IF read.closed THEN
								// The writer left: the reading end goes too.
								BYTES_STREAM_DROP_READABLE(stream := stream);
								stream := 0;
							END_IF;
						END_IF;
					END_IF;
				END_IF;
				// The reading end goes on CLOSE, once no read is under way, and none
				// is given after it.
				IF CLOSE AND NOT closing THEN
					shut := TRUE;
				END_IF;
				closing := CLOSE;
				IF shut AND NOT BUSY THEN
					IF stream <> 0 THEN
						BYTES_STREAM_DROP_READABLE(stream := stream);
						stream := 0;
					END_IF;
					shut := FALSE;
					closed := TRUE;
				END_IF;
				IF open THEN
					// The answer, read once it comes, and kept.
					answer(future := future);
					IF answer.DONE THEN
						ERRORID := answer.error;
						came := TRUE;
					END_IF;
					ENDED := stream = 0 AND came;
					ERROR := answer.failed;
				END_IF;
				requested := REQ;
			END_FUNCTION_BLOCK
		END_NAMESPACE
	END_NAMESPACE
END_NAMESPACE
/* Not generated:
   - `BYTES_STREAM_CANCEL_READ`: rk has no asynchronous cancel yet, and a
     synchronous one traps on an end a copy waits on.
   - `RESULT_FUTURE_CANCEL_READ`: rk has no asynchronous cancel yet, and a
     synchronous one traps on an end a copy waits on. */
