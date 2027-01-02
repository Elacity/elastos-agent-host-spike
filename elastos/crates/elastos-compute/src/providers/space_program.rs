//! The program of a WebSpace that people build. It is run like an app's part: a
//! core module that imports nothing, in a fresh store for every question, with
//! the fuel, time and memory of one part. So it has no way to a file, a clock,
//! an address or an earlier question.
//!
//! No app lends it anything: Home asks it, so it gets one part's full share.
//!
//! Only the closed worker process compiles and runs it (`elastos-component-worker`,
//! its order `answer`). Home itself never does.

use std::sync::Arc;

use wasmtime::Module;

use super::component::worker::resolve_engine;
use super::module_instantiate::{compile_part, run_child, PartRun};

/// Largest program that Home takes.
pub const MAX_PROGRAM_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub struct SpaceProgram(Module);

impl SpaceProgram {
    /// The caller has checked who signed `wasm`. This checks what it is.
    pub fn new(wasm: &[u8]) -> Result<Self, &'static str> {
        if wasm.len() > MAX_PROGRAM_BYTES {
            return Err("the program is larger than 1 MB");
        }
        // The worker's own engine: its fence refuses what the one of Home needs.
        let engine = resolve_engine(false).map_err(|_| "engine setup failed")?;
        compile_part(&engine, wasm).map(Self)
    }

    /// Ask one question on this thread. It ends by itself after 2 seconds.
    pub fn ask(&self, question: &[u8]) -> Result<Vec<u8>, &'static str> {
        run_child(
            self.0.clone(),
            question,
            &mut PartRun::alone(),
            Arc::default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `run` is the body of the one function that answers.
    fn program(imports: &str, run: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(module {imports} (memory (export "memory") 1) (global $n (mut i32) (i32.const 0))
                (data (i32.const 64) "yes")
                (func (export "alloc") (param i32) (result i32) i32.const 1024)
                (func (export "run") (param i32 i32) (result i64) {run}))"#
        ))
        .unwrap()
    }

    /// Address 64 and length 3.
    const YES: &str = "i64.const 274877906947";

    #[test]
    fn it_answers_and_remembers_nothing() {
        // The answer is as long as the number of questions it has seen.
        let count = "(global.set $n (i32.add (global.get $n) (i32.const 1)))
            (i64.or (i64.shl (i64.const 64) (i64.const 32)) (i64.extend_i32_u (global.get $n)))";
        let program = SpaceProgram::new(&program("", count)).unwrap();
        assert_eq!(program.ask(b"").unwrap(), b"y");
        assert_eq!(program.ask(b"").unwrap(), b"y");
    }

    #[test]
    fn it_brings_no_way_out() {
        assert!(SpaceProgram::new(&program("", YES)).is_ok());
        let asks = r#"(import "outside" "write" (func (param i32) (result i32)))"#;
        let refused = SpaceProgram::new(&program(asks, YES)).err();
        assert_eq!(refused, Some("child imports are forbidden"));
        assert!(SpaceProgram::new(b"\0asm\x01\0\0\0").is_err());
        assert!(SpaceProgram::new(&vec![0; MAX_PROGRAM_BYTES + 1]).is_err());
    }

    #[test]
    fn one_that_never_answers_is_ended() {
        let forever = SpaceProgram::new(&program("", "(loop $on (br $on)) unreachable")).unwrap();
        assert!(forever.ask(b"").is_err());
        let far = SpaceProgram::new(&program("", "i64.const -1")).unwrap();
        assert!(far.ask(b"").is_err());
    }
}
