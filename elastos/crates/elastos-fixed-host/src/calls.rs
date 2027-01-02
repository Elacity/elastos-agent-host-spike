//! `calls.txt` as a filter program for Linux.

/// One row for each call: its name, its number on ARM (aarch64) and on Intel
/// (x86-64), and who needs it. `-` means that this machine has no such call.
pub const CALLS: &str = include_str!("../calls.txt");

/// The number of rows. A longer list needs a change here too, in the open.
#[cfg(test)]
const LENGTH: usize = 127;

/// One instruction: code, jump if true, jump if false, operand.
pub type Instruction = (u16, u8, u8, u32);

const LOAD: u16 = 0x20;
const JUMP_EQUAL: u16 = 0x15;
const JUMP_AT_LEAST: u16 = 0x35;
const RETURN: u16 = 0x06;
const NUMBER: u32 = 0;
const MACHINE: u32 = 4;
const ALLOW: u32 = 0x7fff_0000;
/// `SECCOMP_RET_ERRNO` with `ENOSYS`, 38 on both machines.
const NO_SUCH_CALL: u32 = 0x0005_0000 | 38;
/// x86-64 has a second numbering (x32) from here on.
const SECOND_NUMBERING: u32 = 0x4000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    Aarch64,
    X86_64,
}

impl Machine {
    /// The machine that this program was built for.
    #[cfg(target_os = "linux")]
    pub const fn this() -> Option<Self> {
        if cfg!(target_arch = "aarch64") {
            Some(Self::Aarch64)
        } else if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else {
            None
        }
    }

    const fn mark(self) -> u32 {
        match self {
            Self::Aarch64 => 0xc000_00b7,
            Self::X86_64 => 0xc000_003e,
        }
    }
}

/// The names and numbers that one machine has. A row that cannot be read is an
/// error: a list with a hole must not start Home.
pub fn numbers(list: &str, machine: Machine) -> Result<Vec<(&str, u32)>, String> {
    let mut found = Vec::new();
    for row in list.lines().filter(|row| !row.starts_with('#')) {
        let cells: Vec<_> = row.split_whitespace().collect();
        let [name, arm, intel, _who, ..] = cells[..] else {
            if cells.is_empty() {
                continue;
            }
            return Err(format!("the row {row:?} of the list has not four parts"));
        };
        let cell = match machine {
            Machine::Aarch64 => arm,
            Machine::X86_64 => intel,
        };
        if cell != "-" {
            let number = cell
                .parse()
                .map_err(|_| format!("the row {row:?} of the list has a wrong number"))?;
            found.push((name, number));
        }
    }
    if found.is_empty() {
        return Err("the list is empty".into());
    }
    Ok(found)
}

/// The filter for one machine: what is on the list may run, and every other
/// call gets the answer "there is no such call". So does a call that comes with
/// the numbers of another machine.
pub fn program(list: &str, machine: Machine) -> Result<Vec<Instruction>, String> {
    let mut code = vec![
        (LOAD, 0, 0, MACHINE),
        (JUMP_EQUAL, 1, 0, machine.mark()),
        (RETURN, 0, 0, NO_SUCH_CALL),
        (LOAD, 0, 0, NUMBER),
        (JUMP_AT_LEAST, 0, 1, SECOND_NUMBERING),
        (RETURN, 0, 0, NO_SUCH_CALL),
    ];
    for (_, number) in numbers(list, machine)? {
        code.push((JUMP_EQUAL, 0, 1, number));
        code.push((RETURN, 0, 0, ALLOW));
    }
    code.push((RETURN, 0, 0, NO_SUCH_CALL));
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const MACHINES: [Machine; 2] = [Machine::Aarch64, Machine::X86_64];

    /// What Linux does with the program for one call.
    fn answer(code: &[Instruction], mark: u32, number: u32) -> u32 {
        let (mut at, mut value) = (0, 0);
        loop {
            let (what, yes, no, operand) = code[at];
            at += 1;
            let jump = |met: bool| usize::from(if met { yes } else { no });
            match what {
                LOAD => value = if operand == MACHINE { mark } else { number },
                JUMP_EQUAL => at += jump(value == operand),
                JUMP_AT_LEAST => at += jump(value >= operand),
                RETURN => return operand,
                other => panic!("instruction {other:#x}"),
            }
        }
    }

    #[test]
    fn what_is_on_the_list_runs_and_nothing_else() {
        for machine in MACHINES {
            let code = program(CALLS, machine).unwrap();
            let listed: BTreeSet<u32> = numbers(CALLS, machine)
                .unwrap()
                .into_iter()
                .map(|(_, number)| number)
                .collect();
            for number in 0..1000 {
                let want = if listed.contains(&number) {
                    ALLOW
                } else {
                    NO_SUCH_CALL
                };
                assert_eq!(
                    answer(&code, machine.mark(), number),
                    want,
                    "{machine:?} {number}"
                );
            }
            let read = numbers(CALLS, machine).unwrap()[0].1;
            for other in [
                0,
                0x4000_0003,
                0x4000_0028,
                MACHINES.iter().find(|one| **one != machine).unwrap().mark(),
            ] {
                assert_eq!(
                    answer(&code, other, read),
                    NO_SUCH_CALL,
                    "{machine:?} {other:#x}"
                );
            }
            assert_eq!(
                answer(&code, machine.mark(), SECOND_NUMBERING | read),
                NO_SUCH_CALL
            );
            // Linux takes at most 4096 instructions.
            assert!(code.len() < 1024, "{}", code.len());
        }
    }

    /// The test that turns red when the list grows. Before you change LENGTH,
    /// say in the row who needs the new call, and why nothing on the list does.
    #[test]
    fn the_list_does_not_grow_by_itself() {
        let rows: Vec<&str> = CALLS
            .lines()
            .filter(|row| !row.starts_with('#') && !row.trim().is_empty())
            .collect();
        let names: Vec<&str> = rows
            .iter()
            .map(|row| row.split(' ').next().unwrap())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            names, sorted,
            "the rows are in the order of their names, each once"
        );
        assert_eq!(
            rows.len(),
            LENGTH,
            "the list of system calls has another length"
        );
        for machine in MACHINES {
            let found = numbers(CALLS, machine).unwrap();
            let different: BTreeSet<u32> = found.iter().map(|(_, number)| *number).collect();
            assert_eq!(
                different.len(),
                found.len(),
                "{machine:?} has a number twice"
            );
        }
    }

    #[test]
    fn a_list_with_a_hole_is_refused() {
        assert!(program("", Machine::Aarch64).unwrap_err().contains("empty"));
        assert!(program("# only words\n", Machine::Aarch64).is_err());
        assert!(program("read 63\n", Machine::Aarch64)
            .unwrap_err()
            .contains("four parts"));
        assert!(program("read x 0 home\n", Machine::Aarch64)
            .unwrap_err()
            .contains("wrong number"));
        assert!(program("read -1 0 home\n", Machine::Aarch64).is_err());
    }
}
