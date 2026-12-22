//! Source-preserving editing core. All source positions are UTF-8 byte offsets.
#[cfg(test)]
mod cpu_time;
pub mod document;
pub mod editing;
pub mod markdown;

pub use document::{Document, EditError, HistoryLimits, Selection};
pub use markdown::{Block, BlockKind, MarkdownSnapshot, Task};

pub use editing::InlineStyle;
