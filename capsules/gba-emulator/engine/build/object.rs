//! A finished WebAssembly program as an object file for the linker.
//!
//! A linked program has fixed addresses, function numbers and table places.
//! An object file names them, and the linker puts numbers in. This turns the
//! numbers back into names:
//!
//! * Every load and store gets the address of the engine's window added to its
//!   fixed part. A pointer of the engine stays what it was and means a place in
//!   the window. The engine cannot name a place outside of it below the window,
//!   and what lies above ends the app.
//! * A function that the engine calls through its table goes through a second
//!   table in memory, because the linker orders the real one anew.
//! * An outside call either goes to Rust, through that same table, or answers
//!   0, or stops the app. None is left for the outside.
//!
//! It reads what this one program has. Anything else is an error here and
//! never a guess.

use crate::plan::Plan;
use std::collections::BTreeMap;

pub struct Made {
    pub object: Vec<u8>,
    /// The first content of the window: address, length and bytes, again and
    /// again, numbers with the lowest byte first.
    pub image: Vec<u8>,
}

/// Two names that Rust defines and uses.
pub const WINDOW: &str = "gba_engine_window";
pub const TABLE: &str = "gba_engine_table";
pub const TURNS: &str = "gba_engine_turns";

const I32: u8 = 0x7f;
const PAGE: u32 = 65_536;

type Refused = String;
type Answer<T> = Result<T, Refused>;

fn refuse<T>(why: impl Into<String>) -> Answer<T> {
    Err(why.into())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn done(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn byte(&mut self) -> Answer<u8> {
        let byte = self.bytes.get(self.at).copied();
        self.at += 1;
        byte.ok_or_else(|| "the program ends too early".into())
    }

    fn take(&mut self, len: usize) -> Answer<&'a [u8]> {
        let end = self.at.checked_add(len);
        let part = end.and_then(|end| self.bytes.get(self.at..end));
        self.at = end.unwrap_or(usize::MAX);
        part.ok_or_else(|| "the program ends too early".into())
    }

    fn u32(&mut self) -> Answer<u32> {
        let mut value = 0u64;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return u32::try_from(value).map_err(|_| "a number is too large".into());
            }
        }
        refuse("a number is too long")
    }

    fn i32(&mut self) -> Answer<i32> {
        let mut value = 0i64;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            value |= i64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                let unused = 64 - shift - 7;
                let value = value << unused >> unused;
                return i32::try_from(value).map_err(|_| "a number is too large".into());
            }
        }
        refuse("a number is too long")
    }

    /// The bytes of one number, as they stand.
    fn number(&mut self) -> Answer<&'a [u8]> {
        let from = self.at;
        for _ in 0..10 {
            if self.byte()? & 0x80 == 0 {
                return Ok(&self.bytes[from..self.at]);
            }
        }
        refuse("a number is too long")
    }

    fn name(&mut self) -> Answer<&'a str> {
        let len = self.u32()? as usize;
        std::str::from_utf8(self.take(len)?).map_err(|_| "a name is not text".into())
    }

    /// The fixed start of a table entry or of data.
    fn place(&mut self) -> Answer<u32> {
        if self.byte()? != 0x41 {
            return refuse("a start is not a plain number");
        }
        let value = self.i32()?;
        if self.byte()? != 0x0b {
            return refuse("a start is not a plain number");
        }
        u32::try_from(value).map_err(|_| "a start is below 0".into())
    }
}

#[derive(Clone, PartialEq)]
struct Shape {
    takes: Vec<u8>,
    gives: Vec<u8>,
}

#[derive(Default)]
struct Program<'a> {
    shapes: Vec<Shape>,
    /// The raw list of shapes, which the object file repeats.
    outside: Vec<(&'a str, u32)>,
    functions: Vec<u32>,
    globals: Vec<(u8, bool, i32)>,
    table: Vec<u32>,
    bodies: Vec<&'a [u8]>,
    data: Vec<(u32, &'a [u8])>,
    names: BTreeMap<u32, &'a str>,
}

impl<'a> Program<'a> {
    fn read(bytes: &'a [u8]) -> Answer<Self> {
        let mut all = Reader::new(bytes);
        if all.take(8)? != b"\0asm\x01\0\0\0" {
            return refuse("not a WebAssembly program");
        }
        let mut program = Self::default();
        while !all.done() {
            let kind = all.byte()?;
            let len = all.u32()? as usize;
            let mut part = Reader::new(all.take(len)?);
            program.section(kind, &mut part)?;
        }
        if program.bodies.len() != program.functions.len() {
            return refuse("functions without a body");
        }
        Ok(program)
    }

    fn section(&mut self, kind: u8, part: &mut Reader<'a>) -> Answer<()> {
        match kind {
            0 => {
                if part.name()? == "name" {
                    self.read_names(part)?;
                }
                Ok(())
            }
            1 => {
                for _ in 0..part.u32()? {
                    if part.byte()? != 0x60 {
                        return refuse("a shape that is no function");
                    }
                    let takes = part.u32()? as usize;
                    let takes = part.take(takes)?.to_vec();
                    let gives = part.u32()? as usize;
                    let gives = part.take(gives)?.to_vec();
                    self.shapes.push(Shape { takes, gives });
                }
                Ok(())
            }
            2 => {
                for _ in 0..part.u32()? {
                    part.name()?;
                    let name = part.name()?;
                    if part.byte()? != 0 {
                        return refuse("something from outside that is no function");
                    }
                    self.outside.push((name, part.u32()?));
                }
                Ok(())
            }
            3 => {
                for _ in 0..part.u32()? {
                    self.functions.push(part.u32()?);
                }
                Ok(())
            }
            // One table and one memory; both are made anew.
            4 | 5 => match part.u32()? {
                1 => Ok(()),
                _ => refuse("more than one table or memory"),
            },
            6 => {
                for _ in 0..part.u32()? {
                    let (kind, changes) = (part.byte()?, part.byte()? == 1);
                    self.globals.push((kind, changes, part.place()? as i32));
                }
                Ok(())
            }
            7 => Ok(()),
            9 => {
                for _ in 0..part.u32()? {
                    if part.u32()? != 0 || part.place()? != 1 || !self.table.is_empty() {
                        return refuse("a table that is filled in another way");
                    }
                    self.table.push(u32::MAX);
                    for _ in 0..part.u32()? {
                        self.table.push(part.u32()?);
                    }
                }
                Ok(())
            }
            10 => {
                for _ in 0..part.u32()? {
                    let len = part.u32()? as usize;
                    self.bodies.push(part.take(len)?);
                }
                Ok(())
            }
            11 => {
                for _ in 0..part.u32()? {
                    if part.u32()? != 0 {
                        return refuse("data that is copied later");
                    }
                    let place = part.place()?;
                    let len = part.u32()? as usize;
                    self.data.push((place, part.take(len)?));
                }
                Ok(())
            }
            other => refuse(format!("a section of kind {other}")),
        }
    }

    fn read_names(&mut self, part: &mut Reader<'a>) -> Answer<()> {
        while !part.done() {
            let kind = part.byte()?;
            let len = part.u32()? as usize;
            let mut names = Reader::new(part.take(len)?);
            if kind == 1 {
                for _ in 0..names.u32()? {
                    let function = names.u32()?;
                    self.names.insert(function, names.name()?);
                }
            }
        }
        Ok(())
    }

    fn number_of(&self, name: &str) -> Answer<u32> {
        let mut found = self.names.iter().filter(|(_, it)| **it == name);
        match (found.next(), found.next()) {
            (Some((number, _)), None) => Ok(*number),
            _ => refuse(format!("the engine has no single function {name}")),
        }
    }
}

/// How the linker changes a place, by the numbers of its own format.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    Function = 0,
    TablePlace = 2,
    Address = 3,
    Shape = 6,
    Global = 7,
    TableNumber = 20,
}

#[derive(Clone, Copy)]
struct Reloc {
    change: Change,
    at: u32,
    what: u32,
    plus: u32,
}

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    relocs: Vec<Reloc>,
}

impl Writer {
    fn u32(&mut self, mut value: u32) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                return self.bytes.push(byte);
            }
            self.bytes.push(byte | 0x80);
        }
    }

    fn i32(&mut self, mut value: i32) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0) {
                return self.bytes.push(byte);
            }
            self.bytes.push(byte | 0x80);
        }
    }

    fn name(&mut self, name: &str) {
        self.u32(name.len() as u32);
        self.bytes.extend(name.as_bytes());
    }

    /// Five bytes that the linker fills.
    fn later(&mut self, change: Change, what: u32, plus: u32) {
        let at = self.bytes.len() as u32;
        self.relocs.push(Reloc {
            change,
            at,
            what,
            plus,
        });
        self.bytes.extend([0x80, 0x80, 0x80, 0x80, 0x00]);
    }

    fn append(&mut self, other: Writer) {
        let moved = self.bytes.len() as u32;
        self.bytes.extend(other.bytes);
        let relocs = other.relocs.into_iter();
        self.relocs.extend(relocs.map(|it| Reloc {
            at: it.at + moved,
            ..it
        }));
    }

    fn section(&mut self, kind: u8, content: &[u8]) {
        self.bytes.push(kind);
        self.u32(content.len() as u32);
        self.bytes.extend(content);
    }

    fn custom(&mut self, name: &str, content: &[u8]) {
        let mut whole = Writer::default();
        whole.name(name);
        whole.bytes.extend(content);
        self.section(0, &whole.bytes);
    }
}

// The linker's names, in the order this file lists them.
const WINDOW_NAME: u32 = 0;
const TABLE_NAME: u32 = 1;
const REAL_TABLE_NAME: u32 = 2;
const FIRST_GLOBAL_NAME: u32 = 3;

struct Convert<'a> {
    program: Program<'a>,
    plan: &'a Plan,
    /// Function numbers of the engine that are left out.
    without: std::ops::RangeInclusive<u32>,
    /// The engine's globals that change; the count of rounds is one more.
    globals: u32,
}

impl Convert<'_> {
    /// In the object the engine's own functions come first, then one for each
    /// outside call, then the one that gives the count.
    fn function_name(&self, number: u32) -> u32 {
        let outside = self.program.outside.len() as u32;
        let first = FIRST_GLOBAL_NAME + self.globals + 1;
        match number.checked_sub(outside) {
            Some(own) => first + own,
            None => first + self.program.functions.len() as u32 + number,
        }
    }

    fn left_out(&self, number: u32) -> bool {
        self.without.contains(&number)
    }

    /// The function whose number in the engine's table is on the stack.
    fn call_by_table(&self, out: &mut Writer, shape: u32) {
        out.bytes.extend([0x41, 2, 0x74, 0x28, 2]);
        out.later(Change::Address, TABLE_NAME, 0);
        self.call_real(out, shape);
    }

    fn call_real(&self, out: &mut Writer, shape: u32) {
        out.bytes.push(0x11);
        out.later(Change::Shape, shape, 0);
        out.later(Change::TableNumber, REAL_TABLE_NAME, 0);
    }

    fn body(&self, number: u32, bytes: &[u8]) -> Answer<Writer> {
        let mut out = Writer::default();
        if self.left_out(number) {
            out.bytes.extend([0, 0x00, 0x0b]);
            return Ok(out);
        }
        let name = self.program.names.get(&number).copied().unwrap_or_default();
        let counted = self.plan.counted.contains(&name);
        let mut body = Reader::new(bytes);
        let groups = body.u32()?;
        out.u32(groups);
        for _ in 0..groups {
            out.bytes.extend(body.number()?);
            out.bytes.push(body.byte()?);
        }
        while !body.done() {
            let op = body.byte()?;
            match op {
                0x00 | 0x01 | 0x05 | 0x0b | 0x0f | 0x1a | 0x1b | 0x45..=0xc4 => out.bytes.push(op),
                0x02..=0x04 => {
                    let gives = body.byte()?;
                    if !matches!(gives, 0x40 | 0x7c..=0x7f) {
                        return refuse(format!("{name}: a block with a shape of its own"));
                    }
                    out.bytes.extend([op, gives]);
                    if op == 0x03 && counted {
                        let count = FIRST_GLOBAL_NAME + self.globals;
                        out.bytes.push(0x23);
                        out.later(Change::Global, count, 0);
                        out.bytes.extend([0x41, 1, 0x6a, 0x24]);
                        out.later(Change::Global, count, 0);
                    }
                }
                0x0c | 0x0d | 0x20..=0x22 | 0x41 | 0x42 => {
                    out.bytes.push(op);
                    out.bytes.extend(body.number()?);
                }
                0x0e => {
                    let targets = body.u32()?;
                    out.bytes.push(op);
                    out.u32(targets);
                    for _ in 0..=targets {
                        out.bytes.extend(body.number()?);
                    }
                }
                0x10 => {
                    out.bytes.push(op);
                    out.later(Change::Function, self.function_name(body.u32()?), 0);
                }
                0x11 => {
                    let shape = body.u32()?;
                    if body.u32()? != 0 {
                        return refuse(format!("{name}: a second table"));
                    }
                    self.call_by_table(&mut out, shape);
                }
                0x23 | 0x24 => {
                    let global = body.u32()?;
                    if global >= self.globals {
                        return refuse(format!("{name}: a global that never changes"));
                    }
                    out.bytes.push(op);
                    out.later(Change::Global, FIRST_GLOBAL_NAME + global, 0);
                }
                0x28..=0x3e => {
                    out.bytes.push(op);
                    out.u32(body.u32()?);
                    out.later(Change::Address, WINDOW_NAME, body.u32()?);
                }
                // The size of its memory never changes.
                0x3f if body.byte()? == 0 => {
                    out.bytes.push(0x41);
                    out.i32(self.plan.window_pages as i32);
                }
                0x43 => {
                    out.bytes.push(op);
                    out.bytes.extend(body.take(4)?);
                }
                0x44 => {
                    out.bytes.push(op);
                    out.bytes.extend(body.take(8)?);
                }
                0xfc => {
                    let kind = body.u32()?;
                    if kind > 7 {
                        return refuse(format!("{name}: instruction fc {kind}"));
                    }
                    out.bytes.push(op);
                    out.u32(kind);
                }
                other => return refuse(format!("{name}: instruction {other:x}")),
            }
        }
        Ok(out)
    }

    /// What stands in for one outside call.
    fn stand_in(&self, name: &str, shape: u32) -> Answer<Writer> {
        let mut out = Writer::default();
        let Shape { takes, gives } = &self.program.shapes[shape as usize];
        out.bytes.push(0);
        let first_answer = self.program.table.len() as u32;
        let answer = self.plan.answers.iter().position(|it| *it == name);
        if name.starts_with("invoke_") {
            // A call through the table that may be given up part way. Nothing
            // gives up here: `_emscripten_throw_longjmp` ends the app.
            let inner = Shape {
                takes: takes[1..].to_vec(),
                gives: gives.clone(),
            };
            let inner = self.program.shapes.iter().position(|it| *it == inner);
            let inner = inner.ok_or_else(|| format!("{name} has no shape"))?;
            for local in 1..takes.len() as u32 {
                out.bytes.push(0x20);
                out.u32(local);
            }
            out.bytes.extend([0x20, 0]);
            self.call_by_table(&mut out, inner as u32);
        } else if let Some(answer) = answer {
            for local in 0..takes.len() as u32 {
                out.bytes.push(0x20);
                out.u32(local);
            }
            out.bytes.extend([0x41, 0, 0x28, 2]);
            out.later(
                Change::Address,
                TABLE_NAME,
                4 * (first_answer + answer as u32),
            );
            self.call_real(&mut out, shape);
        } else if self.plan.quiet.contains(&name) {
            match gives.as_slice() {
                [] => {}
                [I32] => out.bytes.extend([0x41, 0]),
                _ => return refuse(format!("{name} cannot be quiet")),
            }
        } else {
            out.bytes.push(0x00);
        }
        out.bytes.push(0x0b);
        Ok(out)
    }

    fn object(&self) -> Answer<Vec<u8>> {
        let program = &self.program;
        let mut file = Writer::default();
        file.bytes.extend(b"\0asm\x01\0\0\0");

        let mut shapes = Writer::default();
        let count_shape = program.shapes.len() as u32;
        shapes.u32(count_shape + 1);
        for shape in &program.shapes {
            shapes.bytes.push(0x60);
            shapes.u32(shape.takes.len() as u32);
            shapes.bytes.extend(&shape.takes);
            shapes.u32(shape.gives.len() as u32);
            shapes.bytes.extend(&shape.gives);
        }
        shapes.bytes.extend([0x60, 0, 1, I32]);
        file.section(1, &shapes.bytes);

        let mut outside = Writer::default();
        outside.u32(2);
        outside.name("env");
        outside.name("__linear_memory");
        outside.bytes.extend([2, 0, 0]);
        outside.name("env");
        outside.name("__indirect_function_table");
        outside.bytes.extend([1, 0x70, 0, 0]);
        file.section(2, &outside.bytes);

        let mut functions = Writer::default();
        let count = program.functions.len() + program.outside.len() + 1;
        functions.u32(count as u32);
        program.functions.iter().for_each(|it| functions.u32(*it));
        program.outside.iter().for_each(|it| functions.u32(it.1));
        functions.u32(count_shape);
        file.section(3, &functions.bytes);

        let mut globals = Writer::default();
        globals.u32(self.globals + 1);
        for (_, _, start) in &program.globals[..self.globals as usize] {
            globals.bytes.extend([I32, 1, 0x41]);
            globals.i32(*start);
            globals.bytes.push(0x0b);
        }
        globals.bytes.extend([I32, 1, 0x41, 0, 0x0b]);
        file.section(6, &globals.bytes);

        let mut code = Writer::default();
        code.u32(count as u32);
        let outside = program.outside.len() as u32;
        let own = program.bodies.iter().zip(outside..);
        let own = own.map(|(body, number)| self.body(number, body));
        let stand_ins = program.outside.iter();
        let stand_ins = stand_ins.map(|(name, shape)| self.stand_in(name, *shape));
        for body in own.chain(stand_ins) {
            let body = body?;
            code.u32(body.bytes.len() as u32);
            code.append(body);
        }
        // Gives the count of rounds and starts it again.
        let mut turns = Writer::default();
        let counter = FIRST_GLOBAL_NAME + self.globals;
        turns.bytes.extend([0, 0x23]);
        turns.later(Change::Global, counter, 0);
        turns.bytes.extend([0x41, 0, 0x24]);
        turns.later(Change::Global, counter, 0);
        turns.bytes.push(0x0b);
        code.u32(turns.bytes.len() as u32);
        code.append(turns);
        file.section(10, &code.bytes);

        let mut table = Writer::default();
        for (place, function) in program.table.iter().enumerate() {
            if place != 0 && !self.left_out(*function) {
                table.relocs.push(Reloc {
                    change: Change::TablePlace,
                    at: 4 * place as u32,
                    what: self.function_name(*function),
                    plus: 0,
                });
            }
        }
        let places = program.table.len() + self.plan.answers.len() + self.plan.callbacks as usize;
        table.bytes.resize(4 * places, 0);
        let table_len = table.bytes.len() as u32;
        let mut data = Writer::default();
        data.bytes.extend([1, 0, 0x41, 0, 0x0b]);
        data.u32(table_len);
        data.append(table);
        file.section(11, &data.bytes);

        file.custom("linking", &self.linking(table_len)?);
        // Sections count from 0: shapes, outside, functions, globals, code, data.
        for (name, section, relocs) in [
            ("reloc.CODE", 4, &code.relocs),
            ("reloc.DATA", 5, &data.relocs),
        ] {
            let mut list = Writer::default();
            list.u32(section);
            list.u32(relocs.len() as u32);
            for it in relocs {
                list.bytes.push(it.change as u8);
                list.u32(it.at);
                list.u32(it.what);
                if it.change == Change::Address {
                    list.i32(it.plus as i32);
                }
            }
            file.custom(name, &list.bytes);
        }
        Ok(file.bytes)
    }

    fn linking(&self, table_len: u32) -> Answer<Vec<u8>> {
        const LOCAL: u32 = 0x02;
        const HIDDEN: u32 = 0x04;
        const ELSEWHERE: u32 = 0x10;
        const KEPT: u32 = 0x80;
        let program = &self.program;
        let mut names = Writer::default();
        let functions = program.functions.len() + program.outside.len() + 1;
        names.u32(FIRST_GLOBAL_NAME + self.globals + 1 + functions as u32);
        // The window is data that Rust has.
        names.bytes.push(1);
        names.u32(ELSEWHERE);
        names.name(WINDOW);
        names.bytes.push(1);
        names.u32(0);
        names.name(TABLE);
        for number in [0, 0, table_len] {
            names.u32(number);
        }
        names.bytes.push(5);
        names.u32(ELSEWHERE | KEPT);
        names.u32(0);
        for global in 0..=self.globals {
            names.bytes.push(2);
            names.u32(LOCAL);
            names.u32(global);
            names.name(&format!("mgba.global.{global}"));
        }
        let outside = program.outside.len() as u32;
        let mut function = |number: u32, name: &str, open: bool| {
            names.bytes.push(0);
            names.u32(if open { HIDDEN } else { LOCAL });
            names.u32(number);
            names.name(name);
        };
        for (number, engine) in (0..program.functions.len() as u32).zip(outside..) {
            let name = program.names.get(&engine).copied().unwrap_or("unnamed");
            let open = self.plan.calls.contains(&name);
            function(number, &format!("mgba_{name}"), open);
        }
        for (number, (name, _)) in (program.functions.len() as u32..).zip(&program.outside) {
            function(number, &format!("mgba.outside.{name}"), false);
        }
        function(functions as u32 - 1, TURNS, true);

        let mut segments = Writer::default();
        segments.u32(1);
        segments.name(".data.gba_engine_table");
        segments.u32(2);
        segments.u32(0);

        let mut linking = Writer::default();
        linking.u32(2);
        linking.section(8, &names.bytes);
        linking.section(5, &segments.bytes);
        Ok(linking.bytes)
    }
}

pub fn convert(program: &[u8], plan: &Plan) -> Answer<Made> {
    let program = Program::read(program)?;
    for name in plan.calls.iter().chain(plan.counted) {
        program.number_of(name)?;
    }
    for name in plan.answers.iter().chain(plan.quiet) {
        if !program.outside.iter().any(|(it, _)| it == name) {
            return refuse(format!("the engine never asks for {name}"));
        }
    }
    if program.table.len() as u32 != crate::numbers::OWN_FUNCTIONS {
        return refuse("the engine's table has another size than the plan says");
    }
    let first = program.number_of(plan.left_out.0)?;
    let last = program.number_of(plan.left_out.1)?;
    let globals = program.globals.iter();
    let globals = globals.take_while(|it| it.0 == I32 && it.1).count();
    if program.globals[globals..].iter().any(|it| it.1) {
        return refuse("a global that changes, behind one that does not");
    }
    let mut image = Vec::new();
    for (place, bytes) in &program.data {
        let end = u64::from(*place) + bytes.len() as u64;
        if end > u64::from(plan.window_pages) * u64::from(PAGE) {
            return refuse("data behind the end of the window");
        }
        image.extend(place.to_le_bytes());
        image.extend((bytes.len() as u32).to_le_bytes());
        image.extend(*bytes);
    }
    let convert = Convert {
        program,
        plan,
        without: first..=last,
        globals: globals as u32,
    };
    Ok(Made {
        object: convert.object()?,
        image,
    })
}

/// One file in the format that `ar` writes, with nothing about who made it.
pub fn archive(name: &str, object: &[u8]) -> Vec<u8> {
    let mut archive = b"!<arch>\n".to_vec();
    let head = format!(
        "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
        format!("{name}/"),
        0,
        0,
        0,
        "644",
        object.len()
    );
    archive.extend(head.as_bytes());
    archive.extend(object);
    if object.len() % 2 == 1 {
        archive.push(b'\n');
    }
    archive
}
