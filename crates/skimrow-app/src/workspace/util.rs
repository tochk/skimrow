//! Small pure helpers: connection-config mapping, number and time display.
//! SQL text handling is in `skimrow-sql` (re-exported here).

use gpui_component::table::ColumnSort;
use skimrow_config::{ConnectionEntry, SshAuthKind};
use skimrow_db::{ConnSetup, ConnectionConfig, RelationKind, SshAuth, SshConfig, SslMode};
pub(crate) use skimrow_sql::{
    command_tag, counts_rows, error_span, format_sql, map_offset, oneline, reverse_order,
    run_range, statements,
};

/// Wrap a query so it is ordered by one of its result columns (see
/// `skimrow_sql::ordered_by`). `Default` clears the sort (returns the base
/// query unchanged).
pub(crate) fn order_by_sql(base: &str, col: &str, sort: ColumnSort) -> String {
    match sort {
        ColumnSort::Default => base.to_string(),
        ColumnSort::Ascending => skimrow_sql::ordered_by(base, col, false),
        ColumnSort::Descending => skimrow_sql::ordered_by(base, col, true),
    }
}

/// `n` with thousands separators (`10000000` → `10,000,000`).
pub(crate) fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() * 4 / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// A statement's run time for its message: `12 ms`, `3.40 s`.
pub(crate) fn took(d: std::time::Duration) -> String {
    match d.as_millis() {
        0 => "<1 ms".into(),
        ms if ms < 1000 => format!("{ms} ms"),
        _ => format!("{:.2} s", d.as_secs_f64()),
    }
}

pub(crate) fn ssl_from_str(s: &str) -> SslMode {
    match s.trim() {
        "disable" => SslMode::Disable,
        "require" => SslMode::Require,
        "verify-ca" => SslMode::VerifyCa,
        "verify-full" => SslMode::VerifyFull,
        _ => SslMode::Prefer,
    }
}

/// The config for a saved connection, with its pool setup. Fails on a bad
/// parameter line (settings.json is hand-editable), naming the connection.
pub(crate) fn entry_to_config(
    entry: &ConnectionEntry,
    password: Option<String>,
    ssh_secret: Option<String>,
) -> Result<ConnectionConfig, String> {
    let mut cfg = entry_config(entry, password, ssh_secret);
    cfg.setup = ConnSetup::parse(&entry.params.join("\n"), &entry.init_sql)
        .map_err(|e| format!("{}: parameters, {e}", entry.name))?;
    Ok(cfg)
}

/// The config for a saved connection, without its pool setup. `ssh_secret` is
/// its SSH password or key passphrase.
pub(crate) fn entry_config(
    entry: &ConnectionEntry,
    password: Option<String>,
    ssh_secret: Option<String>,
) -> ConnectionConfig {
    let mut cfg = ConnectionConfig::new(
        entry.name.clone(),
        entry.host.clone(),
        entry.dbname.clone(),
        entry.user.clone(),
    );
    cfg.port = entry.port;
    cfg.ssl_mode = ssl_from_str(&entry.ssl_mode);
    cfg.password = password;
    cfg.ssh = entry.ssh.as_ref().map(|ssh| SshConfig {
        host: ssh.host.clone(),
        port: ssh.port,
        user: ssh.user.clone(),
        auth: match ssh.auth {
            SshAuthKind::Key => SshAuth::Key(ssh.key_file.trim().into()),
            SshAuthKind::Password => SshAuth::Password,
            SshAuthKind::Agent => SshAuth::Agent,
        },
        secret: ssh_secret,
        known_hosts: skimrow_config::known_hosts_files(),
    });
    cfg
}

/// OS window title: the active connection name plus the app name, or just the
/// app name when not connected. This is what the taskbar / alt-tab show, so it
/// has to carry the connection even though our custom title bar draws it inside
/// the client area (which the OS cannot see).
pub(crate) fn window_title(conn_name: Option<&str>) -> String {
    match conn_name {
        Some(n) if !n.trim().is_empty() => format!("{} — skimrow", n.trim()),
        _ => "skimrow".into(),
    }
}

pub(crate) fn rel_icon(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Table => "icons/table.svg",
        RelationKind::View | RelationKind::MaterializedView => "icons/eye.svg",
        RelationKind::ForeignTable => "icons/database.svg",
        RelationKind::Other => "icons/table.svg",
    }
}

/// How long a wait goes unlabelled: its loader is a bare spinner until then.
pub(crate) const LABEL_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// A slow wait's loader label — `"Running query · 12s"` — once
/// `LABEL_AFTER` has passed; `None` before.
pub(crate) fn wait_label(what: &str, elapsed: std::time::Duration) -> Option<String> {
    (elapsed >= LABEL_AFTER).then(|| format!("{what} · {}s", elapsed.as_secs()))
}

/// The values Settings' connect-timeout stepper walks through (seconds;
/// 0 = no limit).
pub(crate) const CONNECT_TIMEOUT_STEPS: &[u64] = &[0, 5, 10, 15, 30, 60, 120, 300, 600];

/// The stepper's neighbours of `secs` (which a hand-edited settings.json may
/// have put between steps): the step below and the step above, if any.
pub(crate) fn timeout_steps(secs: u64) -> (Option<u64>, Option<u64>) {
    steps_around(CONNECT_TIMEOUT_STEPS, secs)
}

/// The values Settings' largest-file stepper walks through (MB).
pub(crate) const FILE_SIZE_STEPS: &[u64] = &[1, 2, 4, 8, 16, 32, 64, 128, 256, 512];

/// `timeout_steps` for the largest-file stepper.
pub(crate) fn file_size_steps(mb: u64) -> (Option<u64>, Option<u64>) {
    steps_around(FILE_SIZE_STEPS, mb)
}

/// The values Settings' row-cap stepper walks through (rows a query run from
/// an editor loads; 0 = all of them).
pub(crate) const RESULT_ROWS_STEPS: &[u64] =
    &[0, 1_000, 5_000, 10_000, 50_000, 100_000, 500_000, 1_000_000];

/// `timeout_steps` for the row-cap stepper.
pub(crate) fn result_rows_steps(rows: u64) -> (Option<u64>, Option<u64>) {
    steps_around(RESULT_ROWS_STEPS, rows)
}

/// The step below `value` and the step above it in `steps` (sorted), if any.
fn steps_around(steps: &[u64], value: u64) -> (Option<u64>, Option<u64>) {
    let less = steps.iter().rev().find(|&&s| s < value).copied();
    let more = steps.iter().find(|&&s| s > value).copied();
    (less, more)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skimrow_db::SslMode;

    #[test]
    fn took_reads_like_a_duration() {
        use std::time::Duration;
        assert_eq!(took(Duration::from_micros(300)), "<1 ms");
        assert_eq!(took(Duration::from_millis(42)), "42 ms");
        assert_eq!(took(Duration::from_millis(3400)), "3.40 s");
    }

    #[test]
    fn wait_label_appears_after_five_seconds() {
        use std::time::Duration;
        assert_eq!(
            wait_label("Running query", Duration::from_millis(4999)),
            None
        );
        assert_eq!(
            wait_label("Running query", Duration::from_millis(5000)).as_deref(),
            Some("Running query · 5s")
        );
        assert_eq!(
            wait_label("Connecting to prod", Duration::from_secs(72)).as_deref(),
            Some("Connecting to prod · 72s")
        );
    }

    #[test]
    fn timeout_stepper_walks_the_steps() {
        assert_eq!(timeout_steps(0), (None, Some(5)));
        assert_eq!(timeout_steps(30), (Some(15), Some(60)));
        assert_eq!(timeout_steps(600), (Some(300), None));
        // Hand-edited between two steps: its neighbours.
        assert_eq!(timeout_steps(45), (Some(30), Some(60)));
        assert_eq!(file_size_steps(8), (Some(4), Some(16)));
        assert_eq!(file_size_steps(1), (None, Some(2)));
        assert_eq!(file_size_steps(512), (Some(256), None));
        assert_eq!(file_size_steps(10), (Some(8), Some(16)));
    }

    #[test]
    fn order_by_maps_the_grid_sort() {
        assert_eq!(
            order_by_sql("SELECT 1;", "x", ColumnSort::Default),
            "SELECT 1;"
        );
        assert!(order_by_sql("SELECT 1", "x", ColumnSort::Descending).ends_with("\"x\" DESC"));
    }

    #[test]
    fn groups_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(9999501), "9,999,501");
        assert_eq!(grouped(10000000), "10,000,000");
    }

    #[test]
    fn window_title_reflects_connection() {
        assert_eq!(window_title(Some("Local dev")), "Local dev — skimrow");
        assert_eq!(window_title(None), "skimrow");
        assert_eq!(window_title(Some("   ")), "skimrow");
        assert_eq!(window_title(Some(" prod ")), "prod — skimrow");
    }

    #[test]
    fn ssl_parsing() {
        assert_eq!(ssl_from_str("disable"), SslMode::Disable);
        assert_eq!(ssl_from_str("verify-full"), SslMode::VerifyFull);
        assert_eq!(ssl_from_str("whatever"), SslMode::Prefer);
    }
}
