//! Result export: CSV/JSON/SQL INSERTs/COPY via the native save dialog, TSV
//! to the clipboard.

use super::*;

/// Best-effort starting directory for the export save dialog (home, else cwd).
fn export_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Qualified `"schema"."table"` target for exported SQL: the Table tab's
/// relation, else the described edit target, else the literal `result`.
fn export_table_name(tab: &Tab) -> String {
    let q = |s: &str| s.replace('"', "\"\"");
    if let TabKind::Table { schema, table, .. } = &tab.kind {
        format!("\"{}\".\"{}\"", q(schema), q(table))
    } else if let Some(t) = &tab.edit_target {
        format!("\"{}\".\"{}\"", q(&t.schema), q(&t.table))
    } else {
        "result".to_string()
    }
}

/// A filesystem-safe default file name for an exported result.
fn export_basename(tab: &Tab) -> String {
    let raw = match &tab.kind {
        TabKind::Table { schema, table, .. } => format!("{schema}.{table}"),
        _ => tab.title.clone(),
    };
    let name: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() {
        "export".to_string()
    } else {
        name
    }
}

/// The data layer's format for the one picked in Settings.
pub(super) fn export_format(fmt: skimrow_config::ExportFormat) -> ExportFormat {
    match fmt {
        skimrow_config::ExportFormat::Csv => ExportFormat::Csv,
        skimrow_config::ExportFormat::Json => ExportFormat::Json,
        skimrow_config::ExportFormat::Inserts => ExportFormat::Inserts,
        skimrow_config::ExportFormat::Copy => ExportFormat::Copy,
    }
}

/// How a format is named in the UI.
pub(super) fn export_label(fmt: skimrow_config::ExportFormat) -> &'static str {
    match fmt {
        skimrow_config::ExportFormat::Csv => "CSV",
        skimrow_config::ExportFormat::Json => "JSON",
        skimrow_config::ExportFormat::Inserts => "SQL INSERTs",
        skimrow_config::ExportFormat::Copy => "SQL COPY (psql)",
    }
}

/// Every export format, in menu order.
pub(super) const EXPORT_FORMATS: [skimrow_config::ExportFormat; 4] = [
    skimrow_config::ExportFormat::Csv,
    skimrow_config::ExportFormat::Json,
    skimrow_config::ExportFormat::Inserts,
    skimrow_config::ExportFormat::Copy,
];

/// The result columns an SQL export writes: all of them, except the
/// table's computed (`GENERATED ALWAYS AS`) columns — the server rejects a
/// value for those, so a dump that names them can't be loaded back.
fn sql_export_columns(tab: &Tab) -> Vec<usize> {
    let generated = |i: usize| {
        tab.edit_target.as_ref().is_some_and(|t| {
            tab.edit_cols
                .get(i)
                .and_then(|c| c.as_deref())
                .is_some_and(|c| t.generated.iter().any(|g| g == c))
        })
    };
    (0..tab.headers.len()).filter(|&i| !generated(i)).collect()
}

/// `headers` / the rows as shown, cut down to the columns `keep`.
fn pick_columns(tab: &Tab, keep: &[usize]) -> (Vec<String>, Vec<Vec<CellValue>>) {
    let headers = keep.iter().map(|&i| tab.headers[i].clone()).collect();
    let rows = (0..tab.edits.rows.len())
        .map(|r| {
            keep.iter()
                .map(|&i| {
                    tab.edits
                        .rows
                        .cell(r, i)
                        .cloned()
                        .unwrap_or(CellValue::Null)
                })
                .collect()
        })
        .collect();
    (headers, rows)
}

impl Workspace {
    // ---- export ----------------------------------------------------------

    /// The toolbar's Export button: the active tab's result in the format
    /// chosen in Settings (CSV unless changed).
    pub(super) fn export_default(&mut self, cx: &mut Context<Self>) {
        self.export_active(export_format(self.settings.export_format), cx)
    }

    /// Serialize the active tab's result in `fmt` and save it via a native
    /// file dialog (no-op with a status message when the result is empty).
    pub(super) fn export_active(&mut self, fmt: ExportFormat, cx: &mut Context<Self>) {
        // Build the bytes + default name while borrowing the tab, then drop the
        // borrow before touching `self.status` / spawning.
        let prepared = self
            .active_tab(cx)
            .filter(|t| !t.headers.is_empty())
            .map(|tab| {
                let data = match fmt {
                    ExportFormat::Csv => skimrow_db::to_csv(&tab.headers, &tab.edits.rows.to_vec()),
                    ExportFormat::Json => {
                        skimrow_db::to_json(&tab.headers, &tab.edits.rows.to_vec())
                    }
                    ExportFormat::Inserts | ExportFormat::Copy => {
                        let (headers, rows) = pick_columns(tab, &sql_export_columns(tab));
                        let table = export_table_name(tab);
                        if fmt == ExportFormat::Copy {
                            skimrow_db::to_copy(&table, &headers, &rows)
                        } else {
                            skimrow_db::to_inserts(&table, &headers, &rows)
                        }
                    }
                };
                (data, export_basename(tab))
            });
        let Some((data, base)) = prepared else {
            self.status = "No result to export".into();
            cx.notify();
            return;
        };
        let suggested = format!("{base}.{}", fmt.extension());
        let dir = export_dir();
        let save = cx.prompt_for_new_path(&dir, Some(&suggested));
        let background = cx.background_executor().clone();
        let fut = async move {
            let path = match save.await {
                Ok(Ok(Some(p))) => p,
                _ => return None, // cancelled or dialog unavailable
            };
            // Off the UI thread: the file may be on a slow (network) drive.
            let written = {
                let path = path.clone();
                background
                    .spawn(async move { std::fs::write(&path, data) })
                    .await
            };
            Some(match written {
                Ok(()) => format!("Exported to {}", path.display()),
                Err(e) => format!("Export failed: {e}"),
            })
        };
        self.spawn_db(cx, fut, |this, status, _cx| {
            if let Some(s) = status {
                this.status = s;
            }
        });
    }

    /// Copy the active tab's result to the clipboard as TSV (spreadsheet paste).
    pub(super) fn copy_active_tsv(&mut self, cx: &mut Context<Self>) {
        let payload = self
            .active_tab(cx)
            .filter(|t| !t.headers.is_empty())
            .map(|t| {
                let rows = t.edits.rows.to_vec();
                (skimrow_db::to_tsv(&t.headers, &rows), rows.len())
            });
        match payload {
            Some((tsv, rows)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(tsv));
                self.status = format!("Copied {rows} row(s) to clipboard");
            }
            None => self.status = "No result to copy".into(),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    /// SQL exports leave the table's computed columns out (a dump naming them
    /// can't be loaded back); CSV / JSON keep every column.
    #[gpui::test]
    fn sql_exports_skip_generated_columns(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "total", "name"], 1, cx);
                editable_tab(ws, id, vec!["id", "total", "name"], cx);
                ws.with_tab(id, cx, |tab| {
                    tab.edit_target.as_mut().unwrap().generated = vec!["total".into()]
                });
                let tab = ws.tab(id, cx).unwrap();
                let keep = sql_export_columns(tab);
                assert_eq!(keep, [0, 2]);
                let (headers, rows) = pick_columns(tab, &keep);
                assert_eq!(headers, ["id", "name"]);
                assert_eq!(
                    skimrow_db::to_copy(&export_table_name(tab), &headers, &rows),
                    "COPY \"public\".\"widget\" (\"id\", \"name\") FROM stdin;\nr0c0\tr0c2\n\\.\n"
                );
            })
            .unwrap();
    }
}
