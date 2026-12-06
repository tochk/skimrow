//! The sidebar's schema tree, an entity of its own (`SchemaTree`): the loaded
//! model, the widget's state, the loads (lazy, per schema / table) and the
//! keyboard moves. It tells the workspace what happened through `TreeEvent`;
//! the workspace opens the tabs its rows ask for. Plus the pure build / sync
//! functions.

use super::*;
use gpui::{Bounds, FocusHandle, Pixels};
use std::cell::Cell;
use std::rc::Rc;

/// All sidebar schema-tree state: the connection it shows, the loaded model,
/// the widget's retained items/state, expansion, filter, and lazy-load
/// bookkeeping.
pub(super) struct SchemaTree {
    db: DbHandle,
    /// The connection it shows (`None`: not connected), and its database's
    /// name (the root row).
    pub(super) conn: Option<ConnId>,
    pub(super) dbname: Option<String>,
    /// Loaded schema nodes (the model).
    pub(super) schemas: Vec<SchemaNode>,
    pub(super) state: Entity<TreeState>,
    /// Retained roots; their `Rc` expansion state is shared with the widget.
    pub(super) items: Vec<TreeItem>,
    pub(super) meta: NodeMetaMap,
    /// Source of truth for which nodes are expanded, keyed by node id.
    pub(super) expanded: HashSet<SharedString>,
    /// Last selected node id, restored across `set_items` (which wipes it).
    pub(super) sel: Option<SharedString>,
    /// Sidebar filter text (trimmed); non-empty = filter mode.
    pub(super) filter: String,
    pub(super) filter_input: Entity<InputState>,
    /// Relation id to select + scroll to once its schema's relations load.
    pub(super) pending_reveal: Option<SharedString>,
    /// In-flight lazy-load guard (schema + relation ids).
    pub(super) loads: HashSet<SharedString>,
    /// Loads that failed, by the id of the node they were for (`db` for the
    /// schema list) → why. Not retried by themselves — the node shows an
    /// error row that retries on click / Enter; Refresh retries them all.
    pub(super) failed: HashMap<SharedString, String>,
    /// The schema list is being (re)loaded.
    pub(super) schemas_loading: bool,
    /// Keyboard focus for the tree. The widget's own handle is private, so
    /// `ctrl-1` focuses this wrapper handle and our key handlers drive the
    /// selection (see `keynav.rs`). A tab stop: Tab walks filter → tree → tab.
    pub(super) focus: FocusHandle,
    /// Where the selected row was last painted — the anchor for the keyboard-
    /// opened context menu.
    pub(super) sel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// What the tree tells the workspace.
pub(super) enum TreeEvent {
    /// A line for the status bar ("3 schema(s)", a failed load).
    Status(String),
    /// The schema list is in (or failed): the first after a connect ends the
    /// connect's loader.
    SchemasLoaded { ok: bool },
}

impl gpui::EventEmitter<TreeEvent> for SchemaTree {}

impl SchemaTree {
    pub(super) fn new(db: DbHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| TreeState::new(cx));
        // Fires on every widget-side select/toggle (they all notify).
        cx.observe(&state, Self::on_state_notify).detach();

        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter tables…"));
        cx.subscribe(&filter_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let v = input.read(cx).value().trim().to_string();
                if v != this.filter {
                    this.filter = v;
                    this.sync(cx);
                }
            }
        })
        .detach();

        Self {
            db,
            conn: None,
            dbname: None,
            schemas: Vec::new(),
            state,
            items: Vec::new(),
            meta: NodeMetaMap::new(),
            expanded: HashSet::new(),
            sel: None,
            filter: String::new(),
            filter_input,
            pending_reveal: None,
            loads: HashSet::new(),
            failed: HashMap::new(),
            schemas_loading: false,
            focus: cx.focus_handle().tab_stop(true),
            sel_bounds: Rc::default(),
        }
    }

    /// Show connection `conn` (its database `dbname`) from now on — its
    /// schemas are loaded next (`load_schemas`).
    pub(super) fn connected(&mut self, conn: ConnId, dbname: String) {
        self.conn = Some(conn);
        self.dbname = Some(dbname);
    }

    /// Drop all tree state (connection switch — the old schemas are invalid).
    pub(super) fn reset(&mut self, cx: &mut Context<Self>) {
        self.conn = None;
        self.dbname = None;
        self.schemas.clear();
        self.items.clear();
        self.meta.clear();
        self.expanded.clear();
        self.sel = None;
        self.pending_reveal = None;
        self.loads.clear();
        self.failed.clear();
        self.schemas_loading = false;
        self.filter.clear();
        self.state
            .update(cx, |ts, cx| ts.set_items(Vec::<TreeItem>::new(), cx));
    }
}

pub(super) struct SchemaNode {
    pub(super) name: String,
    pub(super) relations: Option<Vec<RelNode>>,
    /// Sequences + functions, loaded alongside relations on first expand.
    pub(super) objects: Option<SchemaObjects>,
}

pub(super) struct RelNode {
    pub(super) name: String,
    pub(super) kind: RelationKind,
    /// Columns + indexes + constraints, loaded when this relation is expanded.
    pub(super) detail: Option<RelationDetail>,
}

// ---- schema tree (gpui-component Tree widget) ----------------------------
//
// The sidebar is a virtualized `gpui_component::tree` fed from `Workspace.tree.schemas`
// via `build_tree`. Expansion lives in `Workspace.tree.expanded` (node-id keyed);
// widget-driven toggles flow back through the shared `Rc<RefCell<…>>` state
// inside each retained `TreeItem` (its `Clone` shares that state) and are
// synced by `sync_expansion` from the tree-state observer.

/// Separator for tree-node ids: can't appear in SQL identifiers.
const ID_SEP: &str = "\u{1}";
/// Schema-node id prefix (`sch<SEP>name`), used to spot transient filter-expansion.
pub(super) const SCH_PREFIX: &str = "sch\u{1}";

pub(super) fn node_id(parts: &[&str]) -> SharedString {
    parts.join(ID_SEP).into()
}

/// What a tree node IS, keyed by node id — render/click/menu handlers look
/// things up here instead of parsing ids.
#[derive(Clone)]
pub(super) enum NodeMeta {
    Db,
    Schema {
        name: String,
    },
    Rel {
        schema: String,
        name: String,
        kind: RelationKind,
    },
    /// Small-caps section header (COLUMNS / INDEXES / CONSTRAINTS / …).
    Group,
    /// Column/index/constraint/sequence/function leaf: name + dim meta text.
    Leaf {
        name: String,
        meta: String,
    },
    /// "(empty)" / "(none)" filler row (disabled in the widget).
    Placeholder,
    /// "loading…" row (with a spinner) while its parent's load runs.
    Loading,
    /// Its parent's load failed: an error row that retries on click / Enter.
    Failed {
        retry: TreeLoad,
        message: String,
    },
}

/// One of the tree's lazy loads, to run again.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum TreeLoad {
    Schemas,
    Relations { schema: String },
    Detail { schema: String, table: String },
}

impl TreeLoad {
    /// The node the load fills (the key of `SchemaTree::failed`).
    pub(super) fn node(&self) -> SharedString {
        match self {
            TreeLoad::Schemas => "db".into(),
            TreeLoad::Relations { schema } => node_id(&["sch", schema]),
            TreeLoad::Detail { schema, table } => node_id(&["rel", schema, table]),
        }
    }
}

pub(super) type NodeMetaMap = HashMap<SharedString, NodeMeta>;

/// A disabled filler child. Also makes the parent a folder (`is_folder()` is
/// `children.len() > 0`) so the widget lets the user expand it before the
/// lazy load lands.
pub(super) fn placeholder_item(
    parent: &SharedString,
    label: &'static str,
    meta: &mut NodeMetaMap,
) -> TreeItem {
    let id: SharedString = format!("load{ID_SEP}{parent}").into();
    meta.insert(id.clone(), NodeMeta::Placeholder);
    TreeItem::new(id, label).disabled(true)
}

/// The child of a node whose lazy load hasn't landed: "loading…", or the
/// error row once it failed.
pub(super) fn pending_item(
    load: TreeLoad,
    failed: &HashMap<SharedString, String>,
    meta: &mut NodeMetaMap,
) -> TreeItem {
    let parent = load.node();
    match failed.get(&parent) {
        Some(message) => {
            let id: SharedString = format!("fail{ID_SEP}{parent}").into();
            meta.insert(
                id.clone(),
                NodeMeta::Failed {
                    retry: load,
                    message: message.clone(),
                },
            );
            TreeItem::new(id, "Failed to load — retry")
        }
        None => {
            let id: SharedString = format!("load{ID_SEP}{parent}").into();
            meta.insert(id.clone(), NodeMeta::Loading);
            TreeItem::new(id, "loading…").disabled(true)
        }
    }
}

pub(super) fn rel_tree_item(
    schema: &str,
    rel: &RelNode,
    expanded: &HashSet<SharedString>,
    failed: &HashMap<SharedString, String>,
    meta: &mut NodeMetaMap,
) -> TreeItem {
    let rid = node_id(&["rel", schema, &rel.name]);
    meta.insert(
        rid.clone(),
        NodeMeta::Rel {
            schema: schema.to_string(),
            name: rel.name.clone(),
            kind: rel.kind,
        },
    );
    let mut item = TreeItem::new(rid.clone(), rel.name.clone());
    // Only tables expand (columns are shown for tables only); other kinds are
    // leaves that open on click.
    if rel.kind != RelationKind::Table {
        return item;
    }
    match &rel.detail {
        None => {
            let load = TreeLoad::Detail {
                schema: schema.to_string(),
                table: rel.name.clone(),
            };
            item = item.child(pending_item(load, failed, meta));
        }
        Some(d) => {
            let group = |tag: &str, label_id: &mut NodeMetaMap| -> SharedString {
                let gid = node_id(&[tag, schema, &rel.name]);
                label_id.insert(gid.clone(), NodeMeta::Group);
                gid
            };

            let gid = group("cols", meta);
            let mut leaves = Vec::new();
            for c0 in &d.columns {
                let id = node_id(&["col", schema, &rel.name, &c0.name]);
                let mut ty = c0.type_name.clone();
                if c0.is_primary_key {
                    ty.push_str("  PK");
                } else if !c0.nullable {
                    ty.push_str("  NOT NULL");
                }
                meta.insert(
                    id.clone(),
                    NodeMeta::Leaf {
                        name: c0.name.clone(),
                        meta: ty,
                    },
                );
                leaves.push(TreeItem::new(id, c0.name.clone()));
            }
            if leaves.is_empty() {
                leaves.push(placeholder_item(&gid, "(none)", meta));
            }
            item = item.child(
                TreeItem::new(gid.clone(), "COLUMNS")
                    .children(leaves)
                    .expanded(expanded.contains(&gid)),
            );

            if !d.indexes.is_empty() {
                let gid = group("idxs", meta);
                let mut leaves = Vec::new();
                for ix in &d.indexes {
                    let id = node_id(&["idx", schema, &rel.name, &ix.name]);
                    let tag = if ix.is_primary {
                        "PRIMARY"
                    } else if ix.is_unique {
                        "UNIQUE"
                    } else {
                        ""
                    };
                    meta.insert(
                        id.clone(),
                        NodeMeta::Leaf {
                            name: ix.name.clone(),
                            meta: tag.to_string(),
                        },
                    );
                    leaves.push(TreeItem::new(id, ix.name.clone()));
                }
                item = item.child(
                    TreeItem::new(gid.clone(), "INDEXES")
                        .children(leaves)
                        .expanded(expanded.contains(&gid)),
                );
            }

            if !d.constraints.is_empty() {
                let gid = group("cons", meta);
                let mut leaves = Vec::new();
                for con in &d.constraints {
                    let id = node_id(&["con", schema, &rel.name, &con.name]);
                    let kind = match con.kind {
                        'p' => "PRIMARY KEY",
                        'f' => "FOREIGN KEY",
                        'u' => "UNIQUE",
                        'c' => "CHECK",
                        'x' => "EXCLUDE",
                        _ => "",
                    };
                    meta.insert(
                        id.clone(),
                        NodeMeta::Leaf {
                            name: con.name.clone(),
                            meta: kind.to_string(),
                        },
                    );
                    leaves.push(TreeItem::new(id, con.name.clone()));
                }
                item = item.child(
                    TreeItem::new(gid.clone(), "CONSTRAINTS")
                        .children(leaves)
                        .expanded(expanded.contains(&gid)),
                );
            }
        }
    }
    item.expanded(expanded.contains(&rid))
}

/// Build the widget's item hierarchy (db → schemas → TABLES/SEQUENCES/
/// FUNCTIONS groups → relations → leaves) from the model. Pure: expansion
/// comes from `expanded`, and a
/// non-empty `filter` keeps only matching relations, force-expanding db +
/// schemas transiently (never written back to `expanded`).
pub(super) fn build_tree(
    dbname: Option<&str>,
    tree: &[SchemaNode],
    expanded: &HashSet<SharedString>,
    failed: &HashMap<SharedString, String>,
    filter: &str,
) -> (Vec<TreeItem>, NodeMetaMap) {
    let mut meta = NodeMetaMap::new();
    let Some(dbname) = dbname else {
        return (Vec::new(), meta);
    };
    let filter = filter.trim().to_lowercase();
    let filtering = !filter.is_empty();

    let mut schema_items = Vec::new();
    for node in tree {
        let sid = node_id(&["sch", &node.name]);
        let mut kids: Vec<TreeItem> = Vec::new();
        let mut matches = 0usize;
        match &node.relations {
            None => {
                let load = TreeLoad::Relations {
                    schema: node.name.clone(),
                };
                kids.push(pending_item(load, failed, &mut meta));
            }
            Some(rels) => {
                let gid = node_id(&["tbls", &node.name]);
                meta.insert(gid.clone(), NodeMeta::Group);
                let mut rel_items = Vec::new();
                for rel in rels {
                    if filtering && !rel.name.to_lowercase().contains(&filter) {
                        continue;
                    }
                    matches += 1;
                    rel_items.push(rel_tree_item(&node.name, rel, expanded, failed, &mut meta));
                }
                if rel_items.is_empty() {
                    rel_items.push(placeholder_item(&gid, "(empty)", &mut meta));
                }
                kids.push(
                    TreeItem::new(gid.clone(), "TABLES")
                        .children(rel_items)
                        .expanded(filtering || expanded.contains(&gid)),
                );
                if !filtering {
                    if let Some(objs) = &node.objects {
                        let obj_group = |tag: &str,
                                         label: &'static str,
                                         leaf_tag: &str,
                                         names: &[String],
                                         meta: &mut NodeMetaMap|
                         -> Option<TreeItem> {
                            if names.is_empty() {
                                return None;
                            }
                            let gid = node_id(&[tag, &node.name]);
                            meta.insert(gid.clone(), NodeMeta::Group);
                            let mut leaves = Vec::new();
                            for name in names {
                                let id = node_id(&[leaf_tag, &node.name, name]);
                                meta.insert(
                                    id.clone(),
                                    NodeMeta::Leaf {
                                        name: name.clone(),
                                        meta: String::new(),
                                    },
                                );
                                leaves.push(TreeItem::new(id, name.clone()));
                            }
                            Some(
                                TreeItem::new(gid.clone(), label)
                                    .children(leaves)
                                    .expanded(expanded.contains(&gid)),
                            )
                        };
                        kids.extend(obj_group(
                            "seqs",
                            "SEQUENCES",
                            "seq",
                            &objs.sequences,
                            &mut meta,
                        ));
                        kids.extend(obj_group(
                            "funcs",
                            "FUNCTIONS",
                            "func",
                            &objs.functions,
                            &mut meta,
                        ));
                    }
                }
            }
        }
        // While filtering, drop loaded schemas without a match (unloaded ones
        // stay visible with their loading placeholder until relations arrive).
        if filtering && node.relations.is_some() && matches == 0 {
            continue;
        }
        meta.insert(
            sid.clone(),
            NodeMeta::Schema {
                name: node.name.clone(),
            },
        );
        let exp = filtering || expanded.contains(&sid);
        schema_items.push(
            TreeItem::new(sid, node.name.clone())
                .children(kids)
                .expanded(exp),
        );
    }

    let db_id = SharedString::from("db");
    if schema_items.is_empty() && failed.contains_key(&db_id) {
        schema_items.push(pending_item(TreeLoad::Schemas, failed, &mut meta));
    }
    meta.insert(db_id.clone(), NodeMeta::Db);
    let exp = filtering || expanded.contains(&db_id);
    let db = TreeItem::new(db_id, dbname.to_string())
        .children(schema_items)
        .expanded(exp);
    (vec![db], meta)
}

/// Flat visible index of `id`, mirroring the widget's own flattening
/// (`TreeState::add_entry` DFS: an item counts, its children only if it is
/// expanded). Needed because `TreeState.entries` is private.
pub(super) fn flat_index_of(items: &[TreeItem], id: &str) -> Option<usize> {
    fn walk(item: &TreeItem, id: &str, ix: &mut usize) -> Option<usize> {
        if item.id.as_ref() == id {
            return Some(*ix);
        }
        *ix += 1;
        if item.is_expanded() {
            for child in &item.children {
                if let Some(found) = walk(child, id, ix) {
                    return Some(found);
                }
            }
        }
        None
    }
    let mut ix = 0;
    for item in items {
        if let Some(found) = walk(item, id, &mut ix) {
            return Some(found);
        }
    }
    None
}

/// Mirror widget-driven expansion changes (visible in the retained items via
/// the shared `Rc` state) into `expanded`. While filtering, db/schema
/// expansion is transient (forced by the filter) and skipped. Returns whether
/// anything changed.
pub(super) fn sync_expansion(
    items: &[TreeItem],
    filtering: bool,
    expanded: &mut HashSet<SharedString>,
) -> bool {
    fn walk(
        item: &TreeItem,
        filtering: bool,
        expanded: &mut HashSet<SharedString>,
        changed: &mut bool,
    ) {
        if !item.is_folder() {
            return;
        }
        let transient =
            filtering && (item.id.as_ref() == "db" || item.id.as_ref().starts_with(SCH_PREFIX));
        if !transient {
            let is = item.is_expanded();
            if is != expanded.contains(&item.id) {
                if is {
                    expanded.insert(item.id.clone());
                } else {
                    expanded.remove(&item.id);
                }
                *changed = true;
            }
        }
        for child in &item.children {
            walk(child, filtering, expanded, changed);
        }
    }
    let mut changed = false;
    for item in items {
        walk(item, filtering, expanded, &mut changed);
    }
    changed
}

impl SchemaTree {
    /// (Re)load the schema list — after a connect, or Refresh (which also
    /// retries every load that failed). One at a time.
    pub(super) fn load_schemas(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.conn else { return };
        if self.schemas_loading {
            return;
        }
        self.schemas_loading = true;
        self.failed.clear();
        let db = self.db.clone();
        self.spawn_load(
            cx,
            async move { db.schemas(conn).await },
            move |this, result, cx| {
                // Not for a connection that has been replaced meanwhile.
                if this.conn != Some(conn) {
                    return;
                }
                this.schemas_loading = false;
                let ok = result.is_ok();
                match result {
                    Ok(schemas) => {
                        this.schemas = schemas
                            .into_iter()
                            .map(|s| SchemaNode {
                                name: s.name,
                                relations: None,
                                objects: None,
                            })
                            .collect();
                        log(format!("schemas loaded: {}", this.schemas.len()));
                        cx.emit(TreeEvent::Status(format!(
                            "{} schema(s)",
                            this.schemas.len()
                        )));
                    }
                    Err(e) => {
                        cx.emit(TreeEvent::Status(format!("Failed to load schemas: {e}")));
                        this.failed.insert("db".into(), e.to_string());
                    }
                }
                cx.emit(TreeEvent::SchemasLoaded { ok });
                // Expansion is kept across a refresh (relations of
                // still-expanded schemas re-fetch via `sync`).
                this.expanded.insert("db".into());
                this.sync(cx);
            },
        );
        cx.notify();
    }

    /// An error row's click / Enter: run its load again.
    pub(super) fn retry(&mut self, load: TreeLoad, cx: &mut Context<Self>) {
        self.failed.remove(&load.node());
        match load {
            TreeLoad::Schemas => self.load_schemas(cx),
            TreeLoad::Relations { schema } => self.load_relations(schema, cx),
            TreeLoad::Detail { schema, table } => self.load_detail(schema, table, cx),
        }
        self.sync(cx);
    }

    /// Rebuild the widget's items from the model + `expanded`, kick lazy
    /// loads for anything expanded-but-unloaded, and restore selection (or a
    /// pending reveal) across the `set_items` selection wipe. The single sink
    /// for every tree change: data arrival, filter edits, refresh, reveal.
    pub(super) fn sync(&mut self, cx: &mut Context<Self>) {
        self.ensure_loads(cx);
        let (items, meta) = self.build_items();
        self.meta = meta;
        self.items = items;
        let mut reveal = false;
        let sel_id = match &self.pending_reveal {
            // Consume the reveal only once its node is actually visible
            // (schema loaded + expanded); until then keep the last selection.
            Some(rid) if flat_index_of(&self.items, rid).is_some() => {
                reveal = true;
                self.pending_reveal.take()
            }
            _ => self.sel.clone(),
        };
        let sel_ix = sel_id.and_then(|id| flat_index_of(&self.items, &id));
        let items = self.items.clone();
        self.state.update(cx, |ts, cx| {
            ts.set_items(items, cx);
            ts.set_selected_index(sel_ix, cx);
            if reveal {
                if let Some(ix) = sel_ix {
                    ts.scroll_to_item(ix, ScrollStrategy::Center);
                }
            }
        });
        cx.notify();
    }

    pub(super) fn build_items(&self) -> (Vec<TreeItem>, NodeMetaMap) {
        let dbname = self.dbname.as_deref().filter(|_| self.conn.is_some());
        build_tree(
            dbname,
            &self.schemas,
            &self.expanded,
            &self.failed,
            &self.filter,
        )
    }

    /// Start a lazy load for every expanded-but-unloaded schema/table not
    /// already in flight. While filtering, all schemas count as expanded so
    /// the search is global.
    pub(super) fn ensure_loads(&mut self, cx: &mut Context<Self>) {
        let filtering = !self.filter.trim().is_empty();
        let mut schemas = Vec::new();
        let mut rels = Vec::new();
        for node in &self.schemas {
            let sid = node_id(&["sch", &node.name]);
            let Some(relations) = &node.relations else {
                if (filtering || self.expanded.contains(&sid))
                    && !self.loads.contains(&sid)
                    && !self.failed.contains_key(&sid)
                {
                    schemas.push(node.name.clone());
                }
                continue;
            };
            for rel in relations {
                if rel.kind != RelationKind::Table || rel.detail.is_some() {
                    continue;
                }
                let rid = node_id(&["rel", &node.name, &rel.name]);
                if self.expanded.contains(&rid)
                    && !self.loads.contains(&rid)
                    && !self.failed.contains_key(&rid)
                {
                    rels.push((node.name.clone(), rel.name.clone()));
                }
            }
        }
        for schema in schemas {
            self.load_relations(schema, cx);
        }
        for (schema, table) in rels {
            self.load_detail(schema, table, cx);
        }
    }

    /// Tree-state observer: record the selection id (survives `set_items`)
    /// and mirror widget-driven toggles into `expanded_ids`, kicking loads
    /// for newly expanded unloaded nodes. Never calls `set_items` — the
    /// widget already shows the toggle via the shared item state, so there is
    /// no rebuild here (and thus no notify loop).
    fn on_state_notify(&mut self, state: Entity<TreeState>, cx: &mut Context<Self>) {
        self.sel = state.read(cx).selected_entry().map(|e| e.item().id.clone());
        let filtering = !self.filter.trim().is_empty();
        if sync_expansion(&self.items, filtering, &mut self.expanded) {
            self.ensure_loads(cx);
        }
    }

    /// Select + scroll the sidebar to `schema.table`, expanding ancestors and
    /// loading the schema's relations first if needed.
    pub(super) fn reveal(&mut self, schema: &str, table: &str, cx: &mut Context<Self>) {
        if self.conn.is_none() {
            return;
        }
        self.expanded.insert("db".into());
        self.expanded.insert(node_id(&["sch", schema]));
        self.expanded.insert(node_id(&["tbls", schema]));
        self.pending_reveal = Some(node_id(&["rel", schema, table]));
        self.sync(cx);
    }

    pub(super) fn load_relations(&mut self, schema: String, cx: &mut Context<Self>) {
        let Some(conn) = self.conn else { return };
        let sid = node_id(&["sch", &schema]);
        if !self.loads.insert(sid.clone()) {
            return; // already in flight
        }
        // An explicit load (a schema's Refresh) is a retry too.
        self.failed.remove(&sid);
        let db = self.db.clone();
        let sch = schema.clone();
        let fut = async move {
            let rels = db.relations(conn, sch.clone()).await;
            let objects = db.schema_objects(conn, sch).await;
            (rels, objects)
        };
        self.spawn_load(cx, fut, move |this, (rels, objects), cx| {
            if this.conn != Some(conn) {
                return;
            }
            this.loads.remove(&sid);
            match rels {
                Ok(rels) => {
                    // Look the node up by name: the tree may have been
                    // reloaded/reordered while the query ran.
                    if let Some(node) = this.schemas.iter_mut().find(|n| n.name == schema) {
                        node.relations = Some(
                            rels.into_iter()
                                .map(|r| RelNode {
                                    name: r.name,
                                    kind: r.kind,
                                    detail: None,
                                })
                                .collect(),
                        );
                        node.objects = objects.ok();
                    }
                    // TABLES starts open (the primary content);
                    // SEQUENCES/FUNCTIONS start folded.
                    this.expanded.insert(node_id(&["tbls", &schema]));
                }
                Err(e) => {
                    cx.emit(TreeEvent::Status(format!("Failed to load relations: {e}")));
                    // An error row instead of "loading…" — and no reload until
                    // asked (`ensure_loads` would otherwise retry at once, forever).
                    this.failed.insert(sid, e.to_string());
                }
            }
            this.sync(cx);
        });
    }

    pub(super) fn load_detail(&mut self, schema: String, table: String, cx: &mut Context<Self>) {
        let Some(conn) = self.conn else { return };
        let rid = node_id(&["rel", &schema, &table]);
        if !self.loads.insert(rid.clone()) {
            return; // already in flight
        }
        self.failed.remove(&rid);
        let db = self.db.clone();
        let (sch, tbl) = (schema.clone(), table.clone());
        let fut = async move { db.relation_detail(conn, sch, tbl).await };
        self.spawn_load(cx, fut, move |this, result, cx| {
            if this.conn != Some(conn) {
                return;
            }
            this.loads.remove(&rid);
            match result {
                Ok(detail) => {
                    // Groups start folded; the user expands the one they need.
                    if let Some(node) = this
                        .schemas
                        .iter_mut()
                        .find(|n| n.name == schema)
                        .and_then(|s| s.relations.as_mut())
                        .and_then(|r| r.iter_mut().find(|r| r.name == table))
                    {
                        node.detail = Some(detail);
                    }
                }
                Err(e) => {
                    cx.emit(TreeEvent::Status(format!(
                        "Failed to load relation detail: {e}"
                    )));
                    this.failed.insert(rid, e.to_string());
                }
            }
            this.sync(cx);
        });
    }

    /// Run `fut`, then apply its output to the tree (the async-result helper
    /// of its loads; each checks the connection is still the one it was for).
    fn spawn_load<T: 'static>(
        &self,
        cx: &mut Context<Self>,
        fut: impl std::future::Future<Output = T> + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let out = fut.await;
            this.update(cx, |this, cx| {
                apply(this, out, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What the selected row stands for.
    pub(super) fn selected_meta(&self, cx: &App) -> Option<NodeMeta> {
        let entry = self.state.read(cx).selected_entry()?;
        self.meta.get(&entry.item().id).cloned()
    }

    // ---- keyboard --------------------------------------------------------

    /// Select row `ix`, scrolled into view.
    pub(super) fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.state.update(cx, |ts, cx| {
            // Same strategies as the widget's own arrows: reveal at the edge the
            // selection is travelling toward.
            let strategy = if ts.selected_index().is_some_and(|old| ix < old) {
                ScrollStrategy::Top
            } else {
                ScrollStrategy::Bottom
            };
            ts.set_selected_index(Some(ix), cx);
            ts.scroll_to_item(ix, strategy);
        });
    }

    pub(super) fn step(&mut self, m: TreeMove, cx: &mut Context<Self>) {
        let len = flatten(&self.items).len();
        let cur = self.state.read(cx).selected_index();
        if let Some(ix) = tree_step(cur, len, m) {
            self.select(ix, cx);
        }
    }

    /// Left: collapse the selected node, or step out to its parent. Right:
    /// expand it, or step into its first child.
    pub(super) fn expand(&mut self, expand: bool, cx: &mut Context<Self>) {
        let nodes = flatten(&self.items);
        let Some(ix) = self.state.read(cx).selected_index() else {
            return;
        };
        let Some(node) = nodes.get(ix) else {
            return;
        };
        if node.folder && node.expanded != expand {
            // While filtering, db/schema expansion is forced by the filter and
            // isn't ours to record (see `sync_expansion`).
            let filtering = !self.filter.trim().is_empty();
            let id = node.id.clone();
            if filtering && (id.as_ref() == "db" || id.as_ref().starts_with(SCH_PREFIX)) {
                return;
            }
            if expand {
                self.expanded.insert(id.clone());
            } else {
                self.expanded.remove(&id);
            }
            // `sync` restores the selection from this across its rebuild.
            self.sel = Some(id);
            self.sync(cx);
        } else if expand {
            if node.folder && ix + 1 < nodes.len() {
                self.select(ix + 1, cx);
            }
        } else if let Some(parent) = parent_index(&nodes, ix) {
            self.select(parent, cx);
        }
    }

    /// Drop the filter (Esc in the tree). False = there was none.
    pub(super) fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.filter.is_empty() {
            return false;
        }
        self.filter.clear();
        self.filter_input
            .update(cx, |i, cx| i.replace_all("", window, cx));
        self.sync(cx);
        true
    }
}

/// The workspace's side: the tree's entity wired up, and what its rows open.
impl Workspace {
    pub(super) fn new_schema_tree(
        db: DbHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SchemaTree> {
        let tree = cx.new(|cx| SchemaTree::new(db, window, cx));
        cx.observe(&tree, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&tree, |this, _, event: &TreeEvent, cx| {
            match event {
                TreeEvent::Status(message) => this.status = message.clone(),
                TreeEvent::SchemasLoaded { ok } => {
                    // The first list after a connect ends the sidebar's loader.
                    this.connection.update(cx, |c, cx| c.schemas_in(cx));
                    if *ok && std::env::var_os("SKIMROW_SELFTEST").is_some() {
                        this.selftest(cx);
                    }
                }
            }
            cx.notify();
        })
        .detach();
        tree
    }

    /// (Re)load the schema list — after a connect, or Refresh (which also
    /// retries every load that failed).
    pub(super) fn load_schemas(&mut self, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| t.load_schemas(cx));
    }

    /// An error row's click / Enter: run its load again.
    pub(super) fn retry_tree_load(&mut self, load: TreeLoad, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| t.retry(load, cx));
    }

    /// Select + scroll the sidebar to `schema.table` (see `SchemaTree::reveal`).
    pub(super) fn reveal_relation(&mut self, schema: &str, table: &str, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| t.reveal(schema, table, cx));
    }

    /// The connection went (switched, closed): the tree, its filter box and
    /// a row's menu start over.
    pub(super) fn reset_tree(&mut self, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| t.reset(cx));
        self.sidebar_menu = None;
        let input = self.tree.read(cx).filter_input.clone();
        self.with_window(cx, move |_, window, cx| {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        });
    }

    /// A schema's Refresh: its relations again.
    pub(super) fn load_relations(&mut self, schema: String, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| t.load_relations(schema, cx));
    }

    /// A click on a relation's name: open it, the way Zed's project panel opens
    /// a file — one click shows it and leaves the keyboard in the tree, so the
    /// arrows keep walking the list; a double-click goes into the tab (as Enter
    /// does). The click handler stops propagation, so the widget never focuses
    /// itself here — without taking focus back, `activate_tab` would leave it in
    /// the new tab's WHERE box and the arrows would stop reaching the tree.
    pub(super) fn click_tree_relation(
        &mut self,
        schema: String,
        table: String,
        double: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if double {
            self.open_selected_tree_node(window, cx);
            return;
        }
        self.open_table_tab(schema, table, window, cx);
        self.tree.read(cx).focus.clone().focus(window, cx);
    }

    /// Enter on the tree: open the selected relation in a tab and hand the
    /// keyboard to its grid.
    pub(super) fn open_selected_tree_node(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Enter on the file tree (the widget's `"Tree"` context is shared).
        if self.sidebar == SidebarView::Files {
            return self.open_selected_file(window, cx);
        }
        let (schema, name) = match self.tree.read(cx).selected_meta(cx) {
            Some(NodeMeta::Rel { schema, name, .. }) => (schema, name),
            Some(NodeMeta::Failed { retry, .. }) => return self.retry_tree_load(retry, cx),
            _ => return,
        };
        self.open_table_tab(schema, name, window, cx);
        if let Some(mut tab) = self.active_tab_mut(cx) {
            // A brand-new tab has no rows yet; the cursor lands when they do.
            tab.cursor_on_load = tab.cursor.is_none();
        }
        if self
            .active_tab(cx)
            .is_some_and(|t| t.cursor.is_none() && !t.edits.rows.is_empty())
        {
            let id = self.active_id(cx).unwrap_or_default();
            self.set_cursor(id, 0, 0, cx);
        }
        self.focus_grid_soon(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    // ---- schema tree ---------------------------------------------------

    fn leaf(id: &str) -> TreeItem {
        TreeItem::new(id.to_string(), id.to_string())
    }

    fn sample_tree() -> Vec<SchemaNode> {
        vec![
            SchemaNode {
                name: "public".into(),
                relations: Some(vec![
                    RelNode {
                        name: "users".into(),
                        kind: RelationKind::Table,
                        detail: None,
                    },
                    RelNode {
                        name: "v_orders".into(),
                        kind: RelationKind::View,
                        detail: None,
                    },
                ]),
                objects: None,
            },
            SchemaNode {
                name: "audit".into(),
                relations: None,
                objects: None,
            },
        ]
    }

    #[test]
    fn flat_index_mirrors_widget_flattening() {
        // Same semantics as the widget's own `test_tree_entry`: children are
        // visible (counted) only under an expanded parent.
        let items = vec![
            TreeItem::new("src", "src")
                .expanded(true)
                .child(TreeItem::new("src/ui", "ui").child(leaf("src/ui/button.rs")))
                .child(leaf("src/lib.rs")),
            leaf("Cargo.toml"),
        ];
        assert_eq!(flat_index_of(&items, "src"), Some(0));
        assert_eq!(flat_index_of(&items, "src/ui"), Some(1));
        assert_eq!(flat_index_of(&items, "src/ui/button.rs"), None); // collapsed
        assert_eq!(flat_index_of(&items, "src/lib.rs"), Some(2));
        assert_eq!(flat_index_of(&items, "Cargo.toml"), Some(3));
        assert_eq!(flat_index_of(&items, "nope"), None);
    }

    #[test]
    fn build_tree_shapes_and_filters() {
        let mut expanded = HashSet::new();
        expanded.insert(SharedString::from("db"));
        expanded.insert(node_id(&["sch", "public"]));

        let (items, meta) = build_tree(
            Some("skimrow"),
            &sample_tree(),
            &expanded,
            &HashMap::new(),
            "",
        );
        assert_eq!(items.len(), 1);
        let db = &items[0];
        assert!(db.is_expanded());
        assert_eq!(db.children.len(), 2);
        let public = &db.children[0];
        assert!(public.is_expanded());
        // Relations sit under a TABLES group (folded here: not in `expanded`).
        assert_eq!(public.children.len(), 1);
        let tables = &public.children[0];
        assert_eq!(tables.label.as_ref(), "TABLES");
        assert!(!tables.is_expanded());
        assert_eq!(tables.children.len(), 2);
        // Unloaded table gets a loading placeholder so it stays expandable;
        // views are plain leaves.
        assert!(tables.children[0].is_folder());
        assert!(!tables.children[1].is_folder());
        // Unloaded schema: collapsed folder with a loading placeholder.
        let audit = &db.children[1];
        assert!(audit.is_folder());
        assert!(!audit.is_expanded());
        assert!(matches!(
            meta.get(&node_id(&["rel", "public", "users"])),
            Some(NodeMeta::Rel { .. })
        ));

        // Filtering: only matching relations remain; loaded schemas without a
        // match drop out, unloaded ones stay (results refine as loads land);
        // db + schemas + TABLES groups are force-expanded.
        let (items, _) = build_tree(
            Some("skimrow"),
            &sample_tree(),
            &HashSet::new(),
            &HashMap::new(),
            "user",
        );
        let db = &items[0];
        assert!(db.is_expanded());
        let names: Vec<_> = db.children.iter().map(|c| c.label.to_string()).collect();
        assert_eq!(names, vec!["public", "audit"]);
        let tables = &db.children[0].children[0];
        assert!(tables.is_expanded());
        assert_eq!(tables.children.len(), 1);
        assert_eq!(tables.children[0].label.as_ref(), "users");

        // Not connected → no items at all.
        assert!(
            build_tree(None, &sample_tree(), &HashSet::new(), &HashMap::new(), "")
                .0
                .is_empty()
        );
    }

    #[test]
    fn sync_expansion_mirrors_widget_toggles() {
        let mut expanded: HashSet<SharedString> = HashSet::new();
        let items = vec![TreeItem::new("db", "skimrow")
            .child(TreeItem::new("sch\u{1}public", "public").child(leaf("x")))];
        // A widget toggle mutates the Rc<RefCell> state shared with our clone.
        items[0].clone().expanded(true);
        items[0].children[0].clone().expanded(true);
        assert!(sync_expansion(&items, false, &mut expanded));
        assert!(expanded.contains(&SharedString::from("db")));
        assert!(expanded.contains(&SharedString::from("sch\u{1}public")));
        // While filtering, db/schema expansion is transient: a widget-side
        // collapse must not touch expanded_ids.
        items[0].clone().expanded(false);
        items[0].children[0].clone().expanded(false);
        assert!(!sync_expansion(&items, true, &mut expanded));
        assert!(expanded.contains(&SharedString::from("db")));
        // The same collapse with no filter does sync.
        assert!(sync_expansion(&items, false, &mut expanded));
        assert!(!expanded.contains(&SharedString::from("db")));
    }

    /// The tree as connected to `dbname`, holding `schemas` (no real DB).
    fn fake_tree(ws: &Workspace, schemas: Vec<SchemaNode>, cx: &mut App) {
        ws.tree.update(cx, |t, _| {
            t.connected(1, "skimrow".into());
            t.schemas = schemas;
        });
    }

    #[gpui::test]
    fn opening_table_reveals_tree_node(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.connection.update(cx, |c, _| c.conn = Some(1));
                fake_tree(ws, sample_tree(), cx);
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let tree = ws.tree.read(cx);
                assert!(tree.expanded.contains(&SharedString::from("db")));
                assert!(tree.expanded.contains(&node_id(&["sch", "public"])));
                assert!(tree.pending_reveal.is_none(), "reveal consumed");
                let rel = node_id(&["rel", "public", "users"]);
                let ix = flat_index_of(&tree.items, &rel).expect("node visible");
                assert_eq!(tree.state.read(cx).selected_index(), Some(ix));
            })
            .unwrap();
    }

    #[gpui::test]
    fn widget_toggle_kicks_lazy_load(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                let public = SchemaNode {
                    name: "public".into(),
                    relations: None,
                    objects: None,
                };
                fake_tree(ws, vec![public], cx);
                ws.tree.update(cx, |t, cx| {
                    t.expanded.insert("db".into());
                    t.sync(cx);
                    assert!(t.loads.is_empty(), "collapsed schema: nothing to load");
                    // Simulate the widget expanding the schema row through the
                    // shared item state + its notify.
                    let sch = &t.items[0].children[0];
                    assert!(sch.is_folder(), "loading placeholder keeps it expandable");
                    sch.clone().expanded(true);
                    t.state.update(cx, |_, cx| cx.notify());
                });
            })
            .unwrap();
        // The observer runs when the first update's effects flush.
        window
            .update(cx, |ws, _w, cx| {
                let tree = ws.tree.read(cx);
                assert!(tree.expanded.contains(&node_id(&["sch", "public"])));
                assert!(tree.loads.contains(&node_id(&["sch", "public"])));
            })
            .unwrap();
    }

    /// A schema whose relations fail to load shows an error row instead of
    /// "loading…", and isn't loaded again until asked (it used to retry at
    /// once, forever).
    #[gpui::test]
    fn failed_relations_wait_for_a_retry(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let sid = node_id(&["sch", "public"]);
        window
            .update(cx, |ws, _w, cx| {
                let public = SchemaNode {
                    name: "public".into(),
                    relations: None,
                    objects: None,
                };
                fake_tree(ws, vec![public], cx);
                ws.tree.update(cx, |t, cx| {
                    t.expanded.insert("db".into());
                    t.expanded.insert(sid.clone());
                    t.sync(cx);
                    assert!(t.loads.contains(&sid));
                });
            })
            .unwrap();
        // Relations, then (whatever they did) the schema's other objects.
        for _ in 0..4 {
            cx.run_until_parked();
            if unserved.pending_jobs() == 0 {
                break;
            }
            unserved.fail_jobs(skimrow_db::DbError::Query("boom".into()));
        }
        cx.run_until_parked();
        assert_eq!(unserved.pending_jobs(), 0, "loaded again by itself");
        window
            .update(cx, |ws, _w, cx| {
                ws.tree.update(cx, |t, cx| {
                    assert_eq!(
                        t.failed.get(&sid).map(String::as_str),
                        Some("query failed: boom")
                    );
                    assert!(!t.loads.contains(&sid));
                    let fail = SharedString::from(format!("fail\u{1}{sid}"));
                    assert!(matches!(t.meta.get(&fail), Some(NodeMeta::Failed { .. })));
                    // Another sync (a filter keystroke, a toggle) doesn't retry…
                    t.sync(cx);
                    assert!(!t.loads.contains(&sid));
                });
                // …the error row does.
                let retry = TreeLoad::Relations {
                    schema: "public".into(),
                };
                ws.retry_tree_load(retry, cx);
                let tree = ws.tree.read(cx);
                assert!(tree.loads.contains(&sid) && tree.failed.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(unserved.pending_jobs(), 1);
    }

    /// "loading…" rows are their own kind (drawn with a spinner).
    #[test]
    fn pending_children_are_loading_rows() {
        let tree = vec![SchemaNode {
            name: "public".into(),
            relations: None,
            objects: None,
        }];
        let (_, meta) = build_tree(Some("db"), &tree, &HashSet::new(), &HashMap::new(), "");
        let load = SharedString::from(format!("load\u{1}{}", node_id(&["sch", "public"])));
        assert!(matches!(meta.get(&load), Some(NodeMeta::Loading)));
    }
}
