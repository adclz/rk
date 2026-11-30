// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! A component on a wasmtime host, called through the async API as `rk test`
//! calls one, with the WASI context a test gives it: its standard input,
//! output and error, its clocks, its random numbers and its sockets, and
//! the functions a test defines beside them. Each call runs the host's side
//! of the streams, which a synchronous call does only for what the host
//! takes within it.

use std::sync::Mutex;
use std::task::{Context, Poll};

use wasmtime::component::{Component, Linker, ResourceAny};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxView, WasiView};

const CONTROL: &str = debug_format::wit::CONTROL_INTERFACE;

/// What lets a gated stream move: closed until a test opens it, it wakes
/// the host's side of the stream then.
#[derive(Default)]
pub(crate) struct Gate {
    pub(crate) open: std::sync::atomic::AtomicBool,
    pub(crate) waker: Mutex<Option<std::task::Waker>>,
}

impl Gate {
    pub(crate) fn open(&self) {
        self.open.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(waker) = self.waker.lock().unwrap().take() {
            waker.wake();
        }
    }

    /// Whether the gate is open; when it is not, `cx`'s waker is kept, to
    /// wake when it opens.
    pub(crate) fn passes(&self, cx: &Context<'_>) -> bool {
        if self.open.load(std::sync::atomic::Ordering::SeqCst) {
            return true;
        }
        *self.waker.lock().unwrap() = Some(cx.waker().clone());
        false
    }
}

pub(crate) struct Host {
    ctx: WasiCtx,
    table: ResourceTable,
}

impl WasiView for Host {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

/// Polls `future` to its end on this thread, with a waker that does nothing.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(std::task::Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        std::thread::yield_now();
    }
}

/// A component on a host with WASI's command line, clocks, random numbers
/// and sockets, `ctx` giving its streams, called through wasmtime's async
/// API.
pub(crate) struct Plc {
    store: wasmtime::Store<Host>,
    instance: wasmtime::component::Instance,
}

impl Plc {
    pub(crate) fn load(bytes: &[u8], ctx: WasiCtx) -> Self {
        Self::load_with(bytes, ctx, |_| {})
    }

    /// [`Plc::load`] on a host that has what `define` gives it too: the
    /// functions of an interface of the test's own.
    pub(crate) fn load_with(
        bytes: &[u8],
        ctx: WasiCtx,
        define: impl FnOnce(&mut Linker<Host>),
    ) -> Self {
        let mut config = wasmtime::Config::new();
        config.wasm_exceptions(true);
        config.wasm_component_model_async(true);
        let engine = wasmtime::Engine::new(&config).expect("an engine");
        let component = Component::new(&engine, bytes).expect("a valid component");
        let mut linker = Linker::<Host>::new(&engine);
        wasmtime_wasi::p3::cli::add_to_linker(&mut linker).expect("WASI's command line");
        wasmtime_wasi::p3::clocks::add_to_linker(&mut linker).expect("WASI's clocks");
        wasmtime_wasi::p3::random::add_to_linker(&mut linker).expect("WASI's random numbers");
        wasmtime_wasi::p3::sockets::add_to_linker(&mut linker).expect("WASI's sockets");
        define(&mut linker);
        linker
            .define_unknown_imports_as_traps(&component)
            .expect("its other imports stubbed");
        let mut store = wasmtime::Store::new(
            &engine,
            Host {
                ctx,
                table: ResourceTable::new(),
            },
        );
        let instance = block_on(linker.instantiate_async(&mut store, &component))
            .expect("the component instantiates");
        let mut plc = Plc { store, instance };
        assert_eq!(plc.call::<(), (), String>("init", ()), Ok(()));
        plc
    }

    pub(crate) fn call<P, T: 'static, E: 'static>(&mut self, name: &str, params: P) -> Result<T, E>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower + Send + Sync,
        (Result<T, E>,): wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        self.try_call(name, params)
            .unwrap_or_else(|trap| panic!("`{name}` trapped: {trap}"))
    }

    /// [`Plc::call`], or what stopped the call when it trapped.
    fn try_call<P, T: 'static, E: 'static>(
        &mut self,
        name: &str,
        params: P,
    ) -> Result<Result<T, E>, String>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower + Send + Sync,
        (Result<T, E>,): wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        let typed = self.function::<P, (Result<T, E>,)>(name);
        block_on(typed.call_async(&mut self.store, params))
            .map(|(result,)| result)
            .map_err(|trap| format!("{trap:#}"))
    }

    /// The control interface's function `name`, typed.
    fn function<P, R>(&mut self, name: &str) -> wasmtime::component::TypedFunc<P, R>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower,
        R: wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        let control = self
            .instance
            .get_export_index(&mut self.store, None, CONTROL)
            .expect("the control interface");
        let function = self
            .instance
            .get_export_index(&mut self.store, Some(&control), name)
            .unwrap_or_else(|| panic!("the interface has `{name}`"));
        self.instance
            .get_typed_func::<P, R>(&mut self.store, &function)
            .unwrap_or_else(|e| panic!("`{name}`: {e}"))
    }

    /// The retain area, as `save-retain` gives it.
    pub(crate) fn save_retain(&mut self) -> Vec<u8> {
        let save = self.function::<(), (Vec<u8>,)>("save-retain");
        block_on(save.call_async(&mut self.store, ()))
            .expect("save-retain returns")
            .0
    }

    /// `retained` given back with `restore-retain`, as a warm start does
    /// after `init`.
    pub(crate) fn restore_retain(&mut self, retained: &[u8]) {
        let restore = self.function::<(&[u8],), ()>("restore-retain");
        block_on(restore.call_async(&mut self.store, (retained,))).expect("restore-retain returns");
    }

    /// The bytes of `ranges`, one after the other, as `read-memory` gives
    /// them.
    pub(crate) fn read_memory(
        &mut self,
        ranges: &[rk::control::Range],
    ) -> Result<Vec<u8>, rk::control::MemoryError> {
        let read = self
            .function::<(&[rk::control::Range],), (Result<Vec<u8>, rk::control::MemoryError>,)>(
                "read-memory",
            );
        block_on(read.call_async(&mut self.store, (ranges,)))
            .expect("read-memory returns")
            .0
    }

    /// `bytes` written at `address`, as `write-memory` writes them.
    pub(crate) fn write_memory(
        &mut self,
        address: u32,
        bytes: &[u8],
    ) -> Result<(), rk::control::MemoryError> {
        let write =
            self.function::<(u32, &[u8]), (Result<(), rk::control::MemoryError>,)>("write-memory");
        block_on(write.call_async(&mut self.store, (address, bytes)))
            .expect("write-memory returns")
            .0
    }

    /// The handles of `numbers`, which the instance gives up, through the
    /// hand-over function `function` of `interface`.
    pub(crate) fn hand_over(
        &mut self,
        interface: &str,
        function: &str,
        numbers: Vec<u32>,
    ) -> Vec<ResourceAny> {
        let typed = self.exported::<(Vec<u32>,), (Vec<ResourceAny>,)>(interface, function);
        block_on(typed.call_async(&mut self.store, (numbers,)))
            .unwrap_or_else(|trap| panic!("`{function}` trapped: {trap:#}"))
            .0
    }

    /// The numbers the instance gives `handles`, which it takes back
    /// through `function` of `interface`.
    pub(crate) fn take_back(
        &mut self,
        interface: &str,
        function: &str,
        handles: Vec<ResourceAny>,
    ) -> Vec<u32> {
        let typed = self.exported::<(Vec<ResourceAny>,), (Vec<u32>,)>(interface, function);
        block_on(typed.call_async(&mut self.store, (handles,)))
            .unwrap_or_else(|trap| panic!("`{function}` trapped: {trap:#}"))
            .0
    }

    /// The function `name` of the interface `interface` the component
    /// exports, typed.
    fn exported<P, R>(
        &mut self,
        interface: &str,
        name: &str,
    ) -> wasmtime::component::TypedFunc<P, R>
    where
        P: wasmtime::component::ComponentNamedList + wasmtime::component::Lower,
        R: wasmtime::component::ComponentNamedList + wasmtime::component::Lift,
    {
        let exported = self
            .instance
            .get_export_index(&mut self.store, None, interface)
            .unwrap_or_else(|| panic!("the component exports `{interface}`"));
        let function = self
            .instance
            .get_export_index(&mut self.store, Some(&exported), name)
            .unwrap_or_else(|| panic!("`{interface}` has `{name}`"));
        self.instance
            .get_typed_func::<P, R>(&mut self.store, &function)
            .unwrap_or_else(|e| panic!("`{name}`: {e}"))
    }

    /// A scan with `input`, and the task's output.
    pub(crate) fn scan(&mut self, input: i32) -> i32 {
        self.try_scan(input)
            .unwrap_or_else(|trap| panic!("`run-task` trapped: {trap}"))
    }

    /// [`Plc::scan`], or what stopped it when it trapped.
    pub(crate) fn try_scan(&mut self, input: i32) -> Result<i32, String> {
        let outputs = self
            .try_call::<_, Vec<u8>, rk::control::ScanError>(
                "run-task",
                (0u32, &input.to_le_bytes()[..]),
            )?
            .expect("the scan runs");
        Ok(i32::from_le_bytes(
            outputs[..4].try_into().expect("four bytes"),
        ))
    }
}
