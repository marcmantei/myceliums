use arrow_schema::{DataType, Field, Schema};
use std::sync::Arc;

/// Dimension of the legacy default embedding model (all-MiniLM-L6-v2).
/// Used when no embedding configuration or index metadata is available.
pub const DEFAULT_EMBEDDING_DIM: i32 = 384;

/// Version of the stored vector geometry.
///
/// Bumped to `2` when embeddings became L2-normalized (cosine geometry) and the
/// ANN index was activated (issue #29). An index written under an older version
/// stores raw (unnormalized) vectors whose L2 ordering differs from cosine, so
/// [`RepoInfo::vector_geometry_version`] lets callers detect a stale index and
/// trigger a rebuild rather than silently mixing geometries.
pub const VECTOR_GEOMETRY_VERSION: u32 = 2;

/// Version of the per-symbol classification written at index time.
///
/// `1`: symbols are classified as test or product code
/// ([`crate::SymbolMetadata::test`], #146). An index recorded under an older
/// version ([`crate::RepoInfo::classification_version`], `0` before #146) holds
/// no classification, so search would rank its test code like product code;
/// the cache check re-analyzes it instead of reusing it. Bump whenever the
/// classification rules change what an existing index would hold.
pub const SYMBOL_CLASSIFICATION_VERSION: u32 = 1;

/// Version of the call-resolution record written at index time.
///
/// `1`: every caller's unlinked call sites are recorded (#169), so graph walks
/// can name the calls they cannot follow. `2`: what control reaches without
/// a call is linked (#220). `3`: so are the handlers of routes and the
/// listeners of events. `4`: a call that only the name of a library method
/// leads to the project has no edge. `5`: Rust paths follow the module tree,
/// also into other crates. `6`: in Rust, what comes out of a `Result`, an
/// `Option`, a lock or a list has its type. An index recorded under an older version
/// ([`crate::RepoInfo::call_record_version`], `0` before #169) has no such
/// record, so its walks would look complete; the cache check re-analyzes it
/// instead of reusing it. Bump whenever the record changes what an existing
/// index would hold.
pub const CALL_RECORD_VERSION: u32 = 6;

/// L2-normalize a vector in place to unit length.
///
/// This is the function that *establishes* the geometry
/// [`VECTOR_GEOMETRY_VERSION`] versions, which is why it lives beside it: every
/// vector written to or queried against the `vector` column must pass through
/// here, or the stored geometry no longer matches the declared version.
///
/// After normalization, cosine similarity equals the dot product, and the
/// squared L2 distance between two vectors `a` and `b` is `2 - 2·cos(a, b)`.
/// That identity is what lets the LanceDB L2 metric and the brute-force cosine
/// path rank by the **same** geometry (issue #29).
///
/// A zero vector has no direction, so it is left unchanged rather than
/// producing `NaN`.
pub fn l2_normalize(vector: &mut [f32]) {
    let norm: f32 = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in vector.iter_mut() {
            *x /= norm;
        }
    }
}

/// Arrow schema for the `symbols` table, with a fixed-size vector column
/// sized to `embedding_dim`.
pub fn symbols_schema(embedding_dim: i32) -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("name", DataType::Utf8, false),
        Field::new("qualified_name", DataType::Utf8, false),
        Field::new("kind", DataType::Utf8, false),
        Field::new("file_path", DataType::Utf8, false),
        Field::new("start_line", DataType::UInt32, false),
        Field::new("end_line", DataType::UInt32, false),
        Field::new("signature", DataType::Utf8, false),
        Field::new("content", DataType::Utf8, false),
        Field::new("repo_id", DataType::Utf8, false),
        Field::new("metadata", DataType::Utf8, true),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                Arc::new(Field::new("item", DataType::Float32, true)),
                embedding_dim,
            ),
            true,
        ),
    ])
}

/// Arrow schema for the `chunks` table (#157): the vectors of a long symbol's
/// body chunks. Chunk 0, the header chunk, is the symbol's own vector on its
/// `symbols` row; these rows hold chunks 1 and up, keyed back to the symbol by
/// `symbol_uid`, with the file for deletion on re-index and the SHA-256 of
/// the chunk text for reuse.
pub fn chunks_schema(embedding_dim: i32) -> Schema {
    Schema::new(vec![
        Field::new("symbol_uid", DataType::Utf8, false),
        Field::new("file_path", DataType::Utf8, false),
        Field::new("repo_id", DataType::Utf8, false),
        Field::new("chunk_index", DataType::UInt32, false),
        Field::new("text_hash", DataType::Utf8, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                Arc::new(Field::new("item", DataType::Float32, true)),
                embedding_dim,
            ),
            true,
        ),
    ])
}

/// Key-value metadata about the index itself (e.g. which embedding model
/// built the vectors). Kept separate from symbol data so it survives
/// incremental updates and can be read without scanning symbols.
pub fn index_meta_schema() -> Schema {
    Schema::new(vec![
        Field::new("key", DataType::Utf8, false),
        Field::new("value", DataType::Utf8, false),
    ])
}

/// Arrow schema for the `files` table.
pub fn files_schema() -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("path", DataType::Utf8, false),
        Field::new("language", DataType::Utf8, false),
        Field::new("repo_id", DataType::Utf8, false),
        Field::new("num_symbols", DataType::UInt32, false),
    ])
}

/// Arrow schema for the `relationships` (edges) table.
pub fn relationships_schema() -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("source_uid", DataType::Utf8, false),
        Field::new("target_uid", DataType::Utf8, false),
        Field::new("kind", DataType::Utf8, false),
        Field::new("repo_id", DataType::Utf8, false),
        Field::new("metadata", DataType::Utf8, false),
    ])
}

/// Arrow schema for the `communities` table.
pub fn communities_schema() -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("label", DataType::Utf8, false),
        Field::new("repo_id", DataType::Utf8, false),
        Field::new("member_count", DataType::UInt32, false),
        Field::new("top_symbols", DataType::Utf8, false),
        Field::new("summary", DataType::Utf8, true),
    ])
}

/// Arrow schema for the `processes` table.
pub fn processes_schema() -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("name", DataType::Utf8, false),
        Field::new("repo_id", DataType::Utf8, false),
        Field::new("entry_point", DataType::Utf8, false),
        Field::new("step_count", DataType::UInt32, false),
        Field::new("description", DataType::Utf8, false),
    ])
}

/// Arrow schema for the `teams` table.
pub fn teams_schema() -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("name", DataType::Utf8, false),
        Field::new("owner_id", DataType::Utf8, false),
        Field::new("created_at", DataType::Utf8, false),
        Field::new("member_count", DataType::UInt32, false),
        Field::new("repo_ids", DataType::Utf8, false),
    ])
}

/// Arrow schema for the `team_members` table.
pub fn team_members_schema() -> Schema {
    Schema::new(vec![
        Field::new("uid", DataType::Utf8, false),
        Field::new("team_id", DataType::Utf8, false),
        Field::new("user_id", DataType::Utf8, false),
        Field::new("email", DataType::Utf8, false),
        Field::new("role", DataType::Utf8, false),
        Field::new("joined_at", DataType::Utf8, false),
    ])
}

/// Wraps a [`Schema`] in an [`Arc`] for sharing across LanceDB calls.
pub fn _schema_arc(schema: Schema) -> Arc<Schema> {
    Arc::new(schema)
}
