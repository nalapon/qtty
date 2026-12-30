//! Connection profiles: `connections.json` in the config folder (`%APPDATA%\qtty` on Windows,
//! `~/.config/qtty` elsewhere, or `$QTTY_CONFIG_DIR`), or a `postgres://` URL given on the
//! command line. Profiles never hold passwords (see `credentials`). A profile with `aws` signs in
//! to RDS with a token from the AWS CLI instead.
//!
//! ```json
//! { "connections": [
//!     { "id": "pagila", "name": "Pagila", "env": "local", "host": "localhost",
//!       "port": 5432, "database": "pagila", "user": "postgres" },
//!     { "id": "rds", "name": "RDS", "env": "staging", "host": "db.xxxx.eu-west-1.rds.amazonaws.com",
//!       "database": "app", "user": "me", "aws": { "profile": "dev", "region": "eu-west-1" },
//!       "options": "-c app.role=admin" } ] }
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::Secret;

/// Drives the colour of the header and what is writable: `prod` opens locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Env {
    Local,
    Staging,
    Prod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum SslMode {
    #[serde(rename = "disable")]
    Disable,
    #[serde(rename = "require")]
    Require,
    #[serde(rename = "verify-full")]
    VerifyFull,
}

impl SslMode {
    fn parse(s: &str) -> Option<SslMode> {
        match s {
            "disable" => Some(SslMode::Disable),
            "require" => Some(SslMode::Require),
            "verify-full" => Some(SslMode::VerifyFull),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub env: Env,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub database: String,
    pub user: String,
    /// Defaults to `disable` for localhost and `require` elsewhere.
    #[serde(default)]
    pub sslmode: Option<SslMode>,
    /// Extra server settings for the session, as libpq's `options`: `-c name=value …`.
    /// Use it for settings a session needs from the start, such as one row-level security
    /// reads (`-c app.role=admin`).
    #[serde(default)]
    pub options: Option<String>,
    /// Sign in with an RDS IAM token from the AWS CLI instead of a password.
    #[serde(default)]
    pub aws: Option<Aws>,
}

/// RDS IAM authentication: qtty asks the AWS CLI for a token on each connect.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Aws {
    /// The AWS CLI profile (`--profile`), already signed in (`aws sso login`).
    pub profile: String,
    /// Defaults to the profile's own region.
    #[serde(default)]
    pub region: Option<String>,
}

fn default_port() -> u16 {
    5432
}

impl Profile {
    pub fn ssl_mode(&self) -> SslMode {
        self.sslmode.unwrap_or(if is_local_host(&self.host) { SslMode::Disable } else { SslMode::Require })
    }

    /// `user@host:port/database`, as the screens show it.
    pub fn address(&self) -> String {
        format!("{}@{}:{}/{}", self.user, self.host, self.port, self.database)
    }
}

/// What the user picked: a profile, plus the password if it came inside a URL.
#[derive(Clone, Debug)]
pub struct Target {
    pub profile: Profile,
    pub password: Option<Secret>,
    /// URL targets are not saved anywhere, so their password is never stored.
    pub from_url: bool,
}

impl Target {
    pub fn saved(profile: Profile) -> Target {
        Target { profile, password: None, from_url: false }
    }
}

pub fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1") || host.starts_with('/')
}

/// Parses `postgres://user:pass@host:port/db?sslmode=…&options=…`. A URL has no environment label, so
/// anything that is not localhost is treated as production.
pub fn from_url(input: &str) -> Option<Target> {
    if !(input.starts_with("postgres://") || input.starts_with("postgresql://")) {
        return None;
    }
    let url = url::Url::parse(input).ok()?;
    let host = url.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']').to_owned()).unwrap_or_default();
    let host = if host.is_empty() { "localhost".to_owned() } else { percent_decode(&host) };
    let database = percent_decode(url.path().trim_start_matches('/'));
    let database = if database.is_empty() { "postgres".to_owned() } else { database };
    let port = url.port().unwrap_or(5432);
    let query = |key: &str| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    let sslmode = query("sslmode").and_then(|v| SslMode::parse(&v));
    let options = query("options");
    let user = percent_decode(url.username());
    let profile = Profile {
        id: format!("url:{host}:{port}/{database}"),
        name: format!("{host}/{database}"),
        env: if is_local_host(&host) { Env::Local } else { Env::Prod },
        host,
        port,
        database,
        user: if user.is_empty() { "postgres".to_owned() } else { user },
        sslmode,
        options,
        aws: None,
    };
    let password = url.password().map(|p| Secret::new(percent_decode(p)));
    Some(Target { profile, password, from_url: true })
}

fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// `$QTTY_CONFIG_DIR`, else the platform's place for settings.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("QTTY_CONFIG_DIR") {
        return dir.into();
    }
    if cfg!(windows) {
        return app_data().join("qtty");
    }
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) => PathBuf::from(dir).join("qtty"),
        None => home().join(".config").join("qtty"),
    }
}

/// Where Windows keeps each user's settings (`%APPDATA%`); libpq's pgpass.conf lives there too.
pub fn app_data() -> PathBuf {
    std::env::var_os("APPDATA").map_or_else(|| home().join("AppData").join("Roaming"), PathBuf::from)
}

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map_or_else(PathBuf::new, PathBuf::from)
}

/// The profiles file, to read and to tell the user where profiles go.
pub fn file() -> PathBuf {
    config_dir().join("connections.json")
}

#[derive(Deserialize)]
struct ConnectionsFile {
    connections: Vec<Profile>,
}

/// Profiles from the config file; an absent file is an empty list.
pub fn list(path: &Path) -> Result<Vec<Profile>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let file: ConnectionsFile = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(p) = file.connections.iter().find(|p| p.id.is_empty() || p.name.is_empty() || p.host.is_empty() || p.database.is_empty() || p.user.is_empty()) {
        return Err(format!("{}: el perfil «{}» tiene campos vacíos", path.display(), p.id));
    }
    Ok(file.connections)
}
