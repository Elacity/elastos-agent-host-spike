//! The connection of `same_computer.rs` with a book of Elastos Numbers beside it. A first version for review:
//! docs/ELASTOS_NUMBERS.md says what a book is, docs/CONNECTION_MODULE.md has the contract.
//!
//! Build it with `rustc --edition 2021 -O -C panic=abort --crate-type cdylib same_computer_numbers.rs`.
//!
//! A module that belongs to a phone company would ask the company's office. This one asks a program that listens on
//! this computer. It carries a question and its answer and reads neither: Home checks who signed them.
use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

#[path = "same_computer.rs"]
mod same_computer;

/// Where the office listens. Each way it gets four bytes with the length, and then the text.
const OFFICE: u16 = 24_816;
const LIMIT: u32 = 512 * 1024;

type Answer = unsafe extern "C" fn(*mut c_void, *const u8, usize);

#[repr(C)]
pub struct Numbers {
    size: u32,
    version: u32,
    ask: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, Answer) -> i32,
}

fn ask_the_office(question: &[u8]) -> std::io::Result<Vec<u8>> {
    // Together less than the four seconds that Home waits.
    let wait = Duration::from_secs(1);
    let mut office = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], OFFICE)), wait)?;
    office.set_read_timeout(Some(wait))?;
    office.set_write_timeout(Some(wait))?;
    office.write_all(&(question.len() as u32).to_be_bytes())?;
    office.write_all(question)?;
    let mut length = [0; 4];
    office.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length).min(LIMIT);
    let mut answer = vec![0; length as usize];
    office.read_exact(&mut answer)?;
    Ok(answer)
}

unsafe extern "C" fn ask(
    _handle: *mut c_void,
    question: *const u8,
    length: usize,
    context: *mut c_void,
    answer: Answer,
) -> i32 {
    match ask_the_office(std::slice::from_raw_parts(question, length)) {
        Ok(text) => {
            answer(context, text.as_ptr(), text.len());
            0
        }
        Err(_) => 1,
    }
}

static NUMBERS: Numbers = Numbers { size: std::mem::size_of::<Numbers>() as u32, version: 1, ask };

#[no_mangle]
pub extern "C" fn elastos_carrier_numbers_v1() -> *const Numbers {
    &NUMBERS
}
