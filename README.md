# skimrow

A fast, minimal PostgreSQL desktop client in Rust, built on
[GPUI](https://www.gpui.rs/) (Zed's UI framework). Linux, Windows and macOS.

![Browsing a table](docs/screenshots/table.png)

<table>
  <tr>
    <td width="33%"><img src="docs/screenshots/query-dark.png" alt="SQL editor over its results"></td>
    <td width="33%"><img src="docs/screenshots/apply.png" alt="Reviewing staged changes"></td>
    <td width="33%"><img src="docs/screenshots/explain-dark.png" alt="EXPLAIN ANALYZE"></td>
  </tr>
</table>

## Features

- Schema tree, tabs saved per connection, passwords in the OS keychain
- A folder per connection in a Zed-style file tree: open, edit and save files, run `.sql` ones;
  changes on disk reload the tree and open files
- Connections through an SSH server (key, password or agent)
- SQL editor with highlighting and schema-aware completion; its results load up to 10,000 rows
  (configurable)
- Tables with WHERE / ORDER BY / LIMIT boxes and a pager
- Inline editing: changes are staged (with undo / redo), reviewed and applied in one transaction
- EXPLAIN, export to CSV / JSON / `INSERT`s
- Queries run side by side across tabs, each with its own Stop
- Embedded terminal, keyboard-driven everything (`F1` lists the shortcuts), light and dark themes

## Plan

- **Maybe: check SQL before it runs.** Mark syntax errors as you type with Postgres' own parser
  (`libpg_query`, via the `pg_query` crate): offline, exact, safe inside an open transaction.
  Optionally also ask the server about unknown tables / columns (a Parse that runs nothing; off
  by default, since every miss logs an ERROR on the server). Undecided: whether it's worth it,
  building `pg_query` (C + libclang) on every CI target incl. Windows ARM64, and keeping marks
  quiet while a statement is still being typed.

## Install

Download the zip for your system from the
[latest release](https://github.com/tochk/skimrow/releases/latest). Keep `sqls` next to the app:
completion needs it.

## Build

```bash
cargo run -p skimrow-app
```

Linux needs `pkg-config libx11-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
libwayland-dev libfontconfig1-dev libvulkan-dev libgl1-mesa-dev libdbus-1-dev`. Build Windows
binaries on Windows (MSVC + the Windows SDK). `make sqls` builds the completion server (needs Go).

## Develop

```bash
cargo test --workspace
# The Postgres tests need a role owning a database, e.g. (as the postgres user):
#   psql -c "CREATE ROLE skimrow LOGIN PASSWORD 'skimrow'" -c "CREATE DATABASE skimrow OWNER skimrow"
SKIMROW_TEST_HOST=127.0.0.1 SKIMROW_TEST_USER=skimrow SKIMROW_TEST_DB=skimrow SKIMROW_TEST_PASSWORD=skimrow cargo test --workspace
make fmt
make clippy
```

Notes on how the code works: [AGENTS.md](AGENTS.md) and [docs/dev](docs/dev).

## License

[Apache-2.0](LICENSE). The bundled `sqls` and the icons have their own licenses:
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
