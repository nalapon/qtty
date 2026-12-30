//! Where connections come from: saved profiles, URLs, and their passwords.

pub mod credentials;
pub mod profiles;
pub mod settings;

pub use profiles::{Aws, Env, Profile, SslMode, Target, app_data, home};

/// A password: never printed, and wiped when dropped.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Secret {
        Secret(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zeroing keeps every byte valid UTF-8 (NUL).
        unsafe { self.0.as_bytes_mut().fill(0) };
    }
}
