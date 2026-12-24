//! skimrow data layer for PostgreSQL: connections (pooled, optionally through
//! an SSH tunnel), query execution, schema introspection, inline-edit
//! statements and result export.
//!
//! All Postgres work happens on a dedicated Tokio runtime behind [`DbHandle`];
//! the UI communicates only through channels and never touches Tokio directly.

mod actor;
mod coltype;
mod config;
mod edit;
mod error;
mod export;
mod introspect;
mod pool;
mod query;
mod quote;
mod ssh;
mod tls;
mod types;

#[cfg(feature = "test-support")]
pub use actor::Unserved;
pub use actor::{
    ConnectPhase, ConnectPhases, Connected, DbHandle, QueryStream, Session, DEFAULT_POOL_SIZE,
};
pub use coltype::{parse_bool, ColumnType};
pub use config::{ConnSetup, ConnectionConfig, SslMode, DEFAULT_CONNECT_TIMEOUT};
pub use edit::{
    build_batch, edit_statements, ApplyOutcome, DescribedResult, EditSource, EditTarget, RowEdit,
};
pub use error::DbError;
pub use export::{to_copy, to_csv, to_inserts, to_json, to_tsv, ExportFormat};
pub use introspect::{
    ColumnInfo, ConstraintInfo, IndexInfo, RelationDetail, RelationInfo, RelationKind, SchemaInfo,
    SchemaObjects,
};
pub use ssh::{trust_host_key, HostKey, SshAuth, SshConfig};
pub use types::{CellValue, ColumnMeta, ConnId, QueryEvent, Row};
