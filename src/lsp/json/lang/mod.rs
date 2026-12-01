//! One schema per JSON language, built on the allowlists its guard
//! enforces. (EDIT-005, D-052)
//!
//! Each language's file holds its keys, operators and words with their
//! documentation, and a test that its names are exactly the names its guard
//! allows: anything completion suggests is something the guard would accept.

pub mod azuretable;
pub mod etcd;
pub mod firestore;
pub mod mango;
pub mod meilisearch;
pub mod mql;
mod mql_operators;
pub mod rtdb;
pub mod solr;
pub mod vector;

use super::schema::Shape;
use crate::guard::QueryLanguage;

/// What the language server knows of one JSON language.
pub struct Language {
    /// Its name for people.
    pub name: &'static str,
    /// The shape of a statement written as JSON.
    pub root: Shape,
    /// Whether a statement may also be a MongoDB shell command.
    pub shell: bool,
    /// What the top of its catalog holds, in its own words.
    pub container: &'static str,
    /// The key whose value names the container a statement reads, if any.
    pub container_key: Option<&'static str>,
    /// Groups of keys of which a statement needs one.
    pub one_of: &'static [&'static [&'static str]],
    /// The guard's check of a whole statement, with the reason it gives.
    pub check: fn(&str) -> Result<(), String>,
}

/// The schema of `language`, if it is a JSON language.
pub fn of(language: QueryLanguage) -> Option<&'static Language> {
    Some(match language {
        QueryLanguage::Mql => &mql::LANGUAGE,
        QueryLanguage::Mango => &mango::LANGUAGE,
        QueryLanguage::Firestore => &firestore::LANGUAGE,
        QueryLanguage::Vector => &vector::LANGUAGE,
        QueryLanguage::Solr => &solr::LANGUAGE,
        QueryLanguage::Etcd => &etcd::LANGUAGE,
        QueryLanguage::AzureTable => &azuretable::LANGUAGE,
        QueryLanguage::Meilisearch => &meilisearch::LANGUAGE,
        QueryLanguage::Rtdb => &rtdb::LANGUAGE,
        _ => return None,
    })
}

/// Every JSON language, for tests and for looking names up.
pub const ALL: [QueryLanguage; 9] = [
    QueryLanguage::Mql,
    QueryLanguage::Mango,
    QueryLanguage::Firestore,
    QueryLanguage::Vector,
    QueryLanguage::Solr,
    QueryLanguage::Etcd,
    QueryLanguage::AzureTable,
    QueryLanguage::Meilisearch,
    QueryLanguage::Rtdb,
];

#[cfg(test)]
pub(crate) mod parity {
    //! What every language's parity test checks.

    use super::super::schema::Shape;

    /// The names of the keys at the top of a language's statement.
    pub fn top_keys(root: Shape) -> Vec<&'static str> {
        let mut names: Vec<&str> = root
            .object()
            .map_or_else(Vec::new, |o| o.keys.iter().map(|k| k.name).collect());
        names.sort_unstable();
        names
    }

    pub fn sorted(names: &[&'static str]) -> Vec<&'static str> {
        let mut names = names.to_vec();
        names.sort_unstable();
        names
    }
}
