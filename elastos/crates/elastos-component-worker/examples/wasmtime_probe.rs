//! Test-only fixture. Build with `cargo build -p elastos-component-worker --example wasmtime_probe`
//! before `cargo test -p elastos-component-worker --test wasmtime_fence`.
//! Ready proves real Wasmtime 48 component JIT, execution, and trap recovery.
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
    use wasmtime::component::{Component, Linker};
    use wasmtime::{Engine, Store};
    eprintln!("wasmtime probe: read launch verification");
    let mut input = std::io::stdin().lock();
    let mut verified = [0; 25];
    input.read_exact(&mut verified)?;
    assert_eq!(&verified, b"{\"op\":\"launch_verified\"}\n");
    eprintln!("wasmtime probe: disable process inspection");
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
    if protected != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "process inspection protection failed: {}",
                std::io::Error::last_os_error()
            ),
        )
        .into());
    }
    eprintln!("wasmtime probe: configure native JIT engine");
    let engine = Engine::default();
    let bytes = wat::parse_str(
        r#"(component
        (core module $m
            (func (export "answer") (result i32) i32.const 42)
            (func (export "trap") unreachable))
        (core instance $i (instantiate $m))
        (func (export "answer") (result u32) (canon lift (core func $i "answer")))
        (func (export "trap") (canon lift (core func $i "trap"))))"#,
    )?;
    eprintln!("wasmtime probe: compile component and publish executable memory");
    let component = Component::new(&engine, bytes)?;
    eprintln!("wasmtime probe: instantiate and execute answer");
    let mut store = Store::new(&engine, ());
    let instance = Linker::new(&engine).instantiate(&mut store, &component)?;
    let answer = instance.get_typed_func::<(), (u32,)>(&mut store, "answer")?;
    assert_eq!(answer.call(&mut store, ())?, (42,));
    #[cfg(target_os = "linux")]
    {
        // The first guest call makes Wasmtime query and install its per-thread
        // signal stack. The old worker filter returns EACCES on that query.
        let mut stack = std::mem::MaybeUninit::<libc::stack_t>::uninit();
        let result = unsafe { libc::sigaltstack(std::ptr::null(), stack.as_mut_ptr()) };
        assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
        let stack = unsafe { stack.assume_init() };
        assert_eq!(stack.ss_flags & libc::SS_DISABLE, 0);
        assert!(
            stack.ss_size >= 64 * 4096,
            "Wasmtime signal stack is too small"
        );
    }
    eprintln!("wasmtime probe: execute and recover from unreachable trap");
    let trap = instance.get_typed_func::<(), ()>(&mut store, "trap")?;
    let error = trap
        .call(&mut store, ())
        .expect_err("unreachable must trap");
    assert_eq!(
        error.downcast_ref::<wasmtime::Trap>(),
        Some(&wasmtime::Trap::UnreachableCodeReached)
    );
    eprintln!("wasmtime probe: execute fresh instance after trap");
    // Wasmtime 48 poisons the Store after a component trap. Recovery owns a
    // fresh Store as well as a fresh instance, while reusing the JIT engine
    // and compiled component in this same fenced process.
    drop(store);
    let mut store = Store::new(&engine, ());
    let instance = Linker::new(&engine).instantiate(&mut store, &component)?;
    assert_eq!(
        instance
            .get_typed_func::<(), (u32,)>(&mut store, "answer")?
            .call(&mut store, ())?,
        (42,)
    );
    std::io::stdout().write_all(b"{\"ready\":true}\n")?;
    let mut next = [0];
    assert_eq!(input.read(&mut next)?, 0);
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
