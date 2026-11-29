//! A `COPY` export loads back through `psql -f` value for value. Gated on
//! `SKIMROW_TEST_*` like the other integration tests, and skipped when `psql`
//! isn't on PATH.

use skimrow_db::{to_copy, CellValue, ConnectionConfig, DbHandle, QueryEvent, SslMode};
use std::process::Command;

fn test_config() -> Option<ConnectionConfig> {
    let host = std::env::var("SKIMROW_TEST_HOST").ok()?;
    let user = std::env::var("SKIMROW_TEST_USER").ok()?;
    let db = std::env::var("SKIMROW_TEST_DB").ok()?;
    let mut cfg = ConnectionConfig::new("test", host, db, user);
    cfg.password = std::env::var("SKIMROW_TEST_PASSWORD").ok();
    cfg.ssl_mode = SslMode::Disable;
    Some(cfg)
}

/// Run `sql`, returning its rows (panics on failure).
async fn rows(db: &DbHandle, conn: u64, sql: &str) -> Vec<Vec<CellValue>> {
    let mut rx = db.query(conn, sql);
    let mut out = Vec::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            QueryEvent::Rows(batch) => out.extend(batch),
            QueryEvent::Failed(e) => panic!("`{sql}` failed: {e}"),
            _ => {}
        }
    }
    out
}

#[tokio::test]
async fn copy_export_loads_back_through_psql() {
    let Some(cfg) = test_config() else {
        eprintln!("skipping: SKIMROW_TEST_* not set");
        return;
    };
    if Command::new("psql").arg("--version").output().is_err() {
        eprintln!("skipping: psql not on PATH");
        return;
    }
    let db = DbHandle::spawn();
    let conn = db.connect(cfg.clone()).await.expect("connect");
    rows(&db, conn, "DROP SCHEMA IF EXISTS skimrow_copy CASCADE").await;
    rows(&db, conn, "CREATE SCHEMA skimrow_copy").await;
    rows(
        &db,
        conn,
        "CREATE TABLE skimrow_copy.t (id int PRIMARY KEY, \"we\"\"ird\" text)",
    )
    .await;

    let text = |s: &str| CellValue::Text(s.into());
    let headers = vec!["id".to_string(), "we\"ird".to_string()];
    let data = vec![
        vec![text("1"), text("\\.")],
        vec![text("2"), text("a\tb\nc\rd\\N")],
        vec![text("3"), text("")],
        vec![text("4"), CellValue::Null],
        vec![text("5"), text("o'brien ünï 🚀")],
        vec![text("6"), text("line1\r\nline2\\")],
    ];
    let file = std::env::temp_dir().join(format!("skimrow-copy-{}.sql", std::process::id()));
    std::fs::write(&file, to_copy("\"skimrow_copy\".\"t\"", &headers, &data)).unwrap();

    let mut psql = Command::new("psql");
    psql.args(["-X", "-q", "-v", "ON_ERROR_STOP=1"])
        .args(["-h", &cfg.host, "-U", &cfg.user, "-d", &cfg.dbname])
        .args(["-p", &cfg.port.to_string()])
        .arg("-f")
        .arg(&file);
    if let Some(pw) = &cfg.password {
        psql.env("PGPASSWORD", pw);
    }
    let out = psql.output().expect("run psql");
    let _ = std::fs::remove_file(&file);
    assert!(
        out.status.success(),
        "psql: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let back = rows(
        &db,
        conn,
        "SELECT id::text, \"we\"\"ird\" FROM skimrow_copy.t ORDER BY id",
    )
    .await;
    assert_eq!(back, data);
    rows(&db, conn, "DROP SCHEMA skimrow_copy CASCADE").await;
}
