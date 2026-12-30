//! Integration tests against the development PostgreSQL in Docker (`scripts/db-up.sh`). They read
//! pagila and catalogo with a session's own settings, and use a separate writable connection
//! only to set up and to check what the server saw.

use std::sync::{Arc, Once, OnceLock, mpsc};
use std::time::{Duration, Instant};

use postgres::{Client, NoTls};
use qtty::config::profiles::from_url;
use qtty::config::Target;
use qtty::db::catalog::{Catalog, Table, TableKind};
use qtty::db::edits::{self, Kind, SaveError};
use qtty::db::rows::{self, Key, MAX_CELL, Match, PAGE_SIZE, Page, PageRequest, Paging, Row, Sort, View, ident, literal, paging_of};
use qtty::db::session::{FailReason, Session, config};
use qtty::domain::change_set::{ChangeSet, new_row_id, row_id};

fn server() -> String {
    std::env::var("QTTY_TEST_URL").unwrap_or_else(|_| "postgres://postgres:qtty@127.0.0.1:54329".into())
}

fn target(database: &str) -> Target {
    from_url(&format!("{}/{database}", server())).expect("a postgres URL")
}

/// A connection with the session's own settings: read-only transactions.
fn session_client(database: &str) -> Client {
    let t = target(database);
    config(&t, t.password.as_ref()).connect(NoTls).expect("the dev database is up (scripts/db-up.sh)")
}

/// A writable connection, for setup and checks.
fn admin(database: &str) -> Client {
    let t = target(database);
    let mut c = config(&t, t.password.as_ref());
    c.options("").application_name("qtty-tests");
    c.connect(NoTls).expect("the dev database is up (scripts/db-up.sh)")
}

fn quoted(name: &str) -> String {
    ident(name)
}

/// Per process, so parallel runs don't drop each other's tables. Quotes in names, a unique key
/// instead of a primary key (beside a nullable unique column that must not be used), and one
/// long value.
fn odd_table() -> String {
    format!("qtty test \"odd\" {}", std::process::id())
}

/// Rows the saving tests write to.
fn edit_table() -> String {
    format!("qtty test edits {}", std::process::id())
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

fn setup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let mut db = admin("pagila");
        // Runs killed before cleaning up leave their tables behind.
        let stale: Vec<String> = db.query("SELECT relname::text AS name FROM pg_class WHERE relnamespace = 'public'::regnamespace AND relkind = 'r' AND relname LIKE 'qtty test %'", &[]).unwrap().iter().map(|r| r.get("name")).collect();
        for name in stale {
            let pid: u32 = name.rsplit(' ').next().and_then(|p| p.parse().ok()).unwrap_or(0);
            if pid == std::process::id() || !alive(pid) {
                db.batch_execute(&format!("DROP TABLE IF EXISTS public.{}", quoted(&name))).unwrap();
            }
        }
        // pagila ships it unpopulated, which makes any read fail.
        db.batch_execute("REFRESH MATERIALIZED VIEW public.rental_by_category; ANALYZE public.rental").unwrap();
        let odd = quoted(&odd_table());
        db.batch_execute(&format!(
            "CREATE TABLE public.{odd} ({} text, alt text UNIQUE, code text NOT NULL UNIQUE, note text);
             INSERT INTO public.{odd} SELECT CASE WHEN g = 2 THEN 'v''2' ELSE 'v' || g END, 'a' || g, lpad(g::text, 5, '0'), CASE WHEN g = 1 THEN repeat('x', 5000) END FROM generate_series(450, 1, -1) g",
            quoted("weird \"col\"")
        ))
        .unwrap();
        // A key of two columns, and one value longer than the grid reads.
        let edits = quoted(&edit_table());
        db.batch_execute(&format!(
            "CREATE TABLE public.{edits} (id integer, code varchar(5), name text NOT NULL, qty integer, note text, PRIMARY KEY (id, code));
             INSERT INTO public.{edits} SELECT g, 'c' || g, 'fila ' || g, g * 10, CASE WHEN g = 6 THEN repeat('x', 2000) END FROM generate_series(1, 6) g"
        ))
        .unwrap();
    });
}

/// The catalog as a session reads it, once per database.
fn catalog(database: &str) -> Arc<Catalog> {
    static PAGILA: OnceLock<Arc<Catalog>> = OnceLock::new();
    static CATALOGO: OnceLock<Arc<Catalog>> = OnceLock::new();
    setup();
    let cell = if database == "pagila" { &PAGILA } else { &CATALOGO };
    cell.get_or_init(|| Session::connect(target(database), target(database).password).expect("a session").catalog.clone()).clone()
}

fn table<'a>(catalog: &'a Catalog, schema: &str, name: &str) -> &'a Table {
    catalog.tables.iter().find(|t| t.schema == schema && t.name == name).unwrap_or_else(|| panic!("{schema}.{name} not in the catalog"))
}

fn column(table: &Table, name: &str) -> usize {
    table.column_index(name).unwrap_or_else(|| panic!("no column {name}"))
}

fn page(client: &mut Client, table: &Table, request: PageRequest, view: &View) -> Page {
    rows::fetch(client, table, view, &request, PAGE_SIZE).expect("a page")
}

/// Follows pages one way until the view runs out, as scrolling would.
fn walk(client: &mut Client, table: &Table, forward: bool, view: &View) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut current = page(client, table, if forward { PageRequest::First } else { PageRequest::Last }, view);
    loop {
        let complete = current.complete;
        let edge = if forward { current.rows.last() } else { current.rows.first() }.map(|r| r.key.clone());
        if forward {
            rows.extend(current.rows);
        } else {
            rows.splice(0..0, current.rows);
        }
        let Some(edge) = edge.filter(|_| !complete) else { return rows };
        current = page(client, table, if forward { PageRequest::After(edge) } else { PageRequest::Before(edge) }, view);
    }
}

fn texts(db: &mut Client, sql: &str, col: &str) -> Vec<Option<String>> {
    db.query(sql, &[]).unwrap().iter().map(|r| r.get(col)).collect()
}

fn count(db: &mut Client, sql: &str) -> usize {
    db.query_one(sql, &[]).unwrap().get::<_, i32>(0) as usize
}

fn cells(rows: &[Row], col: usize) -> Vec<Option<String>> {
    rows.iter().map(|r| r.cells[col].clone()).collect()
}

// ── catalog ─────────────────────────────────────────────────────────────────

#[test]
fn catalog_finds_keys_foreign_keys_both_ways_views_and_hides_partitions() {
    let c = catalog("pagila");
    let rental = table(&c, "public", "rental");
    assert_eq!(rental.key.iter().map(|&i| rental.columns[i].name.as_str()).collect::<Vec<_>>(), ["rental_id"]);
    let mut fks: Vec<_> = rental.columns.iter().filter(|col| col.references.is_some()).map(|col| col.name.as_str()).collect();
    fks.sort_unstable();
    assert_eq!(fks, ["customer_id", "inventory_id", "staff_id"]);
    assert!(rental.estimate.is_some_and(|e| e > 0.0));
    assert_eq!(table(&c, "public", "category").estimate, None, "never analyzed");
    let customer_id = &rental.columns[column(rental, "customer_id")];
    assert_eq!(c.table(customer_id.references.as_ref().unwrap().0).map(|t| t.name.as_str()), Some("customer"));

    let customer = table(&c, "public", "customer");
    let pointing: Vec<_> = c.incoming(customer.oid).iter().map(|i| c.table(i.table).map(|t| t.name.as_str())).collect();
    assert!(pointing.contains(&Some("rental")));
    assert!(pointing.iter().all(Option::is_some));

    let actor_info = table(&c, "public", "actor_info");
    assert_eq!((actor_info.kind, actor_info.key.len()), (TableKind::View, 0));
    let payment = table(&c, "public", "payment");
    assert_eq!(payment.kind, TableKind::Partitioned);
    assert_eq!(payment.key.iter().map(|&i| payment.columns[i].name.as_str()).collect::<Vec<_>>(), ["payment_date", "payment_id"]);
    assert!(!c.tables.iter().any(|t| t.name.starts_with("payment_p20")));
}

#[test]
fn each_kind_of_relation_gets_the_paging_it_can_support() {
    let c = catalog("pagila");
    assert_eq!(paging_of(table(&c, "public", "payment")), Paging::Keyset);
    assert_eq!(paging_of(table(&c, "public", "rental_by_category")), Paging::Keyset);
    assert_eq!(paging_of(table(&c, "public", "actor_info")), Paging::Offset);
}

#[test]
fn foreign_keys_are_only_fk_constraints_and_a_unique_not_null_key_stands_in() {
    let c = catalog("pagila");
    let mut db = admin("pagila");
    let fks = count(&mut db, "SELECT count(*)::int FROM pg_constraint WHERE conrelid = 'public.rental'::regclass AND contype = 'f'");
    assert_eq!(table(&c, "public", "rental").foreign_keys.len(), fks);
    let odd = table(&c, "public", &odd_table());
    assert_eq!(odd.key.iter().map(|&i| odd.columns[i].name.as_str()).collect::<Vec<_>>(), ["code"]);
}

#[test]
fn reads_a_wide_catalog() {
    let c = catalog("catalogo");
    let mut db = admin("catalogo");
    let n = count(&mut db, r"SELECT count(*)::int FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE c.relkind IN ('r','p','v','m','f') AND NOT c.relispartition AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\_%'");
    assert_eq!(c.tables.len(), n);
    assert!(c.tables.iter().map(|t| t.columns.len()).max().unwrap() > 120);
}

// ── pages ───────────────────────────────────────────────────────────────────

#[test]
fn a_composite_key_walks_the_whole_table_in_order_both_ways() {
    let c = catalog("pagila");
    let payment = table(&c, "public", "payment");
    let mut db = admin("pagila");
    let expected: Vec<Key> = db.query("SELECT ARRAY[payment_date::text, payment_id::text] AS key FROM public.payment ORDER BY payment_date, payment_id", &[]).unwrap().iter().map(|r| r.get("key")).collect();
    let mut client = session_client("pagila");
    let forward: Vec<Key> = walk(&mut client, payment, true, &View::default()).iter().map(|r| r.key.clone()).collect();
    assert_eq!(forward, expected);
    let backward: Vec<Key> = walk(&mut client, payment, false, &View::default()).iter().map(|r| r.key.clone()).collect();
    assert_eq!(backward, expected);
}

#[test]
fn a_page_shorter_than_asked_is_the_last_one_either_way() {
    let c = catalog("pagila");
    let mut client = session_client("pagila");
    let language = table(&c, "public", "language");
    assert!(page(&mut client, language, PageRequest::First, &View::default()).complete);
    assert!(page(&mut client, language, PageRequest::Last, &View::default()).complete);
    assert!(!page(&mut client, table(&c, "public", "rental"), PageRequest::Last, &View::default()).complete);
}

#[test]
fn values_come_back_as_postgresql_prints_them_and_null_stays_null() {
    let c = catalog("pagila");
    let address = table(&c, "public", "address");
    let first = page(&mut session_client("pagila"), address, PageRequest::First, &View::default());
    let row = admin("pagila").query_one("SELECT address_id::text AS id, address2, last_update::text AS at FROM public.address ORDER BY address_id LIMIT 1", &[]).unwrap();
    let cell = |name: &str| first.rows[0].cells[column(address, name)].clone();
    assert_eq!(cell("address_id"), row.get::<_, Option<String>>("id"));
    assert_eq!(cell("address2"), row.get::<_, Option<String>>("address2"));
    assert_eq!(cell("last_update"), row.get::<_, Option<String>>("at"));
}

#[test]
fn a_table_without_a_key_pages_by_row_id_without_repeating_or_skipping() {
    let c = catalog("catalogo");
    let keyless = c.tables.iter().find(|t| t.kind == TableKind::Table && t.key.is_empty() && t.estimate.unwrap_or(0.0) > PAGE_SIZE as f64).expect("catalogo has a keyless table bigger than a page");
    let rows = walk(&mut session_client("catalogo"), keyless, true, &View::default());
    let n = count(&mut admin("catalogo"), &format!("SELECT count(*)::int FROM {}.{}", ident(&keyless.schema), ident(&keyless.name)));
    assert_eq!(rows.len(), n);
    let unique: std::collections::HashSet<_> = rows.iter().map(|r| r.key.clone()).collect();
    assert_eq!(unique.len(), n);
}

#[test]
fn a_view_pages_by_offset_and_a_backwards_page_stops_at_the_rows_loaded() {
    let c = catalog("pagila");
    let view = table(&c, "public", "actor_info");
    let mut client = session_client("pagila");
    let whole = View::default();
    let first = page(&mut client, view, PageRequest::First, &whole);
    let rest = page(&mut client, view, PageRequest::Offset { offset: first.rows.len(), limit: PAGE_SIZE }, &whole);
    assert_eq!(first.rows.len() + rest.rows.len(), count(&mut admin("pagila"), "SELECT count(*)::int FROM public.actor_info"));
    assert!(rest.complete);
    let before = page(&mut client, view, PageRequest::Offset { offset: 0, limit: 5 }, &whole);
    assert_eq!((before.rows.len(), before.complete), (5, false));
    // Sorted, the offset counts in that order.
    let id = column(view, "actor_id");
    let sorted = page(&mut client, view, PageRequest::Offset { offset: 5, limit: 5 }, &View { filter: None, sort: Some(Sort { column: id, desc: true }) });
    let expected = texts(&mut admin("pagila"), "SELECT actor_id::text AS id FROM public.actor_info ORDER BY actor_id DESC OFFSET 5 LIMIT 5", "id");
    assert_eq!(cells(&sorted.rows, id), expected);
}

#[test]
fn a_materialized_view_pages_by_row_id() {
    let c = catalog("pagila");
    let matview = table(&c, "public", "rental_by_category");
    assert_eq!(matview.kind, TableKind::MatView);
    let rows = walk(&mut session_client("pagila"), matview, true, &View::default());
    assert_eq!(rows.len(), count(&mut admin("pagila"), "SELECT count(*)::int FROM public.rental_by_category"));
}

#[test]
fn quoted_names_and_a_unique_key_page_in_key_order_and_long_values_are_cut() {
    let c = catalog("pagila");
    let odd = table(&c, "public", &odd_table());
    let mut client = session_client("pagila");
    let rows = walk(&mut client, odd, true, &View::default());
    let keys: Vec<Option<String>> = rows.iter().map(|r| r.key[0].clone()).collect();
    assert_eq!(keys, (1..=450).map(|i| Some(format!("{i:05}"))).collect::<Vec<_>>());
    let (weird, note) = (column(odd, "weird \"col\""), column(odd, "note"));
    assert_eq!(rows[0].cells[weird].as_deref(), Some("v1"));
    assert_eq!(rows[1].cells[weird].as_deref(), Some("v'2"));
    assert_eq!(rows[0].cells[note].as_ref().map(|v| v.chars().count()), Some(MAX_CELL + 1));
    assert_eq!(rows[1].cells[note], None);
    let backward: Vec<Option<String>> = walk(&mut client, odd, false, &View::default()).iter().map(|r| r.key[0].clone()).collect();
    assert_eq!(backward, keys);
}

// ── views ───────────────────────────────────────────────────────────────────

#[test]
fn sorting_by_a_column_with_nulls_and_ties_walks_every_row_once_in_order_both_ways() {
    let c = catalog("pagila");
    let address = table(&c, "public", "address");
    let (id, address2) = (column(address, "address_id"), column(address, "address2"));
    let mut client = session_client("pagila");
    let mut db = admin("pagila");
    for desc in [false, true] {
        let view = View { filter: None, sort: Some(Sort { column: address2, desc }) };
        let order = if desc { "address2 DESC NULLS FIRST, address_id DESC" } else { "address2 ASC NULLS LAST, address_id" };
        let expected = texts(&mut db, &format!("SELECT address_id::text AS id FROM public.address ORDER BY {order}"), "id");
        assert_eq!(cells(&walk(&mut client, address, true, &view), id), expected);
        assert_eq!(cells(&walk(&mut client, address, false, &view), id), expected);
    }

    // Going on from a row whose sort value is NULL, both ways.
    let view = View { filter: None, sort: Some(Sort { column: address2, desc: false }) };
    let rows = db.query("SELECT address_id::text AS id, address2 FROM public.address ORDER BY address2, address_id", &[]).unwrap();
    let at = rows.iter().position(|r| r.get::<_, Option<String>>("address2").is_none()).unwrap() + 1;
    let all: Vec<Option<String>> = rows.iter().map(|r| r.get("id")).collect();
    let key: Key = vec![None, all[at].clone()];
    assert_eq!(cells(&page(&mut client, address, PageRequest::After(key.clone()), &view).rows, id), all[at + 1..].to_vec());
    assert_eq!(cells(&page(&mut client, address, PageRequest::Before(key), &view).rows, id), all[at.saturating_sub(PAGE_SIZE)..at].to_vec());
}

#[test]
fn a_filter_applies_to_every_page_together_with_the_order() {
    let c = catalog("pagila");
    let rental = table(&c, "public", "rental");
    let mut client = session_client("pagila");
    let view = View { filter: Some("customer_id < 50 -- a comment must not hide the rest".into()), sort: Some(Sort { column: column(rental, "rental_date"), desc: true }) };
    let expected = texts(&mut admin("pagila"), "SELECT rental_id::text AS id FROM public.rental WHERE customer_id < 50 ORDER BY rental_date DESC, rental_id DESC", "id");
    assert!(expected.len() > PAGE_SIZE);
    assert_eq!(cells(&walk(&mut client, rental, true, &view), column(rental, "rental_id")), expected);

    // What gr writes: quoted names and a value with a quote in it.
    let odd = table(&c, "public", &odd_table());
    let pointing = walk(&mut client, odd, true, &View { filter: Some(format!("{} = {}", ident("weird \"col\""), literal("v'2"))), sort: None });
    assert_eq!(pointing.iter().map(|r| r.key.clone()).collect::<Vec<_>>(), vec![vec![Some("00002".to_owned())]]);
}

#[test]
fn a_text_seek_visits_each_match_in_order_then_finds_nothing_and_uppercase_is_case_sensitive() {
    let c = catalog("pagila");
    let actor = table(&c, "public", "actor");
    let id = column(actor, "actor_id");
    let mut client = session_client("pagila");
    let expected = texts(&mut admin("pagila"), "SELECT actor_id::text AS id FROM public.actor WHERE lower(first_name || ' ' || last_name) LIKE '%pen%' ORDER BY actor_id", "id");
    let matching = Match::Text { text: "pen".into(), case_sensitive: false };
    let (mut found, mut from) = (Vec::new(), None);
    loop {
        let result = page(&mut client, actor, PageRequest::Seek { matching: matching.clone(), from: from.clone(), backwards: false }, &View::default());
        let Some(hit) = result.rows.first() else { break };
        found.push(hit.cells[id].clone());
        // The page goes on after the match, in table order.
        if let Some(next) = result.rows.get(1) {
            let n = |r: &Row| r.cells[id].as_deref().unwrap().parse::<i32>().unwrap();
            assert_eq!(n(next), n(hit) + 1);
        }
        from = Some(hit.key.clone());
    }
    assert_eq!(found, expected);

    let last = page(&mut client, actor, PageRequest::Seek { matching, from: None, backwards: true }, &View::default());
    assert_eq!(last.rows[0].cells[id], *expected.last().unwrap());
    let cased = page(&mut client, actor, PageRequest::Seek { matching: Match::text("Pen"), from: None, backwards: false }, &View::default());
    assert!(cased.rows.is_empty());
}

#[test]
fn an_equality_seek_lands_on_the_row_a_foreign_key_points_at() {
    let c = catalog("pagila");
    let mut client = session_client("pagila");
    let customer = table(&c, "public", "customer");
    let id = column(customer, "customer_id");
    let result = page(&mut client, customer, PageRequest::Seek { matching: Match::Equals { columns: vec![id], values: vec!["130".into()] }, from: None, backwards: false }, &View::default());
    assert_eq!(cells(&result.rows[..2], id), [Some("130".to_owned()), Some("131".to_owned())]);
    assert_eq!(result.rows.len(), PAGE_SIZE);

    // A key of two columns.
    let rental = table(&c, "public", "rental");
    let pair = vec![column(rental, "customer_id"), column(rental, "staff_id")];
    let first = texts(&mut admin("pagila"), "SELECT rental_id::text AS id FROM public.rental WHERE customer_id = 130 AND staff_id = 2 ORDER BY rental_id LIMIT 1", "id");
    let found = page(&mut client, rental, PageRequest::Seek { matching: Match::Equals { columns: pair, values: vec!["130".into(), "2".into()] }, from: None, backwards: false }, &View::default());
    assert_eq!(found.rows[0].cells[column(rental, "rental_id")], first[0]);
}

// ── saving ──────────────────────────────────────────────────────────────────

fn rows_now(db: &mut Client) -> Vec<(i32, String, Option<i32>, String)> {
    db.query(&format!("SELECT id, name, qty, code::text FROM public.{} ORDER BY id", quoted(&edit_table())), &[]).unwrap().iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))).collect()
}

fn save(c: &Catalog, changes: &ChangeSet, writable: bool) -> Result<(), SaveError> {
    edits::save(&mut session_client("pagila"), &edits::statements(c, changes), writable)
}

#[test]
fn deletes_updates_and_inserts_save_in_one_transaction_in_that_order() {
    let c = catalog("pagila");
    let t = table(&c, "public", &edit_table());
    let col = |name: &str| column(t, name);
    let read = page(&mut session_client("pagila"), t, PageRequest::First, &View::default()).rows;
    let (one, two) = (&read[0], &read[1]);
    let mut changes = ChangeSet::default();
    changes.set_cell(t, &row_id(t, one), Some(one), col("name"), Some("uno".into()));
    changes.set_cell(t, &row_id(t, one), Some(one), col("qty"), None);
    changes.toggle_delete(t, &row_id(t, two), Some(two));
    let fresh = new_row_id(t, 1);
    changes.insert(t, &fresh);
    changes.set_cell(t, &fresh, None, col("id"), Some("100".into()));
    changes.set_cell(t, &fresh, None, col("code"), Some("n".into()));
    changes.set_cell(t, &fresh, None, col("name"), Some("it's new".into()));
    assert_eq!(edits::statements(&c, &changes).iter().map(|s| s.kind).collect::<Vec<_>>(), [Kind::Delete, Kind::Update, Kind::Insert]);

    assert_eq!(save(&c, &changes, true), Ok(()));
    let rows = rows_now(&mut admin("pagila"));
    assert_eq!(rows.iter().find(|r| r.0 == 1), Some(&(1, "uno".into(), None, "c1".into())));
    assert!(!rows.iter().any(|r| r.0 == 2));
    assert_eq!(rows.iter().find(|r| r.0 == 100), Some(&(100, "it's new".into(), None, "n".into())));

    // A value the grid holds cut still matches what was read.
    let read = page(&mut session_client("pagila"), t, PageRequest::First, &View::default()).rows;
    let six = read.iter().find(|r| r.cells[col("id")].as_deref() == Some("6")).unwrap();
    let mut short = ChangeSet::default();
    short.set_cell(t, &row_id(t, six), Some(six), col("note"), Some("corta".into()));
    assert_eq!(save(&c, &short, true), Ok(()));
    let note: Option<String> = admin("pagila").query_one(&format!("SELECT note FROM public.{} WHERE id = 6", quoted(&edit_table())), &[]).unwrap().get(0);
    assert_eq!(note.as_deref(), Some("corta"));
}

#[test]
fn a_row_changed_on_the_server_is_a_conflict_and_nothing_saves_until_it_is_reread() {
    let c = catalog("pagila");
    let t = table(&c, "public", &edit_table());
    let col = |name: &str| column(t, name);
    let read = page(&mut session_client("pagila"), t, PageRequest::First, &View::default()).rows;
    let find = |id: &str| read.iter().find(|r| r.cells[col("id")].as_deref() == Some(id)).unwrap().clone();
    let (three, four) = (find("3"), find("4"));
    let mut changes = ChangeSet::default();
    changes.set_cell(t, &row_id(t, &three), Some(&three), col("name"), Some("mía".into()));
    changes.set_cell(t, &row_id(t, &four), Some(&four), col("name"), Some("también".into()));
    let mut db = admin("pagila");
    db.batch_execute(&format!("UPDATE public.{} SET name = 'de otro' WHERE id = 3", quoted(&edit_table()))).unwrap();

    assert_eq!(save(&c, &changes, true), Err(SaveError::Conflict(vec![row_id(t, &three)])));
    let names = |db: &mut Client| rows_now(db).into_iter().filter(|r| r.0 == 3 || r.0 == 4).map(|r| r.1).collect::<Vec<_>>();
    assert_eq!(names(&mut db), ["de otro", "fila 4"]);

    let now = rows::reread(&mut session_client("pagila"), t, &three).unwrap();
    assert_eq!(now.as_ref().and_then(|r| r.cells[col("name")].as_deref()), Some("de otro"));
    changes.rebase(&row_id(t, &three), now.as_ref());
    assert_eq!(save(&c, &changes, true), Ok(()));
    assert_eq!(names(&mut db), ["mía", "también"]);
}

#[test]
fn the_server_refuses_a_value_too_long_and_any_write_from_a_locked_session() {
    let c = catalog("pagila");
    let t = table(&c, "public", &edit_table());
    let col = |name: &str| column(t, name);
    let read = page(&mut session_client("pagila"), t, PageRequest::First, &View::default()).rows;
    let five = read.iter().find(|r| r.cells[col("id")].as_deref() == Some("5")).unwrap();
    let id = row_id(t, five);
    let mut too_long = ChangeSet::default();
    too_long.set_cell(t, &id, Some(five), col("code"), Some("demasiado".into()));
    assert!(matches!(save(&c, &too_long, true), Err(SaveError::Refused { id: Some(i), .. }) if i == id));

    let mut fine = ChangeSet::default();
    fine.set_cell(t, &id, Some(five), col("code"), Some("ok".into()));
    match save(&c, &fine, false) {
        Err(SaveError::Refused { message, .. }) => assert!(message.contains("read-only"), "{message}"),
        other => panic!("a locked session saved: {other:?}"),
    }
    assert_eq!(rows_now(&mut admin("pagila")).iter().find(|r| r.0 == 5).map(|r| r.3.clone()).as_deref(), Some("c5"));
}

#[test]
fn the_server_says_whether_a_value_reads_as_a_type_and_gives_back_a_whole_long_value() {
    let mut client = session_client("pagila");
    assert_eq!(edits::check(&mut client, "integer", "12"), None);
    assert!(edits::check(&mut client, "integer", "abc").is_some_and(|e| e.contains("integer")));
    let c = catalog("pagila");
    let odd = table(&c, "public", &odd_table());
    let first = page(&mut client, odd, PageRequest::First, &View::default()).rows[0].clone();
    let whole = edits::full_value(&mut client, odd, &first, column(odd, "note")).unwrap();
    assert_eq!(whole.flatten().map(|v| v.len()), Some(5000));
}

// ── session ─────────────────────────────────────────────────────────────────

#[test]
fn the_server_refuses_writes() {
    let error = session_client("pagila").batch_execute("CREATE TABLE public.qtty_should_not_exist (id int)").unwrap_err();
    assert_eq!(error.code().map(|c| c.code()), Some("25006"), "read_only_sql_transaction");
}

#[test]
fn a_newer_read_cancels_the_running_query_on_the_server() {
    let c = catalog("pagila");
    let session = Session::connect(target("pagila"), target("pagila").password).unwrap();
    // A filter that takes 30 s per row: what a slow `:where` looks like. The pid tells this
    // run's query from other runs'.
    let filter = format!("pg_sleep(30) IS NOT NULL AND {} > 0", std::process::id());
    let running = format!("SELECT count(*)::int FROM pg_stat_activity WHERE application_name = 'qtty' AND state = 'active' AND query LIKE '%{filter}%'");
    let mut db = admin("pagila");
    let until = |db: &mut Client, n: usize| {
        let start = Instant::now();
        while count(db, &running) != n {
            assert!(start.elapsed() < Duration::from_secs(5), "expected {n} slow queries running");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let language = table(&c, "public", "language").oid;
    let catalog_for_read = c.clone();
    let (done, answered) = mpsc::channel();
    session.read(
        1,
        move |client| rows::fetch(client, catalog_for_read.table(language).unwrap(), &View { filter: Some(filter.clone()), sort: None }, &PageRequest::First, PAGE_SIZE),
        move |result| done.send(result.is_ok()).unwrap(),
    );
    until(&mut db, 1);
    session.cancel_reads(2);
    until(&mut db, 0);
    // The cancelled read is superseded: its answer never arrives.
    assert!(answered.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn a_wrong_password_asks_for_the_password_and_a_closed_port_does_not() {
    let wrong = from_url("postgres://postgres:wrong@127.0.0.1:54329/pagila").unwrap();
    let error = Session::connect(wrong.clone(), wrong.password.clone()).unwrap_err();
    assert_eq!(error.reason, FailReason::Password);
    let closed = from_url("postgres://postgres:x@127.0.0.1:1/pagila").unwrap();
    assert_eq!(Session::connect(closed, None).unwrap_err().reason, FailReason::Connect);
}
