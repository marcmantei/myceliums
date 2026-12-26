//! One file of a SCIP index, read next to the file as it is now.

use super::wire::{packed, Fields, Malformed, Value};

/// A name in a file, and the symbol it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Occurrence<'a> {
    /// From 0.
    pub line: u32,
    /// In bytes from the start of the line.
    pub start: u32,
    /// The name, as the file has it.
    pub text: &'a str,
    pub symbol: &'a str,
    /// Whether the symbol is defined here, not referred to.
    pub is_definition: bool,
}

/// The path of the file, relative to the root of the index.
pub(super) fn path(document: &[u8]) -> Result<&str, Malformed> {
    let mut path = Err(Malformed);
    for field in Fields(document) {
        if let (1, value) = field? {
            path = value.text();
        }
    }
    path
}

/// The symbols the file defines, whatever it holds now.
pub(super) fn defined(document: &[u8]) -> Result<Vec<&str>, Malformed> {
    let mut symbols = Vec::new();
    for field in Fields(document) {
        if let (2, value) = field? {
            let occurrence = RawOccurrence::read(value.message()?)?;
            symbols.extend(occurrence.filter(|o| o.is_definition).map(|o| o.symbol));
        }
    }
    Ok(symbols)
}

/// The names in a file that holds `source` now. `None` when it is not the
/// text that was indexed: then a range of the document does not cover a whole
/// word.
pub(super) fn occurrences<'a>(
    document: &'a [u8],
    source: &'a str,
) -> Result<Option<Vec<Occurrence<'a>>>, Malformed> {
    let lines: Vec<&str> = source.split('\n').collect();
    let encoding = Encoding::of(document)?;
    let mut occurrences = Vec::new();
    for field in Fields(document) {
        let (2, value) = field? else {
            continue;
        };
        let Some(raw) = RawOccurrence::read(value.message()?)? else {
            continue;
        };
        let place = lines.get(raw.line as usize).and_then(|line| {
            let start = encoding.byte_offset(line, raw.start)?;
            let end = encoding.byte_offset(line, raw.end)?;
            Some((start as u32, whole_word(line, start, end)?))
        });
        let Some((start, text)) = place else {
            return Ok(None);
        };
        occurrences.push(Occurrence {
            line: raw.line,
            start,
            text,
            symbol: raw.symbol,
            is_definition: raw.is_definition,
        });
    }
    occurrences.sort_by_key(|o| (o.line, o.start));
    Ok(Some(occurrences))
}

/// An occurrence as the index counts characters.
struct RawOccurrence<'a> {
    line: u32,
    start: u32,
    end: u32,
    symbol: &'a str,
    is_definition: bool,
}

impl<'a> RawOccurrence<'a> {
    /// `None` for one that is no name: it has no symbol, covers nothing (a
    /// file as a module) or several lines.
    fn read(fields: Fields<'a>) -> Result<Option<Self>, Malformed> {
        let mut range = Vec::new();
        let mut typed = None;
        let mut symbol = "";
        let mut is_definition = false;
        for field in fields {
            match field? {
                (1, Value::Bytes(numbers)) => {
                    range = packed(numbers).collect::<Result<_, _>>()?;
                }
                (1, value) => range.push(value.number()?),
                (2, value) => symbol = value.text()?,
                (3, value) => is_definition = value.number()? & 1 != 0,
                // A number that is 0 is left out of a message.
                (at @ (8 | 9), value) => {
                    let mut numbers = [0; 4];
                    for field in value.message()? {
                        let (field, value) = field?;
                        let slot = usize::try_from(field).ok().and_then(|n| n.checked_sub(1));
                        if let Some(number) = slot.and_then(|slot| numbers.get_mut(slot)) {
                            *number = value.number()?;
                        }
                    }
                    let [line, start, end, last] = numbers;
                    typed = Some(match at {
                        8 => [line, start, line, end],
                        _ => [line, start, end, last],
                    });
                }
                _ => {}
            }
        }
        let [line, start, end_line, end] = match (typed, range.as_slice()) {
            (Some(range), _) => range,
            (None, &[line, start, end]) => [line, start, line, end],
            (None, &[line, start, end_line, end]) => [line, start, end_line, end],
            _ => return Err(Malformed),
        };
        let is_name = !symbol.is_empty() && line == end_line && start != end;
        Ok(is_name.then_some(Self {
            line,
            start,
            end,
            symbol,
            is_definition,
        }))
    }
}

/// What a document counts as one character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    fn of(document: &[u8]) -> Result<Self, Malformed> {
        let mut encoding = Self::Utf16;
        for field in Fields(document) {
            if let (6, value) = field? {
                encoding = match value.number()? {
                    1 => Self::Utf8,
                    3 => Self::Utf32,
                    // Not said: the indexers that leave it out are written in
                    // languages whose strings are UTF-16.
                    _ => Self::Utf16,
                };
            }
        }
        Ok(encoding)
    }

    /// Where in `line` its character `at` starts.
    fn byte_offset(self, line: &str, at: u32) -> Option<usize> {
        let at = at as usize;
        if self == Self::Utf8 || line.is_ascii() {
            return line.is_char_boundary(at).then_some(at);
        }
        let mut count = 0;
        for (offset, c) in line.char_indices() {
            if count >= at {
                return (count == at).then_some(offset);
            }
            count += if self == Self::Utf16 {
                c.len_utf16()
            } else {
                1
            };
        }
        (count == at).then_some(line.len())
    }
}

/// The text from `start` to `end`, unless a word goes on behind one of them
/// or a space is next to it.
fn whole_word(line: &str, start: usize, end: usize) -> Option<&str> {
    let text = line.get(start..end)?;
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let goes_on =
        |a: Option<char>, b: Option<char>| a.is_some_and(is_word) && b.is_some_and(is_word);
    let (first, last) = (text.chars().next()?, text.chars().next_back()?);
    let is_whole = !goes_on(line[..start].chars().next_back(), Some(first))
        && !goes_on(Some(last), line[end..].chars().next())
        && !first.is_whitespace()
        && !last.is_whitespace();
    is_whole.then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::test_index::{bytes, index, TestDocument, UTF16, UTF32, UTF8};

    /// The texts and places of the names `document` has in `source`.
    fn names(document: TestDocument, source: &str) -> Option<Vec<(u32, u32, String)>> {
        let index = index("file:///repo", vec![document]);
        let document = Fields(&index)
            .filter_map(Result::ok)
            .find(|(field, _)| *field == 2)
            .unwrap();
        let Value::Bytes(document) = document.1 else {
            panic!("no document")
        };
        assert_eq!(path(document), Ok("a.ts"));
        let found = occurrences(document, source).unwrap()?;
        Some(
            found
                .iter()
                .map(|o| (o.line, o.start, o.text.to_string()))
                .collect(),
        )
    }

    fn name(line: u32, start: u32, text: &str) -> (u32, u32, String) {
        (line, start, text.to_string())
    }

    #[test]
    fn names_are_read_from_the_file_in_their_order() {
        let document = TestDocument::new("a.ts")
            .occurrence([1, 2, 5], "s m p v run().", false)
            .typed_occurrence([0, 0, 3], "s m p v let.")
            // The file itself, and a range without a symbol.
            .occurrence([0, 0, 0], "s m p v `a.ts`/", true)
            .occurrence([0, 1, 2], "", false);
        assert_eq!(
            names(document, "let x\n  run()\n"),
            Some(vec![name(0, 0, "let"), name(1, 2, "run")])
        );
    }

    #[test]
    fn a_column_counts_what_the_document_says() {
        // 'é' has two bytes, one UTF-16 unit; '🦀' four bytes, two units.
        let source = "é🦀 run()";
        for (encoding, start) in [(UTF8, 7), (UTF16, 4), (UTF32, 3), (0, 4)] {
            let document = TestDocument::new("a.ts").encoding(encoding).occurrence(
                [0, start, start + 3],
                "s m p v run().",
                false,
            );
            assert_eq!(names(document, source), Some(vec![name(0, 7, "run")]));
        }
        // Between the two units of the crab.
        let document = TestDocument::new("a.ts").encoding(UTF16).occurrence(
            [0, 2, 7],
            "s m p v run().",
            false,
        );
        assert_eq!(names(document, source), None);
    }

    #[test]
    fn a_file_that_changed_has_no_names() {
        let document = || TestDocument::new("a.ts").occurrence([1, 2, 5], "s m p v run().", false);
        for changed in [
            "let x\n  rerun()\n", // the range ends inside a word
            "let x\n\n  run()\n",
            "let x\n run()\n",
            "let x\n",
            "",
        ] {
            assert_eq!(names(document(), changed), None, "{changed:?}");
        }
    }

    #[test]
    fn a_range_that_is_none_makes_the_index_malformed() {
        for range in [&[1][..], &[1, 2], &[1, 2, 3, 4, 5]] {
            let occurrence = [bytes(1, range), bytes(2, b"s m p v run().")].concat();
            let document = [bytes(1, b"a.ts"), bytes(2, &occurrence)].concat();
            assert_eq!(occurrences(&document, "x"), Err(Malformed), "{range:?}");
        }
        assert_eq!(path(&bytes(2, b"")), Err(Malformed));
        assert_eq!(path(&bytes(1, &[0xff])), Err(Malformed));
    }
}
