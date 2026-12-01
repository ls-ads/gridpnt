//! A query that costs money or loads the server first gets a warning instead
//! of a result; sent again unchanged, it runs. Shared by every backend
//! that warns this way, so they all behave alike. (SAFE-008, D-042)

use super::Result;

#[derive(Debug, Default)]
pub struct RefuseOnce {
    /// The text refused last, which runs if it comes straight back.
    warned: Option<String>,
}

impl RefuseOnce {
    /// `Err(warning)` unless `text` is exactly the text refused last time.
    /// Either way the next query starts afresh, so a query that ran is
    /// warned about again the next time.
    pub fn check(&mut self, text: &str, warning: &str) -> Result<()> {
        if self.warned.take().as_deref() == Some(text) {
            return Ok(());
        }
        self.warned = Some(text.to_string());
        Err(warning.to_string())
    }

    /// A query that needs no warning ran, so nothing is waiting to be repeated.
    pub fn forget(&mut self) {
        self.warned = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_runs_when_repeated_straight_away() {
        let mut once = RefuseOnce::default();
        assert_eq!(once.check("a", "costly").unwrap_err(), "costly");
        assert!(once.check("a", "costly").is_ok());
        // It ran, so it is warned about again.
        assert!(once.check("a", "costly").is_err());
        // Another query in between starts afresh.
        assert!(once.check("b", "costly").is_err());
        assert!(once.check("a", "costly").is_err());
        once.forget();
        assert!(once.check("a", "costly").is_err());
    }
}
