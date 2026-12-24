//! Tests for `DbHandle::describe` (column types, query editability detection)
//! and for the value checks by column type.
//! Gated on `SKIMROW_TEST_*`.

use skimrow_db::{
    ColumnType, ConnectionConfig, DbHandle, DescribedResult, EditSource, QueryEvent, SslMode,
};

fn test_config() -> Option<ConnectionConfig> {
    let host = std::env::var("SKIMROW_TEST_HOST").ok()?;
    let user = std::env::var("SKIMROW_TEST_USER").ok()?;
    let db = std::env::var("SKIMROW_TEST_DB").ok()?;
    let mut cfg = ConnectionConfig::new("test", host, db, user);
    cfg.password = std::env::var("SKIMROW_TEST_PASSWORD").ok();
    cfg.ssl_mode = SslMode::Disable;
    Some(cfg)
}

async fn exec(db: &DbHandle, conn: u64, sql: &str) {
    let mut rx = db.query(conn, sql);
    while let Some(ev) = rx.recv().await {
        if let QueryEvent::Failed(e) = ev {
            panic!("setup `{sql}` failed: {e}");
        }
    }
}

async fn describe(db: &DbHandle, conn: u64, sql: &str) -> DescribedResult {
    let d = db.describe(conn, sql).await.expect("describe ok");
    d.unwrap_or_else(|| panic!("`{sql}` returns rows"))
}

async fn editable(db: &DbHandle, conn: u64, sql: &str) -> EditSource {
    let d = describe(db, conn, sql).await;
    d.source.unwrap_or_else(|| panic!("`{sql}` is editable"))
}

/// The column types of a result that can't be edited.
async fn read_only(db: &DbHandle, conn: u64, sql: &str) -> Vec<ColumnType> {
    let d = describe(db, conn, sql).await;
    assert!(d.source.is_none(), "`{sql}` is read-only");
    d.types
}

#[tokio::test]
async fn describe_editability() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_desc CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_desc").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_desc.widget (id int PRIMARY KEY, name text, qty int)",
    )
    .await;
    exec(&db, conn, "CREATE TABLE skimrow_desc.nopk (a int, b text)").await;

    // Single table, PK present and aliased columns map to real names.
    let d = editable(
        &db,
        conn,
        "SELECT id, name AS label FROM skimrow_desc.widget WHERE qty > 0",
    )
    .await;
    assert_eq!(d.target.table, "widget");
    assert_eq!(d.target.pk_columns, vec!["id".to_string()]);
    assert_eq!(d.columns[0].as_deref(), Some("id")); // result col 0 -> real "id"
    assert_eq!(d.columns[1].as_deref(), Some("name")); // alias maps to real name

    // Read-only results still say what their columns are.
    use ColumnType::*;
    let other = [
        // No source table.
        ("SELECT 1 AS x, true AS y", vec![Int4, Bool]),
        // Aggregate / computed: not a plain table column.
        ("SELECT count(*) FROM skimrow_desc.widget", vec![Int8]),
        // Table without a primary key.
        ("SELECT a, b FROM skimrow_desc.nopk", vec![Int4, Other]),
        // PK not selected: rows can't be addressed.
        ("SELECT name FROM skimrow_desc.widget", vec![Other]),
        // Two tables.
        (
            "SELECT w.id, n.b, w.id = n.a AS same \
             FROM skimrow_desc.widget w JOIN skimrow_desc.nopk n ON n.a = w.id",
            vec![Int4, Other, Bool],
        ),
    ];
    for (sql, types) in other {
        assert_eq!(read_only(&db, conn, sql).await, types, "{sql}");
    }
    exec(
        &db,
        conn,
        "CREATE VIEW skimrow_desc.v AS SELECT id, qty > 0 AS stocked FROM skimrow_desc.widget",
    )
    .await;
    assert_eq!(
        read_only(&db, conn, "SELECT * FROM skimrow_desc.v").await,
        [Int4, Bool]
    );

    // Nothing to describe: no rows, or not one statement.
    for sql in ["DELETE FROM skimrow_desc.widget", "SELECT 1; SELECT 2"] {
        assert!(db.describe(conn, sql).await.unwrap().is_none(), "{sql}");
    }

    // Every type the grid tells apart; a domain counts as its base type.
    exec(
        &db,
        conn,
        "CREATE DOMAIN skimrow_desc.flag AS bool; \
         CREATE DOMAIN skimrow_desc.age AS smallint CHECK (VALUE >= 0); \
         CREATE TABLE skimrow_desc.typed (id bigint PRIMARY KEY, b bool, i2 smallint, i4 int, \
            f4 real, f8 float8, n numeric(10, 2), t text, d date, \
            flag skimrow_desc.flag, age skimrow_desc.age)",
    )
    .await;
    let d = describe(&db, conn, "SELECT * FROM skimrow_desc.typed").await;
    assert!(d.source.is_some());
    assert_eq!(
        d.types,
        [Int8, Bool, Int2, Int4, Float4, Float8, Numeric, Other, Other, Bool, Int2]
    );

    // What the server fills in itself: defaults (incl. serial, identity, a
    // domain's default and generated columns), computed columns, always-identity.
    exec(
        &db,
        conn,
        "CREATE DOMAIN skimrow_desc.stamp AS text DEFAULT 'now'",
    )
    .await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_desc.auto (\
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
            n serial, \
            k int GENERATED BY DEFAULT AS IDENTITY, \
            status text DEFAULT 'new', \
            st skimrow_desc.stamp, \
            qty int, \
            twice int GENERATED ALWAYS AS (qty * 2) STORED)",
    )
    .await;
    let d = editable(&db, conn, "SELECT * FROM skimrow_desc.auto").await;
    fn names(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }
    assert_eq!(
        names(&d.target.defaulted),
        ["id", "n", "k", "status", "st", "twice"]
    );
    assert_eq!(names(&d.target.generated), ["twice"]);
    assert_eq!(names(&d.target.identity_always), ["id"]);
    assert!(d.target.has_default("id") && !d.target.has_default("qty"));
    assert!(!d.target.writable("id") && !d.target.writable("twice"));
    assert!(d.target.writable("k") && d.target.writable("qty"));

    exec(&db, conn, "DROP SCHEMA skimrow_desc CASCADE").await;
}

/// Whether the server reads `text` as a `ty`.
async fn server_takes(db: &DbHandle, conn: u64, text: &str, ty: &str) -> bool {
    let mut rx = db.query(conn, format!("SELECT '{text}'::{ty}"));
    let mut ok = true;
    while let Some(ev) = rx.recv().await {
        ok &= !matches!(ev, QueryEvent::Failed(_));
    }
    ok
}

/// A value the server takes is never refused before it gets there, and a
/// boolean reads the same.
#[tokio::test]
async fn value_checks_are_no_stricter_than_the_server() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");
    let texts = [
        "",
        " ",
        "0",
        "-0",
        "+7",
        " 42 ",
        "\t42\n",
        "\u{b}42\u{c}",
        "007",
        "- 5",
        "--5",
        "5-",
        "32767",
        "32768",
        "-32768",
        "-32769",
        "2147483647",
        "2147483648",
        "-2147483648",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "1_000",
        "_1",
        "1_",
        "1__0",
        "-1_0",
        "0xFF",
        "0XfF",
        "-0x1F",
        "0x_FF",
        "0x",
        "0xG",
        "0xF_",
        "0o17",
        "0o8",
        "0b101",
        "0b2",
        "1.5",
        ".5",
        "5.",
        ".",
        "-.5e-3",
        "1e5",
        "1E+5",
        "1e",
        "e5",
        "1e5.5",
        "1_0.5_0",
        "1_0e1_0",
        "1._5",
        "0x1.8p3",
        "0x1p-3",
        "1e38",
        "1e39",
        "-1e39",
        "1e308",
        "1e309",
        "1e-50",
        "1e-400",
        "1e131000",
        "NaN",
        "nan",
        "+NaN",
        "-nan",
        "inf",
        "+inf",
        "-Inf",
        "Infinity",
        "-infinity",
        "infinit",
        "1,5",
        "abc",
        "1 2",
        "$1",
        "1f",
        "1d",
        "t",
        "T",
        "tr",
        "true",
        "truee",
        "TRUE",
        "y",
        "yes",
        "yess",
        "on",
        "o",
        "of",
        "off",
        "f",
        "false",
        "n",
        "no",
        " off ",
        "10",
    ];
    use ColumnType::*;
    for (ty, name) in [
        (Bool, "bool"),
        (Int2, "int2"),
        (Int4, "int4"),
        (Int8, "int8"),
        (Float4, "float4"),
        (Float8, "float8"),
        (Numeric, "numeric"),
    ] {
        for text in texts {
            if server_takes(&db, conn, text, name).await {
                assert!(ty.accepts(text), "{name} takes {text:?}");
            }
        }
    }
    for text in texts {
        if let Some(value) = skimrow_db::parse_bool(text) {
            let same = format!("SELECT 1 / (('{text}'::bool = {value})::int)");
            exec(&db, conn, &same).await;
        }
    }
}
