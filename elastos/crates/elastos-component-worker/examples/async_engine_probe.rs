//! Test-only N04 native fixture. Protocol and commands: tests/n04-native.md.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    )
))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    elastos_component_worker::watch_home()?;
    use std::io::{Read, Write};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};
    use wasmtime::component::{Component, Linker};
    use wasmtime::{Config, Engine, Store, UpdateDeadline, WasmFeatures};

    let mut verified = [0; 25];
    std::io::stdin().read_exact(&mut verified)?;
    assert_eq!(&verified, b"{\"op\":\"launch_verified\"}\n");
    let mut mode = [0];
    std::io::stdin().read_exact(&mut mode)?;
    #[cfg(target_os = "linux")]
    let protected = unsafe {
        libc::prctl(
            libc::PR_SET_DUMPABLE,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        )
    };
    #[cfg(target_os = "macos")]
    let protected = unsafe { libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0) };
    assert_eq!(
        protected,
        0,
        "inspection protection: {}",
        std::io::Error::last_os_error()
    );

    // Match ComponentProvider::v2_config and v2_engine. No parallel compiler,
    // cache, guest threads, GC or wasm stack switching is linked into this
    // fixture. Async stackful is the one extra flag: Wasmtime 48 types a
    // concurrent host function as an async import, and lifting the guest
    // export that calls it requires the flag.
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .wasm_component_model_async(true)
        .wasm_component_model_async_stackful(true)
        .concurrency_support(true)
        .consume_fuel(true)
        .epoch_interruption(true)
        .max_wasm_stack(512 * 1024)
        .wasm_features(
            WasmFeatures::THREADS
                | WasmFeatures::SHARED_EVERYTHING_THREADS
                | WasmFeatures::GC
                | WasmFeatures::STACK_SWITCHING,
            false,
        )
        .macos_use_mach_ports(false);
    let engine = Engine::new(&config)?;
    let done = Arc::new(AtomicBool::new(false));
    let ticker_done = done.clone();
    let ticker_engine = engine.clone();
    let ticker = std::thread::Builder::new()
        .name("n04-epoch".into())
        .spawn(move || {
            while !ticker_done.load(Ordering::Acquire) {
                // A timed park uses the worker's existing futex wait authority
                // on Linux. Recheck the deadline after a spurious wakeup.
                let deadline = Instant::now() + Duration::from_millis(10);
                while Instant::now() < deadline {
                    std::thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
                }
                ticker_engine.increment_epoch();
            }
        })?;
    let bytes = wat::parse_str(
        r#"(component
        (import "callback" (func $callback async (result u32)))
        (core func $callback (canon lower (func $callback)))
        (core func $task-return (canon task.return (result u32)))
        (core module $m
            (import "host" "callback" (func $callback (result i32)))
            (import "host" "task-return" (func $task-return (param i32)))
            (func (export "answer")
                (call $task-return (call $callback)))
            (func (export "spin") (loop $spin br $spin))
            (func (export "trap") unreachable))
        (core instance $i (instantiate $m
            (with "host" (instance
                (export "callback" (func $callback))
                (export "task-return" (func $task-return))))))
        (func (export "answer") async (result u32)
            (canon lift (core func $i "answer") async))
        (func (export "spin") (canon lift (core func $i "spin")))
        (func (export "trap") (canon lift (core func $i "trap"))))"#,
    )?;
    // Compilation is off the executor thread, as in load_checked. Compile mode
    // stays in real compilation with the input/control path deliberately wedged.
    let compiler_engine = engine.clone();
    let compiler = std::thread::Builder::new()
        .name("n04-compile".into())
        .spawn(move || {
            let started = Instant::now();
            if mode[0] == b'c' {
                println!("compiling");
            }
            loop {
                let component = Component::from_binary(&compiler_engine, &bytes).expect("compile");
                if mode[0] != b'c' {
                    return (component, started.elapsed());
                }
            }
        })?;
    let (component, compile_time) = compiler.join().expect("compiler thread");
    println!("compile_us={}", compile_time.as_micros());
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = cancelled.clone();
    let runner = std::thread::Builder::new()
        .name("n04-runner".into())
        .spawn(move || -> wasmtime::Result<()> {
            // Only task scheduling is needed: callbacks yield or await Bus
            // futures. Keep Tokio I/O and timer drivers out of this worker.
            let rt = tokio::runtime::Builder::new_current_thread().build()?;
            rt.block_on(async move {
                let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let callback_calls = calls.clone();
                let dropped = Arc::new(AtomicBool::new(false));
                let callback_dropped = dropped.clone();
                let mut linker = Linker::new(&engine);
                linker
                    .root()
                    .func_wrap_concurrent("callback", move |_, (): ()| {
                        let calls = callback_calls.clone();
                        let dropped = callback_dropped.clone();
                        Box::pin(async move {
                            struct DropSignal(Arc<AtomicBool>);
                            impl Drop for DropSignal {
                                fn drop(&mut self) {
                                    self.0.store(true, Ordering::Release);
                                }
                            }
                            let _drop = DropSignal(dropped);
                            let previous = calls.fetch_add(1, Ordering::AcqRel);
                            // Yield through a real pending host future, then return.
                            tokio::task::yield_now().await;
                            if mode[0] == b'b' || previous > 0 {
                                if mode[0] == b'b' {
                                    println!("blocked");
                                }
                                std::future::pending::<()>().await;
                            }
                            Ok((42u32,))
                        })
                    })?;
                let mut store = Store::new(&engine, ());
                store.set_fuel(u64::MAX)?;
                store.fuel_async_yield_interval(Some(10_000))?;
                store.set_epoch_deadline(1);
                let epoch_cancel = cancel.clone();
                let running = Arc::new(AtomicBool::new(false));
                let epoch_running = running.clone();
                store.epoch_deadline_callback(move |_| {
                    epoch_running.store(true, Ordering::Release);
                    Ok(if epoch_cancel.load(Ordering::Acquire) {
                        UpdateDeadline::Interrupt
                    } else {
                        UpdateDeadline::Continue(1)
                    })
                });
                let instance = linker.instantiate_async(&mut store, &component).await?;
                let answer = instance.get_typed_func::<(), (u32,)>(&mut store, "answer")?;
                assert_eq!(
                    store
                        .run_concurrent(async |accessor| answer.call_concurrent(accessor, ()).await)
                        .await??,
                    (42,)
                );
                assert_eq!(calls.load(Ordering::Acquire), 1);
                assert!(dropped.load(Ordering::Acquire));
                if mode[0] == b'i' {
                    println!("idle");
                    let mut byte = [0];
                    // The observer retains the pipe writer after Home dies: EOF
                    // cooperation cannot satisfy the parent-loss test.
                    std::io::stdin().read_exact(&mut byte)?;
                    panic!("idle wedge unexpectedly released");
                }
                // Guest-loop cancellation uses the production epoch callback.
                let spin = instance.get_typed_func::<(), ()>(&mut store, "spin")?;
                running.store(false, Ordering::Release);
                store.set_epoch_deadline(1);
                let signal = cancel.clone();
                let cancel_task = tokio::spawn(async move {
                    while !running.load(Ordering::Acquire) {
                        tokio::task::yield_now().await;
                    }
                    signal.store(true, Ordering::Release);
                });
                let error = store
                    .run_concurrent(async |accessor| spin.call_concurrent(accessor, ()).await)
                    .await
                    .and_then(|result| result)
                    .expect_err("cancel must interrupt the spinning guest");
                assert_eq!(
                    error.downcast_ref::<wasmtime::Trap>(),
                    Some(&wasmtime::Trap::Interrupt)
                );
                cancel_task.await?;
                // Abort a task while its real import future is pending, as the
                // production runner does for a parked host call. Store teardown
                // must drop that future rather than retain native work.
                let mut parked = Store::new(&engine, ());
                parked.set_fuel(u64::MAX)?;
                parked.set_epoch_deadline(u64::MAX / 2);
                let parked_instance = linker.instantiate_async(&mut parked, &component).await?;
                let parked_answer =
                    parked_instance.get_typed_func::<(), (u32,)>(&mut parked, "answer")?;
                dropped.store(false, Ordering::Release);
                let task = tokio::spawn(async move {
                    parked
                        .run_concurrent(async |accessor| {
                            parked_answer.call_concurrent(accessor, ()).await
                        })
                        .await
                });
                while calls.load(Ordering::Acquire) < 2 {
                    tokio::task::yield_now().await;
                }
                assert!(!dropped.load(Ordering::Acquire));
                task.abort();
                assert!(task
                    .await
                    .expect_err("pending host call must be cancelled")
                    .is_cancelled());
                assert!(
                    dropped.load(Ordering::Acquire),
                    "cancel drops the import future"
                );
                // A fresh store remains usable after cancellation and a trap.
                cancel.store(false, Ordering::Release);
                let mut fresh = Store::new(&engine, ());
                fresh.set_fuel(u64::MAX)?;
                fresh.set_epoch_deadline(u64::MAX / 2);
                let instance = linker.instantiate_async(&mut fresh, &component).await?;
                let trap = instance.get_typed_func::<(), ()>(&mut fresh, "trap")?;
                let error = fresh
                    .run_concurrent(async |accessor| trap.call_concurrent(accessor, ()).await)
                    .await
                    .and_then(|result| result)
                    .expect_err("unreachable traps");
                assert_eq!(
                    error.downcast_ref::<wasmtime::Trap>(),
                    Some(&wasmtime::Trap::UnreachableCodeReached)
                );
                Ok(())
            })
        })?;
    runner.join().expect("runner thread")?;
    done.store(true, Ordering::Release);
    ticker.join().expect("ticker thread");
    println!("async_callback_cancel_ok");
    std::io::stdout().flush()?;
    // Allow the observer to sample this worker before collecting wait4's peak.
    let mut end = [0];
    std::io::stdin().read_exact(&mut end)?;
    Ok(())
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    ))
))]
fn main() {
    std::process::exit(1);
}
