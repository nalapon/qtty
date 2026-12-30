//! SQL text with its values apart, sent the way libpq sends them: every value in PostgreSQL's
//! text format, read by the server as the type the statement gives it.

use bytes::BytesMut;
use postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};

/// A value in text format, whatever the parameter's type: the server parses it as that type.
#[derive(Debug)]
pub struct Text<'a>(pub Option<&'a str>);

impl ToSql for Text<'_> {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match self.0 {
            Some(s) => {
                out.extend_from_slice(s.as_bytes());
                Ok(IsNull::No)
            }
            None => Ok(IsNull::Yes),
        }
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

/// A statement and its parameters.
#[derive(Debug, Default)]
pub struct Query {
    pub text: String,
    pub params: Vec<Option<String>>,
}

impl Query {
    /// Adds a parameter and returns its placeholder: `$n::type`, or a bare `$n` that the server
    /// types from where it goes (an INSERT's or UPDATE's column, with the same rules as a typed
    /// literal: a value too long for `varchar(n)` fails rather than being cut).
    pub fn param(&mut self, value: Option<String>, ty: Option<&str>) -> String {
        self.params.push(value);
        let n = self.params.len();
        match ty {
            Some(ty) => format!("${n}::{ty}"),
            None => format!("${n}"),
        }
    }

    fn values(&self) -> Vec<Text<'_>> {
        self.params.iter().map(|p| Text(p.as_deref())).collect()
    }

    /// Runs a read in one round trip: every parameter is cast in the text, so none needs a
    /// separate prepare to learn its type.
    pub fn read(&self, client: &mut postgres::Client) -> Result<Vec<postgres::Row>, postgres::Error> {
        let values = self.values();
        let typed: Vec<(&(dyn ToSql + Sync), Type)> = values.iter().map(|v| (v as &(dyn ToSql + Sync), Type::TEXT)).collect();
        client.query_typed(&self.text, &typed)
    }

    /// Runs a statement whose bare parameters the server types (a prepare, then the run).
    pub fn run(&self, client: &mut impl postgres::GenericClient) -> Result<Vec<postgres::Row>, postgres::Error> {
        let values = self.values();
        let refs: Vec<&(dyn ToSql + Sync)> = values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
        client.query(&self.text, &refs)
    }
}

/// The server's own words for a failure.
pub fn describe(error: &postgres::Error) -> String {
    match error.as_db_error() {
        Some(db) => db.message().to_owned(),
        None => {
            let text = error.to_string();
            match std::error::Error::source(error) {
                Some(source) if !text.contains(&source.to_string()) => format!("{text}: {source}"),
                _ => text,
            }
        }
    }
}
