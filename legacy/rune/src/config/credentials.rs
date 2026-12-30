//! Where passwords come from, in order: the system keychain, then the pgpass file where libpq
//! looks for it (`~/.pgpass`; `%APPDATA%\postgresql\pgpass.conf` on Windows; `$PGPASSFILE`).
//! A password the user types is remembered in the keychain for that profile.
//!
//! Keychain entries are service `qtty`, account the profile id: the same entries the
//! TypeScript build wrote, so saved passwords carry over.

use std::path::PathBuf;
use std::process::Command;

use super::{Aws, Profile, Secret};

const SERVICE: &str = "qtty";

/// The password for `profile`: keychain first, then pgpass. Blocks (the keychain may ask the
/// user), so call it off the UI thread.
pub fn lookup(profile: &Profile) -> Option<Secret> {
    from_keychain(profile).or_else(|| from_pgpass(profile))
}

/// Saves a typed password in the keychain for `profile`.
pub fn remember(profile: &Profile, password: &Secret) -> Result<(), String> {
    keyring::Entry::new(SERVICE, &profile.id)
        .and_then(|entry| entry.set_password(password.expose()))
        .map_err(|e| format!("No se pudo guardar en el llavero: {e}"))
}

/// An unavailable keychain is the same as an empty one: the user is asked instead.
fn from_keychain(profile: &Profile) -> Option<Secret> {
    let entry = keyring::Entry::new(SERVICE, &profile.id).ok()?;
    entry.get_password().ok().map(Secret::new)
}

fn pgpass_path() -> PathBuf {
    if let Some(path) = std::env::var_os("PGPASSFILE") {
        return path.into();
    }
    if cfg!(windows) { super::app_data().join("postgresql").join("pgpass.conf") } else { super::home().join(".pgpass") }
}

fn from_pgpass(profile: &Profile) -> Option<Secret> {
    let content = std::fs::read_to_string(pgpass_path()).ok()?;
    match_pgpass(&content, profile).map(Secret::new)
}

/// The first matching line of a pgpass file. Fields may be `*`; `\:` and `\\` are escapes.
pub fn match_pgpass(content: &str, profile: &Profile) -> Option<String> {
    let port = profile.port.to_string();
    let wanted = [profile.host.as_str(), port.as_str(), profile.database.as_str(), profile.user.as_str()];
    for line in content.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields: Vec<String> = Vec::with_capacity(4);
        let mut current = String::new();
        let mut chars = line.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some(next) => current.push(next),
                    None => current.push('\\'),
                },
                ':' if fields.len() < 4 => fields.push(std::mem::take(&mut current)),
                _ => current.push(ch),
            }
        }
        if fields.len() < 4 {
            continue;
        }
        let matches = wanted.iter().enumerate().all(|(i, value)| {
            let field = fields[i].as_str();
            field == "*" || field == *value || (i == 0 && field == "localhost" && value.starts_with('/'))
        });
        if matches {
            return Some(current);
        }
    }
    None
}

/// An RDS IAM token for `profile` from the AWS CLI. It opens connections for 15 minutes and is
/// never stored: each connect asks for a new one. Blocks, so call it off the UI thread.
pub fn aws_token(aws: &Aws, profile: &Profile) -> Result<Secret, String> {
    let port = profile.port.to_string();
    let mut args = vec!["rds", "generate-db-auth-token", "--hostname", &profile.host, "--port", &port, "--username", &profile.user, "--profile", &aws.profile, "--output", "text"];
    if let Some(region) = &aws.region {
        args.extend(["--region", region.as_str()]);
    }
    let out = Command::new(aws_cli()).args(&args).output().map_err(|e| format!("No se pudo ejecutar el CLI de AWS (aws): {e}"))?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(if error.contains("expired") || error.contains("SSO") || error.contains("sso") {
            format!("La sesión de AWS ha caducado: aws sso login --profile {}", aws.profile)
        } else {
            error.trim().to_owned()
        });
    }
    Ok(Secret::new(String::from_utf8_lossy(&out.stdout).trim()))
}

/// `aws` from PATH, or from Homebrew's folders: an app opened from Finder has a bare PATH.
fn aws_cli() -> PathBuf {
    let in_path = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("aws").is_file()));
    let homebrew = ["/opt/homebrew/bin/aws", "/usr/local/bin/aws"].into_iter().map(PathBuf::from).find(|p| p.is_file());
    match homebrew {
        Some(path) if !in_path => path,
        _ => PathBuf::from("aws"),
    }
}
