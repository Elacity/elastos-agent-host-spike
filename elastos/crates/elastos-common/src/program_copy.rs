//! How Home copies a program that it has checked, or is about to check.

use std::io::{self, BufReader, Read, Write};

/// Copies what is left of a program, a megabyte at a time. On a busy disk each
/// write waits for its turn, and a program is hundreds of megabytes. Linux
/// still copies from file to file by itself.
pub fn copy_program<R: Read + ?Sized, W: Write + ?Sized>(
    from: &mut R,
    to: &mut W,
) -> io::Result<u64> {
    io::copy(&mut BufReader::with_capacity(1 << 20, from), to)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_program_is_copied_in_large_pieces() {
        struct Pieces(Vec<u8>, usize);
        impl std::io::Write for Pieces {
            fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
                self.1 += 1;
                self.0.extend_from_slice(piece);
                Ok(piece.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let program: Vec<u8> = (0..(3 << 20) + 7).map(|at: usize| at as u8).collect();
        let mut pieces = Pieces(Vec::new(), 0);
        let copied = super::copy_program(&mut program.as_slice(), &mut pieces).unwrap();
        assert_eq!(copied, program.len() as u64);
        assert!(pieces.0 == program, "every byte, in its order");
        assert_eq!(pieces.1, 4, "a write for each megabyte");
    }
}
