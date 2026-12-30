//! One open database: two connections, each owned by a thread of its own, and the catalog read
//! on connect.
//!
//! - `reader` runs page reads, one at a time. A newer read makes the one running pointless, so
//!   asking for it cancels the running query on the server, and reads that were queued behind
//!   it are skipped.
//! - `aux` runs everything else: value checks, whole values, rereads and saves. Navigation
//!   never cancels them.
//!
//! Every session is read-only on the server (`default_transaction_read_only`), so a write is
//! rejected by PostgreSQL itself, not just hidden by the UI.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use postgres::error::SqlState;
use postgres::{CancelToken, Client, Config};
use postgres_native_tls::MakeTlsConnector;

use super::catalog::{self, Catalog, ColumnRow, ConstraintRow, RelationRow};
use super::sql::describe;
use crate::config::{Secret, SslMode, Target};

/// Why a connection failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    /// The server wants a (different) password.
    Password,
    Connect,
    Catalog,
}

#[derive(Debug, Clone)]
pub struct ConnectError {
    pub reason: FailReason,
    pub message: String,
}

type Job = Box<dyn FnOnce(&mut Client) + Send>;

/// A connection on its own thread, running the jobs sent to it in order.
struct Worker {
    jobs: mpsc::Sender<Job>,
}

impl Worker {
    fn start(name: &str, mut client: Client) -> Worker {
        let (jobs, inbox) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                // Ends when the session drops its sender; the connection closes with it.
                for job in inbox {
                    job(&mut client);
                }
            })
            .expect("a thread for the database connection");
        Worker { jobs }
    }

    fn send(&self, job: impl FnOnce(&mut Client) + Send + 'static) {
        let _ = self.jobs.send(Box::new(job));
    }
}

pub struct Session {
    pub target: Target,
    pub catalog: Arc<Catalog>,
    reader: Worker,
    aux: Worker,
    /// Cancels the query running on the reader's connection.
    cancel: CancelToken,
    tls: MakeTlsConnector,
    /// The newest read asked for. A queued read older than it is skipped.
    newest: Arc<AtomicU64>,
    /// The read running on the reader now (0: none).
    running: Arc<AtomicU64>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("target", &self.target.profile.id).finish_non_exhaustive()
    }
}

/// Connection settings for a target. Public so the tests can check what the server enforces.
pub fn config(target: &Target, password: Option<&Secret>) -> Config {
    let p = &target.profile;
    let mut config = Config::new();
    config
        .host(&p.host)
        .port(p.port)
        .dbname(&p.database)
        .user(&p.user)
        .application_name("qtty")
        .connect_timeout(Duration::from_secs(10))
        .options(&match &p.options {
            // Read-only goes last so a profile's options can't turn it off.
            Some(extra) => format!("{extra} -c default_transaction_read_only=on"),
            None => "-c default_transaction_read_only=on".to_owned(),
        })
        .ssl_mode(match p.ssl_mode() {
            SslMode::Disable => postgres::config::SslMode::Disable,
            SslMode::Require | SslMode::VerifyFull => postgres::config::SslMode::Require,
        });
    if let Some(password) = password {
        config.password(password.expose());
    }
    config
}

/// TLS for a target: `require` encrypts without checking the certificate, as libpq does;
/// `verify-full` checks it and the host name.
pub fn tls(target: &Target) -> Result<MakeTlsConnector, String> {
    let mut builder = native_tls::TlsConnector::builder();
    if target.profile.ssl_mode() != SslMode::VerifyFull {
        builder.danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true);
    }
    builder.build().map(MakeTlsConnector::new).map_err(|e| e.to_string())
}

fn reason_of(error: &postgres::Error, otherwise: FailReason) -> FailReason {
    let auth = matches!(error.code(), Some(c) if *c == SqlState::INVALID_PASSWORD || *c == SqlState::INVALID_AUTHORIZATION_SPECIFICATION);
    if auth || error.to_string().starts_with("authentication error") {
        FailReason::Password
    } else if error.as_db_error().is_none() {
        FailReason::Connect
    } else {
        otherwise
    }
}

fn fail(reason: FailReason) -> impl Fn(postgres::Error) -> ConnectError {
    move |e| ConnectError { reason: reason_of(&e, reason), message: describe(&e) }
}

impl Session {
    /// Connects and reads the catalog. Blocks: call it off the UI thread.
    pub fn connect(target: Target, password: Option<Secret>) -> Result<Session, ConnectError> {
        let tls = tls(&target).map_err(|message| ConnectError { reason: FailReason::Connect, message })?;
        let config = config(&target, password.as_ref());
        let mut reader = config.connect(tls.clone()).map_err(fail(FailReason::Connect))?;
        // The second connection and the column list (the biggest query) go in parallel with
        // the rest of the catalog on the first.
        let second = {
            let (config, tls) = (config.clone(), tls.clone());
            std::thread::spawn(move || -> Result<(Client, Vec<ColumnRow>), ConnectError> {
                let mut aux = config.connect(tls).map_err(fail(FailReason::Connect))?;
                let columns = read_columns(&mut aux).map_err(fail(FailReason::Catalog))?;
                Ok((aux, columns))
            })
        };
        let relations = read_relations(&mut reader).map_err(fail(FailReason::Catalog));
        let constraints = read_constraints(&mut reader).map_err(fail(FailReason::Catalog));
        let (aux, columns) = second.join().map_err(|_| ConnectError { reason: FailReason::Catalog, message: "el catálogo no se pudo leer".into() })??;
        let catalog = catalog::build(relations?, columns, constraints?);
        let cancel = reader.cancel_token();
        Ok(Session {
            target,
            catalog: Arc::new(catalog),
            reader: Worker::start("qtty reader", reader),
            aux: Worker::start("qtty aux", aux),
            cancel,
            tls,
            newest: Arc::new(AtomicU64::new(0)),
            running: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Runs read `id` on the reader. A read asked for later supersedes it: if it hasn't
    /// started it is skipped; if it is running its query is cancelled. A read cancelled by
    /// mistake (the cancel arrived after the read it meant had ended) runs once more.
    pub fn read<T: Send + 'static>(&self, id: u64, work: impl Fn(&mut Client) -> Result<T, postgres::Error> + Send + 'static, done: impl FnOnce(Result<T, postgres::Error>) + Send + 'static) {
        self.supersede(id);
        let (newest, running) = (self.newest.clone(), self.running.clone());
        self.reader.send(move |client| {
            if newest.load(Ordering::SeqCst) != id {
                return;
            }
            running.store(id, Ordering::SeqCst);
            let mut result = work(client);
            if matches!(&result, Err(e) if e.code() == Some(&SqlState::QUERY_CANCELED)) && newest.load(Ordering::SeqCst) == id {
                result = work(client);
            }
            running.store(0, Ordering::SeqCst);
            if newest.load(Ordering::SeqCst) == id {
                done(result);
            }
        });
    }

    /// Stops the read in flight, if any (esc while reading).
    pub fn cancel_reads(&self, id: u64) {
        self.supersede(id);
    }

    /// Makes `id` the newest read and cancels a running older one.
    fn supersede(&self, id: u64) {
        self.newest.store(id, Ordering::SeqCst);
        let running = self.running.load(Ordering::SeqCst);
        if running != 0 && running != id {
            let (cancel, tls) = (self.cancel.clone(), self.tls.clone());
            std::thread::spawn(move || {
                let _ = cancel.cancel_query(tls);
            });
        }
    }

    /// Runs `work` on the aux connection, in the order asked.
    pub fn aux(&self, work: impl FnOnce(&mut Client) + Send + 'static) {
        self.aux.send(work);
    }
}

fn read_relations(client: &mut Client) -> Result<Vec<RelationRow>, postgres::Error> {
    Ok(client
        .query(&catalog::relations_sql(), &[])?
        .into_iter()
        .map(|r| RelationRow { oid: r.get("oid"), schema: r.get("schema"), name: r.get("name"), kind: r.get("kind"), estimate: r.get("estimate") })
        .collect())
}

fn read_columns(client: &mut Client) -> Result<Vec<ColumnRow>, postgres::Error> {
    Ok(client
        .query(&catalog::columns_sql(), &[])?
        .into_iter()
        .map(|r| ColumnRow {
            oid: r.get("oid"),
            name: r.get("name"),
            ty: r.get("type"),
            nullable: r.get("nullable"),
            default_expr: r.get("default_expr"),
            identity: r.get("identity"),
            generated: r.get("generated"),
        })
        .collect())
}

fn read_constraints(client: &mut Client) -> Result<Vec<ConstraintRow>, postgres::Error> {
    Ok(client
        .query(&catalog::constraints_sql(), &[])?
        .into_iter()
        .map(|r| ConstraintRow { oid: r.get("oid"), kind: r.get("kind"), columns: r.get("columns"), target: r.get("target"), target_columns: r.get("target_columns") })
        .collect())
}
