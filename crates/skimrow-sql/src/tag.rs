//! What a statement is: its command tag, roughly as Postgres names it.

use crate::skip_comments;

/// What a statement is, for its line under the editor: its leading keyword
/// (`UPDATE`), and for a schema change the kind of object too (`CREATE
/// TABLE`, `DROP INDEX`) — roughly Postgres' command tag, which the driver
/// doesn't pass on. Empty when it starts with no keyword.
pub fn command_tag(stmt: &str) -> String {
    let mut words = Vec::new();
    let mut rest = skip_comments(stmt);
    while words.len() < 8 {
        rest = skip_comments(rest);
        let end = rest
            .find(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
            .unwrap_or(rest.len());
        if end == 0 {
            break;
        }
        words.push(rest[..end].to_ascii_uppercase());
        rest = &rest[end..];
    }
    let mut words = words.into_iter();
    let Some(mut tag) = words.next() else {
        return String::new();
    };
    if matches!(tag.as_str(), "CREATE" | "ALTER" | "DROP") {
        const MODIFIERS: &[&str] = &[
            "OR",
            "REPLACE",
            "UNIQUE",
            "TEMP",
            "TEMPORARY",
            "UNLOGGED",
            "GLOBAL",
            "LOCAL",
            "TRUSTED",
            "PROCEDURAL",
            "RECURSIVE",
        ];
        let mut words = words.skip_while(|w| MODIFIERS.contains(&w.as_str()));
        if let Some(object) = words.next() {
            let second: &[&str] = match object.as_str() {
                "MATERIALIZED" => &["VIEW"],
                "FOREIGN" => &["TABLE", "DATA"],
                "EVENT" => &["TRIGGER"],
                "TEXT" => &["SEARCH"],
                "ACCESS" => &["METHOD"],
                "USER" => &["MAPPING"],
                "OPERATOR" => &["CLASS", "FAMILY"],
                _ => &[],
            };
            tag = format!("{tag} {object}");
            if let Some(next) = words.next().filter(|w| second.contains(&w.as_str())) {
                tag = format!("{tag} {next}");
            }
        }
    }
    tag
}

/// Whether a statement tagged `tag` (`command_tag`) reports how many rows
/// it changed — the ones Postgres gives a row count in their command tag.
pub fn counts_rows(tag: &str) -> bool {
    matches!(
        tag.split(' ').next().unwrap_or(""),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "SELECT" | "WITH" | "FETCH" | "MOVE"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_tags_name_the_statement() {
        assert_eq!(command_tag("  update t set a = 1"), "UPDATE");
        assert_eq!(
            command_tag("-- why\n/* x */ insert into t values (1)"),
            "INSERT"
        );
        assert_eq!(command_tag("create table t (a int)"), "CREATE TABLE");
        assert_eq!(
            command_tag("CREATE OR REPLACE FUNCTION f() …"),
            "CREATE FUNCTION"
        );
        assert_eq!(
            command_tag("create unique index i on t (a)"),
            "CREATE INDEX"
        );
        assert_eq!(command_tag("drop table if exists t"), "DROP TABLE");
        assert_eq!(
            command_tag("create materialized view v as select 1"),
            "CREATE MATERIALIZED VIEW"
        );
        assert_eq!(
            command_tag("create user mapping for x"),
            "CREATE USER MAPPING"
        );
        assert_eq!(command_tag("create user bob"), "CREATE USER");
        assert_eq!(command_tag("begin"), "BEGIN");
        assert_eq!(command_tag("(select 1)"), "");
        assert!(counts_rows("UPDATE") && counts_rows("DELETE") && counts_rows("WITH"));
        assert!(!counts_rows("CREATE TABLE") && !counts_rows("BEGIN"));
    }
}
