//! Integration tests for inline editing (apply + atomic rollback).
//! Gated on `SKIMROW_TEST_*` like the other integration tests.

use skimrow_db::{
    CellValue, ConnSetup, ConnectionConfig, DbHandle, EditTarget, QueryEvent, RowEdit, Session,
    SslMode,
};

fn test_config() -> Option<ConnectionConfig> {
    let host = std::env::var("SKIMROW_TEST_HOST").ok()?;
    let user = std::env::var("SKIMROW_TEST_USER").ok()?;
    let db = std::env::var("SKIMROW_TEST_DB").ok()?;
    let mut cfg = ConnectionConfig::new("test", host, db, user);
    cfg.password = std::env::var("SKIMROW_TEST_PASSWORD").ok();
    if let Ok(p) = std::env::var("SKIMROW_TEST_PORT") {
        cfg.port = p.parse().expect("SKIMROW_TEST_PORT");
    }
    cfg.ssl_mode = SslMode::Disable;
    Some(cfg)
}

async fn exec(db: &DbHandle, session: impl Into<Session>, sql: &str) {
    let mut rx = db.query(session, sql);
    while let Some(ev) = rx.recv().await {
        if let QueryEvent::Failed(e) = ev {
            panic!("setup failed for `{sql}`: {e}");
        }
    }
}

/// Fetch a single scalar (first column of first row) as text.
async fn scalar(db: &DbHandle, session: impl Into<Session>, sql: &str) -> Option<String> {
    let mut rx = db.query(session, sql);
    let mut out = None;
    while let Some(ev) = rx.recv().await {
        if let QueryEvent::Rows(rows) = ev {
            if let Some(row) = rows.first() {
                if let Some(CellValue::Text(s)) = row.first() {
                    out = Some(s.clone());
                }
            }
        }
    }
    out
}

fn text(s: &str) -> CellValue {
    CellValue::Text(s.into())
}

#[tokio::test]
async fn apply_insert_update_delete() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_edit CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_edit").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_edit.widget (id int PRIMARY KEY, name text, qty int)",
    )
    .await;

    let target = EditTarget {
        schema: "skimrow_edit".into(),
        table: "widget".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    };

    // Insert two rows.
    db.apply_edits(
        conn,
        &target,
        &[
            RowEdit::Insert {
                values: vec![
                    ("id".into(), text("1")),
                    ("name".into(), text("alpha")),
                    ("qty".into(), text("10")),
                ],
            },
            RowEdit::Insert {
                values: vec![
                    ("id".into(), text("2")),
                    ("name".into(), text("beta")),
                    ("qty".into(), CellValue::Null),
                ],
            },
        ],
    )
    .await
    .result
    .expect("insert batch");

    assert_eq!(
        scalar(&db, conn, "SELECT count(*)::text FROM skimrow_edit.widget")
            .await
            .as_deref(),
        Some("2")
    );

    // Update row 1 (note the apostrophe to exercise escaping).
    db.apply_edits(
        conn,
        &target,
        &[RowEdit::Update {
            pk: vec![("id".into(), text("1"))],
            set: vec![("name".into(), text("o'brien")), ("qty".into(), text("99"))],
        }],
    )
    .await
    .result
    .expect("update");

    assert_eq!(
        scalar(&db, conn, "SELECT name FROM skimrow_edit.widget WHERE id=1")
            .await
            .as_deref(),
        Some("o'brien")
    );
    assert_eq!(
        scalar(
            &db,
            conn,
            "SELECT qty::text FROM skimrow_edit.widget WHERE id=1"
        )
        .await
        .as_deref(),
        Some("99")
    );

    // Delete row 2.
    db.apply_edits(
        conn,
        &target,
        &[RowEdit::Delete {
            pk: vec![("id".into(), text("2"))],
        }],
    )
    .await
    .result
    .expect("delete");
    assert_eq!(
        scalar(&db, conn, "SELECT count(*)::text FROM skimrow_edit.widget")
            .await
            .as_deref(),
        Some("1")
    );

    exec(&db, conn, "DROP SCHEMA skimrow_edit CASCADE").await;
}

#[tokio::test]
async fn failed_batch_rolls_back_atomically() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_edit_tx CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_edit_tx").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_edit_tx.t (id int PRIMARY KEY, name text)",
    )
    .await;
    exec(&db, conn, "INSERT INTO skimrow_edit_tx.t VALUES (1,'orig')").await;

    let target = EditTarget {
        schema: "skimrow_edit_tx".into(),
        table: "t".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    };

    // Valid update followed by a PK-violating insert: the whole batch must roll back.
    let result = db
        .apply_edits(
            conn,
            &target,
            &[
                RowEdit::Update {
                    pk: vec![("id".into(), text("1"))],
                    set: vec![("name".into(), text("changed"))],
                },
                RowEdit::Insert {
                    values: vec![("id".into(), text("1")), ("name".into(), text("dup"))],
                },
            ],
        )
        .await;
    assert!(result.result.is_err(), "duplicate PK should fail the batch");
    assert!(!result.in_transaction);

    // The earlier update must NOT have persisted.
    assert_eq!(
        scalar(&db, conn, "SELECT name FROM skimrow_edit_tx.t WHERE id=1")
            .await
            .as_deref(),
        Some("orig"),
        "transaction must roll back atomically"
    );

    // Connection still usable after the rolled-back transaction.
    exec(&db, conn, "SELECT 1").await;

    exec(&db, conn, "DROP SCHEMA skimrow_edit_tx CASCADE").await;
}

/// What a duplicated row stages: an INSERT that leaves the key and the
/// computed column to the server — or sets nothing at all (`DEFAULT VALUES`).
#[tokio::test]
async fn inserts_leave_generated_columns_to_the_server() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_edit_dup CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_edit_dup").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_edit_dup.t (\
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
            qty int DEFAULT 1, \
            twice int GENERATED ALWAYS AS (qty * 2) STORED)",
    )
    .await;
    let d = db
        .describe(conn, "SELECT * FROM skimrow_edit_dup.t")
        .await
        .expect("describe ok")
        .and_then(|d| d.source)
        .expect("editable");

    db.apply_edits(
        conn,
        &d.target,
        &[
            RowEdit::Insert {
                values: vec![("qty".into(), text("5"))],
            },
            RowEdit::Insert { values: vec![] },
        ],
    )
    .await
    .result
    .expect("apply");
    assert_eq!(
        scalar(
            &db,
            conn,
            "SELECT string_agg(id || ':' || qty || ':' || twice, ' ' ORDER BY id) \
             FROM skimrow_edit_dup.t"
        )
        .await
        .as_deref(),
        Some("1:5:10 2:1:2")
    );

    exec(&db, conn, "DROP SCHEMA skimrow_edit_dup CASCADE").await;
}

/// A tab whose session has a transaction open (`BEGIN` run from its editor):
/// Apply joins that transaction as a savepoint instead of committing it — a
/// `BEGIN … COMMIT` there would commit the user's own uncommitted work too —
/// and a failed Apply undoes only itself, leaving the user's work in place.
#[tokio::test]
async fn apply_inside_an_open_transaction_leaves_it_to_the_user() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");
    let tab = Session::new(conn, 7);

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_edit_open CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_edit_open").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_edit_open.t (id int PRIMARY KEY, name text)",
    )
    .await;
    exec(
        &db,
        conn,
        "INSERT INTO skimrow_edit_open.t VALUES (1, 'orig')",
    )
    .await;
    let target = EditTarget {
        schema: "skimrow_edit_open".into(),
        table: "t".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    };
    let count = "SELECT count(*)::text FROM skimrow_edit_open.t";

    exec(&db, tab, "BEGIN").await;
    exec(
        &db,
        tab,
        "INSERT INTO skimrow_edit_open.t VALUES (2, 'user')",
    )
    .await;
    let out = db
        .apply_edits(
            tab,
            &target,
            &[RowEdit::Update {
                pk: vec![("id".into(), text("1"))],
                set: vec![("name".into(), text("edited"))],
            }],
        )
        .await;
    out.result.expect("apply in the transaction");
    assert!(out.in_transaction);
    // Nothing is committed: other sessions still see the table as it was.
    assert_eq!(scalar(&db, conn, count).await.as_deref(), Some("1"));
    assert_eq!(
        scalar(
            &db,
            conn,
            "SELECT name FROM skimrow_edit_open.t WHERE id = 1"
        )
        .await
        .as_deref(),
        Some("orig")
    );

    // A failing Apply undoes itself only: the transaction isn't aborted and
    // keeps the user's insert and the first Apply.
    let failed = db
        .apply_edits(
            tab,
            &target,
            &[RowEdit::Insert {
                values: vec![("id".into(), text("2")), ("name".into(), text("dup"))],
            }],
        )
        .await;
    assert!(failed.result.is_err(), "duplicate key");
    assert!(failed.in_transaction);
    assert_eq!(scalar(&db, tab, count).await.as_deref(), Some("2"));

    exec(&db, tab, "COMMIT").await;
    assert_eq!(
        scalar(
            &db,
            conn,
            "SELECT string_agg(id || ':' || name, ' ' ORDER BY id) FROM skimrow_edit_open.t"
        )
        .await
        .as_deref(),
        Some("1:edited 2:user")
    );

    exec(&db, conn, "DROP SCHEMA skimrow_edit_open CASCADE").await;
}

/// Staged edits address a row by its key as loaded: a changed key and another
/// cell of the same row go out as one UPDATE, so both land.
#[tokio::test]
async fn a_changed_key_and_another_cell_both_land() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_edit_key CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_edit_key").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_edit_key.t (id int PRIMARY KEY, name text)",
    )
    .await;
    exec(
        &db,
        conn,
        "INSERT INTO skimrow_edit_key.t VALUES (1, 'a'), (2, 'b')",
    )
    .await;
    let target = EditTarget {
        schema: "skimrow_edit_key".into(),
        table: "t".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    };
    let key = |id: &str| vec![("id".to_string(), text(id))];
    db.apply_edits(
        conn,
        &target,
        &[
            RowEdit::Update {
                pk: key("1"),
                set: vec![("id".into(), text("100"))],
            },
            RowEdit::Update {
                pk: key("1"),
                set: vec![("name".into(), text("renamed"))],
            },
            // Edited, then deleted: deleted.
            RowEdit::Update {
                pk: key("2"),
                set: vec![("id".into(), text("200"))],
            },
            RowEdit::Delete { pk: key("2") },
        ],
    )
    .await
    .result
    .expect("apply");
    assert_eq!(
        scalar(
            &db,
            conn,
            "SELECT string_agg(id || ':' || name, ' ' ORDER BY id) FROM skimrow_edit_key.t"
        )
        .await
        .as_deref(),
        Some("100:renamed")
    );

    exec(&db, conn, "DROP SCHEMA skimrow_edit_key CASCADE").await;
}

/// A connection's setup may turn `standard_conforming_strings` off, where a
/// backslash in a plain `'…'` literal escapes: values must still arrive as
/// they were typed (and one ending in a backslash must not break the batch).
#[tokio::test]
async fn backslashes_survive_standard_conforming_strings_off() {
    let Some(mut cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    cfg.setup = ConnSetup::parse("standard_conforming_strings=off", "").expect("setup");
    let db = DbHandle::spawn();
    let conn = db.connect(cfg).await.expect("connect");
    assert_eq!(
        scalar(&db, conn, "SHOW standard_conforming_strings")
            .await
            .as_deref(),
        Some("off")
    );

    exec(&db, conn, "DROP SCHEMA IF EXISTS skimrow_edit_bs CASCADE").await;
    exec(&db, conn, "CREATE SCHEMA skimrow_edit_bs").await;
    exec(
        &db,
        conn,
        "CREATE TABLE skimrow_edit_bs.t (id int PRIMARY KEY, v text)",
    )
    .await;
    let target = EditTarget {
        schema: "skimrow_edit_bs".into(),
        table: "t".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    };
    let values = [r"ends in \", r"C:\it's\n", "plain 'quoted'"];
    let inserts: Vec<RowEdit> = values
        .iter()
        .enumerate()
        .map(|(i, v)| RowEdit::Insert {
            values: vec![("id".into(), text(&i.to_string())), ("v".into(), text(v))],
        })
        .collect();
    db.apply_edits(conn, &target, &inserts)
        .await
        .result
        .expect("apply");
    for (i, v) in values.iter().enumerate() {
        let got = scalar(
            &db,
            conn,
            &format!("SELECT v FROM skimrow_edit_bs.t WHERE id = {i}"),
        )
        .await;
        assert_eq!(got.as_deref(), Some(*v));
    }

    exec(&db, conn, "DROP SCHEMA skimrow_edit_bs CASCADE").await;
}
