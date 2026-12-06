//! SQL text handling for skimrow, with no database and no UI: splitting a
//! submission into statements, the statement under the cursor, command tags,
//! ORDER BY wrapping and reversing, where a server error points, formatting,
//! quoting, and the cheap keyword checks the connection pool makes. The app
//! and the data layer both use it.

mod error;
mod format;
mod order;
mod quote;
mod split;
mod tag;
mod text;

pub use error::error_span;
pub use format::{format_sql, map_offset};
pub use order::{ordered_by, reverse_order};
pub use quote::{quote_ident, quote_str};
pub use split::{run_range, skip_comments, statement_range, statement_spans, statements};
pub use tag::{command_tag, counts_rows};
pub use text::{list_item_start, may_begin, may_change_session, mentions, oneline, word_start};
