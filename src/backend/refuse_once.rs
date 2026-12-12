//! A query that costs money or loads the server first gets a warning instead
//! of a result; sent again unchanged, it runs. Shared by every backend
//! that warns this way, so they all behave alike. (SAFE-008, D-042)

use super::{Result, Warning};

#[derive(Debug, Default)]
pub struct RefuseOnce {
    /// The text refused last, which runs if it comes straight back.
    warned: Option<String>,
    /// What the last refusal was about, until it is taken.
    given: Option<Warning>,
}

impl RefuseOnce {
    /// `Err(warning)` unless `text` is exactly the text refused last time.
    /// Either way the next query starts afresh, so a query that ran is
    /// warned about again the next time. `kind` says what the warning is
    /// about, for `take_warning`.
    pub fn check(&mut self, text: &str, warning: &str, kind: Warning) -> Result<()> {
        if self.warned.take().as_deref() == Some(text) {
            return Ok(());
        }
        self.warned = Some(text.to_string());
        self.given = Some(kind);
        Err(warning.to_string())
    }

    /// A query that needs no warning ran, so nothing is waiting to be repeated.
    pub fn forget(&mut self) {
        self.warned = None;
    }

    /// What the last refusal was about, once (`Backend::take_warning`).
    pub fn take_warning(&mut self) -> Option<Warning> {
        self.given.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_runs_when_repeated_straight_away() {
        let mut once = RefuseOnce::default();
        assert_eq!(once.check("a", "costly", Warning::Money).unwrap_err(), "costly");
        assert!(once.check("a", "costly", Warning::Money).is_ok());
        // It ran, so it is warned about again.
        assert!(once.check("a", "costly", Warning::Money).is_err());
        // Another query in between starts afresh.
        assert!(once.check("b", "costly", Warning::Money).is_err());
        assert!(once.check("a", "costly", Warning::Money).is_err());
        once.forget();
        assert!(once.check("a", "costly", Warning::Money).is_err());
    }

    #[test]
    fn the_kind_of_a_refusal_is_read_once() {
        let mut once = RefuseOnce::default();
        assert_eq!(once.take_warning(), None);
        once.check("a", "slow", Warning::Load).unwrap_err();
        assert_eq!(once.take_warning(), Some(Warning::Load));
        assert_eq!(once.take_warning(), None);
        once.check("a", "slow", Warning::Load).unwrap();
        assert_eq!(once.take_warning(), None);
    }
}
