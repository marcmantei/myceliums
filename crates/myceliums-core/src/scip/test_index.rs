//! Writes SCIP indexes for tests, in the wire format of the indexers.

/// A field that holds bytes: a string or a message.
pub(crate) fn bytes(field: u64, content: &[u8]) -> Vec<u8> {
    let mut out = varint(field << 3 | 2);
    out.extend(varint(content.len() as u64));
    out.extend(content);
    out
}

/// A field that holds a number.
pub(crate) fn number(field: u64, value: u64) -> Vec<u8> {
    [varint(field << 3), varint(value)].concat()
}

pub(crate) fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

/// How a document counts the characters of a line.
pub(crate) const UTF8: u64 = 1;
pub(crate) const UTF16: u64 = 2;
pub(crate) const UTF32: u64 = 3;

/// A document of an index: a file and the names in it.
pub(crate) struct TestDocument {
    fields: Vec<u8>,
}

impl TestDocument {
    pub fn new(path: &str) -> Self {
        Self {
            fields: bytes(1, path.as_bytes()),
        }
    }

    /// Whether `line` (from 0), `start` and `end` hold `symbol`, defined there
    /// or referred to.
    pub fn occurrence(mut self, range: [u32; 3], symbol: &str, is_definition: bool) -> Self {
        let packed = range
            .iter()
            .flat_map(|&n| varint(n.into()))
            .collect::<Vec<u8>>();
        let mut occurrence = [bytes(1, &packed), bytes(2, symbol.as_bytes())].concat();
        if is_definition {
            occurrence.extend(number(3, 1));
        }
        self.fields.extend(bytes(2, &occurrence));
        self
    }

    /// The same with the range as a message, as newer indexers write it: a
    /// number that is 0 is left out.
    pub fn typed_occurrence(mut self, range: [u32; 3], symbol: &str) -> Self {
        let fields = (1..).zip(range).filter(|(_, n)| *n != 0);
        let message: Vec<u8> = fields.flat_map(|(at, n)| number(at, n.into())).collect();
        let occurrence = [bytes(2, symbol.as_bytes()), bytes(8, &message)].concat();
        self.fields.extend(bytes(2, &occurrence));
        self
    }

    pub fn encoding(mut self, encoding: u64) -> Self {
        self.fields.extend(number(6, encoding));
        self
    }
}

/// The index of `documents` in the directory `root`.
pub(crate) fn index(root: &str, documents: Vec<TestDocument>) -> Vec<u8> {
    let tool = bytes(1, b"test-indexer");
    let metadata = [bytes(2, &tool), bytes(3, root.as_bytes())].concat();
    let documents = documents.into_iter().flat_map(|d| bytes(2, &d.fields));
    bytes(1, &metadata).into_iter().chain(documents).collect()
}
