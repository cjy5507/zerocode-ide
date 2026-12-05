pub mod classification;
#[cfg(feature = "memory-embed")]
pub mod embed_fastembed;
pub mod model_tag;
pub mod paths;
pub mod recall;
pub mod recall_seat;
pub mod rerank;
pub mod store;
pub mod user_preferences;

pub use classification::{
    MemoryClassification, MemoryKind, MemoryScope, MemorySource, classify_memory_body,
    memory_body_has_classification_metadata, with_memory_scope_metadata,
};
pub use model_tag::MemoryModelTag;

pub use store::{
    write_hand_written_memory_entry, FsMemoryStore, MemoryStoreError, MemoryWriteRequest,
    WriteOutcome,
};
pub use recall::{
    load_lexical_memory_retriever, load_memory_retriever, parse_memory_index,
    render_recalled_memory_section, IndexedCorpusPage, LexicalMemoryRetriever, RecallDemand,
    RecallDemandSource,
};
