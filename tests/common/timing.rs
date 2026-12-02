//! Timing checks that a busy machine does not fail.
//!
//! The slow tests guard against work that grows faster than its input: a
//! reader that is quadratic where it should be linear. A bound in seconds
//! guards against that poorly. On a busy machine a debug build runs ten or
//! more times slower than it does alone, so a bound loose enough to pass
//! there lets a great deal through, and a busier day fails it anyway.
//!
//! So these checks compare two timings taken side by side, which a busy
//! machine slows alike, instead of one timing against the clock:
//!
//! - `assert_linear` times the same work on a small input and on one
//!   `factor` times larger. That is the check against quadratic growth.
//! - `read_every_prefix` times reading every prefix of some texts, as an
//!   editor shows them being typed, against reading each text whole.
//!
//! This has its own file rather than living in `common/mod.rs`: a test file
//! that includes a helper it never uses gets an unused-code warning, which
//! CI treats as an error. The library's own tests include it too, as
//! `lsp::timing`.

#![allow(dead_code)]

use std::time::{Duration, Instant};

/// How long a huge statement is: 2 MiB in a release build. A debug build
/// reads some ten times slower, and its tree of a 2 MiB statement takes
/// some 200 MB, so it reads a quarter of that: still far past anything an
/// editor holds, and quicker and lighter on a machine others share.
pub const HUGE: usize = if cfg!(debug_assertions) {
    512 * 1024
} else {
    2 * 1024 * 1024
};

/// How many times `assert_linear` measures before it gives up. Linear work
/// passes at the first try unless a burst of load lands on it; a burst
/// would have to land on every try to fail the check.
const TRIES: usize = 5;

/// The least time each side of `assert_linear` should take: quicker work is
/// repeated until it takes about that long, so that it is not over within a
/// single turn of the processor.
const SPAN: Duration = Duration::from_millis(100);

/// How long `work` takes.
pub fn time(work: impl FnOnce()) -> Duration {
    let started = Instant::now();
    work();
    started.elapsed()
}

/// How long each step of some work took, kept to be printed for the
/// record (`cargo test ... -- --nocapture` shows it).
#[derive(Default)]
pub struct Steps(Vec<(&'static str, Duration)>);

impl Steps {
    /// Do `work` and note how long it took, as `what`.
    pub fn time<T>(&mut self, what: &'static str, work: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let answer = work();
        self.0.push((what, started.elapsed()));
        answer
    }
}

impl std::fmt::Display for Steps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (what, took) in &self.0 {
            writeln!(f, "  {what:<40} {took:.2?}")?;
        }
        Ok(())
    }
}

/// Check that work grows linearly with its input: `small` is the work on a
/// small input and `large` the same work on an input `factor` times
/// larger, with `factor` 10 or more.
///
/// `small` runs `factor` times for each run of `large`. On linear work the
/// two sides then do the same amount of work, so however busy the machine,
/// it slows them alike: a busy processor is shared out in turns of a few
/// milliseconds, and a short span of work can slip through between other
/// programs' turns where a long one cannot.
///
/// The growth is how much longer the large side takes than the small one:
/// about 1 for linear work, a little more where the large input falls out
/// of the processor's caches, and `factor` for quadratic work. The bound
/// sits halfway between the two on a log scale, at √factor: it allows
/// linear work √factor times its expected time, and quadratic work fails it
/// by the same margin. That is 4 times either way for a factor of 16, 3.2
/// for 10. Put another way, work with a quadratic part fails once that
/// part, on the large input, takes √factor times as long as the linear
/// part: once it makes the large run some 5 times slower (factor 16), or 4
/// times (factor 10), than linear work would be.
///
/// The two sides are timed in turn, up to `TRIES` times, and the check
/// passes as soon as one try is under the bound.
pub fn assert_linear(what: &str, factor: u32, mut small: impl FnMut(), mut large: impl FnMut()) {
    assert!(
        factor >= 10,
        "a factor under 10 leaves too little between linear and quadratic"
    );
    // Once untimed first: the first use of a reader can build tables, and
    // the first large tree takes memory from the system. Neither is the
    // work being measured.
    small();
    // Once more to see how long a large run will take, about, and so how
    // many times quick work must be repeated to last `SPAN`.
    let large_run = time(&mut small) * factor;
    let runs = (SPAN.as_secs_f64() / large_run.as_secs_f64()).ceil().clamp(1.0, 1000.0) as u32;
    let bound = f64::from(factor).sqrt();
    let mut tries = Vec::new();
    for _ in 0..TRIES {
        let small_side = time(|| {
            for _ in 0..runs * factor {
                small();
            }
        });
        let large_side = time(|| {
            for _ in 0..runs {
                large();
            }
        });
        let growth = large_side.as_secs_f64() / small_side.as_secs_f64();
        tries.push(format!("{growth:.2} ({small_side:.2?} small, {large_side:.2?} large)"));
        if growth < bound {
            eprintln!("{what}: growth {} (bound {bound:.1})", tries.join(", then "));
            return;
        }
    }
    panic!(
        "{what}: {factor} times the input took more than {bound:.1} times as long per byte, \
         as quadratic work would; growth at each try: {}",
        tries.join(", ")
    );
}

/// How many times longer reading every prefix of a text may take than
/// reading as many bytes as whole texts. From 1.1 to 2.7 is usual: the
/// fixed cost of a read weighs more on a short prefix, up to twice as much,
/// and a half-typed text can take a little more work than a whole one.
const PREFIX_BOUND: f64 = 10.0;

/// How long reading every prefix may take in all before it is compared
/// with reading whole texts. Quicker than that it cannot stall an editor,
/// and is too short to compare reliably on a busy machine (see below).
const PREFIX_FLOOR: Duration = Duration::from_secs(1);

/// Read every prefix of each of `texts` with `read`, as an editor shows
/// the text being typed, and check that the prefixes take about as long as
/// reading as many bytes of whole texts.
///
/// A text of n characters has n + 1 prefixes, half the text each on
/// average, so they hold as many bytes as the whole text read (n + 1) / 2
/// times, and a reader linear in its input reads both in about the same
/// time. Each text's prefixes are read, then the whole text that many
/// times, and the two are timed. Summed over the texts, the prefixes may
/// take up to `PREFIX_BOUND` times as long as the whole texts. A reader
/// that stalls on half-typed text, say by searching back through all of it
/// at each token, takes many times longer and fails, once the prefixes take
/// more than `PREFIX_FLOOR` in all. How reads grow with the length of a
/// whole text is checked elsewhere, by `assert_linear` on huge statements.
///
/// Why as many bytes again, and a floor: a busy machine stops a reader now
/// and then to let others run, and a read is slowed only when such a stop
/// lands in it. Both sides have to take long enough for many stops to land
/// in each, or a quiet moment for one side could make it look several times
/// quicker than the other.
pub fn read_every_prefix(what: &str, texts: &[&str], mut read: impl FnMut(&str)) {
    let mut prefixes = Duration::ZERO;
    let mut wholes = Duration::ZERO;
    for text in texts {
        let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).chain([text.len()]).collect();
        prefixes += time(|| {
            for &end in &ends {
                read(&text[..end]);
            }
        });
        wholes += time(|| {
            for _ in 0..ends.len().div_ceil(2) {
                read(text);
            }
        });
    }
    let ratio = prefixes.as_secs_f64() / wholes.as_secs_f64();
    eprintln!("{what}: every prefix read in {prefixes:.2?}, {ratio:.2} times as long as whole texts");
    assert!(
        prefixes < PREFIX_FLOOR || ratio < PREFIX_BOUND,
        "{what}: reading every prefix took {prefixes:.2?}, {ratio:.1} times the {wholes:.2?} \
         reading as many bytes of whole texts took, where the bound is {PREFIX_BOUND}"
    );
}
