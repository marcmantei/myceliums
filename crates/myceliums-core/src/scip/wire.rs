//! The part of the protobuf wire format that a SCIP index uses.
//!
//! A SCIP index can have hundreds of megabytes, so it is read one field at a
//! time and nothing of it is copied that is not needed. The bytes come from a
//! file somebody else wrote: every length is checked against what is there.

use std::io::{self, Read};

/// The bytes are no protobuf message, or not all of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Malformed;

/// What a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Value<'a> {
    Number(u64),
    /// A string, a message, or packed numbers.
    Bytes(&'a [u8]),
    /// Of a type SCIP does not use.
    Other,
}

impl<'a> Value<'a> {
    pub(super) fn text(self) -> Result<&'a str, Malformed> {
        match self {
            Self::Bytes(bytes) => std::str::from_utf8(bytes).map_err(|_| Malformed),
            _ => Err(Malformed),
        }
    }

    pub(super) fn message(self) -> Result<Fields<'a>, Malformed> {
        match self {
            Self::Bytes(bytes) => Ok(Fields(bytes)),
            _ => Err(Malformed),
        }
    }

    /// A number that is not negative.
    pub(super) fn number(self) -> Result<u32, Malformed> {
        match self {
            Self::Number(n) => u32::try_from(n).map_err(|_| Malformed),
            _ => Err(Malformed),
        }
    }
}

/// The fields of one message, in their order: their numbers and values. Ends
/// after the first malformed one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Fields<'a>(pub(super) &'a [u8]);

impl<'a> Fields<'a> {
    fn next_field(&mut self) -> Result<(u64, Value<'a>), Malformed> {
        let key = self.varint()?;
        let value = match key & 7 {
            0 => Value::Number(self.varint()?),
            1 => {
                self.take(8)?;
                Value::Other
            }
            2 => {
                let length = self.varint()?;
                Value::Bytes(self.take(usize::try_from(length).map_err(|_| Malformed)?)?)
            }
            5 => {
                self.take(4)?;
                Value::Other
            }
            _ => return Err(Malformed),
        };
        Ok((key >> 3, value))
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Malformed> {
        let (taken, rest) = self.0.split_at_checked(length).ok_or(Malformed)?;
        self.0 = rest;
        Ok(taken)
    }

    fn varint(&mut self) -> Result<u64, Malformed> {
        varint(|| {
            let (&byte, rest) = self.0.split_first().ok_or(Malformed)?;
            self.0 = rest;
            Ok(byte)
        })
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u64, Value<'a>), Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.next_field();
        if field.is_err() {
            self.0 = &[];
        }
        Some(field)
    }
}

/// The numbers of a packed field.
pub(super) fn packed(bytes: &[u8]) -> impl Iterator<Item = Result<u32, Malformed>> + '_ {
    let mut rest = Fields(bytes);
    std::iter::from_fn(move || {
        (!rest.0.is_empty()).then(|| {
            let number = rest.varint().map(Value::Number).and_then(Value::number);
            if number.is_err() {
                rest.0 = &[];
            }
            number
        })
    })
}

fn varint<E: From<Malformed>>(mut byte: impl FnMut() -> Result<u8, E>) -> Result<u64, E> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let next = byte()?;
        value |= u64::from(next & 0x7f) << shift;
        if next & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Malformed.into())
}

impl From<Malformed> for io::Error {
    fn from(_: Malformed) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, "it is no SCIP index")
    }
}

/// Reads the fields of a message from `input` that hold bytes, one at a time
/// into the same buffer, and hands each to `field` with its number.
pub(super) fn read_fields(
    mut input: impl Read,
    mut field: impl FnMut(u64, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = Vec::new();
    let mut byte = [0];
    // The end of the input is an end only before a field.
    while input.read(&mut byte)? == 1 {
        let mut first = Some(byte[0]);
        let mut next = || match first.take() {
            Some(byte) => Ok(byte),
            None => {
                let mut byte = [0];
                input.read_exact(&mut byte).map(|()| byte[0])
            }
        };
        let key = varint(&mut next)?;
        let length = match key & 7 {
            0 => {
                varint(&mut next)?;
                continue;
            }
            2 => varint(&mut next)?,
            _ => return Err(Malformed.into()),
        };
        buffer.clear();
        // Allocates as it reads, not what the length says.
        input.by_ref().take(length).read_to_end(&mut buffer)?;
        if buffer.len() as u64 != length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        field(key >> 3, &buffer)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::test_index::{bytes, number};

    fn fields(message: &[u8]) -> Vec<Result<(u64, Value<'_>), Malformed>> {
        Fields(message).collect()
    }

    #[test]
    fn a_message_is_its_fields_in_order() {
        let mut message = number(3, 300);
        message.extend(bytes(1, b"abc"));
        message.extend([0x15, 1, 2, 3, 4]); // field 2, four bytes
        assert_eq!(
            fields(&message),
            [
                Ok((3, Value::Number(300))),
                Ok((1, Value::Bytes(b"abc"))),
                Ok((2, Value::Other)),
            ]
        );
        assert!(fields(b"").is_empty());
    }

    #[test]
    fn a_message_that_is_cut_off_ends_with_an_error() {
        let whole = [number(3, 300), bytes(1, b"abc")].concat();
        for end in 1..whole.len() {
            let read = fields(&whole[..end]);
            let is_whole_field = end == 3;
            assert_eq!(read.last().unwrap().is_err(), !is_whole_field, "{end}");
        }
        // A length beyond the end, a number that does not end, a type that
        // does not exist.
        for broken in [&b"\x0a\xff\xff\x7f"[..], &[0x08; 1], &[0xff; 11], &[0x0f]] {
            assert_eq!(fields(broken).last(), Some(&Err(Malformed)), "{broken:?}");
        }
    }

    #[test]
    fn packed_numbers_are_not_negative() {
        let read: Vec<_> = packed(&[1, 0xac, 0x02, 0]).collect();
        assert_eq!(read, [Ok(1), Ok(300), Ok(0)]);
        let minus_one = [
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 5,
        ];
        assert_eq!(packed(&minus_one).collect::<Vec<_>>(), [Err(Malformed)]);
    }

    #[test]
    fn a_file_is_read_field_by_field() {
        let file = [number(9, 1), bytes(1, b"one"), bytes(2, b"")].concat();
        let read = |file: &[u8]| {
            let mut fields = Vec::new();
            read_fields(file, |number, bytes| {
                fields.push((number, bytes.to_vec()));
                Ok(())
            })
            .map(|()| fields)
        };
        assert_eq!(read(&file).unwrap(), [(1, b"one".to_vec()), (2, vec![])]);
        for end in [1, 3, 5] {
            assert!(read(&file[..end]).is_err(), "{end}");
        }
        // A length of an exabyte is an error, not an allocation.
        let huge = [&[0x0a][..], &[0xff; 8], &[0x0f]].concat();
        assert!(read(&huge).is_err());
    }
}
