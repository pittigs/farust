//! Phase 228: the two groups of AI gates in the test suite.
//!
//! - **Plays by the rules** ([`ai_rule!`]): replays reproduce their final hash, 1 thread
//!   plays like N threads, games end, the AI never wins by breaking the sim. A failure is a
//!   defect. These are never re-pinned.
//! - **Strength bands** ([`rate`], [`count`], [`value`]): win counts, climb rates, how often
//!   the AI uses a mechanic. Rules and AI changes move them legitimately, so every bar lives
//!   in one file, `tests/ai-bands.txt`, with the rules version, the date and the reason of its
//!   last pin. A failure names the band, its pin and how to re-pin it.
//!
//! The matrix every rules phase compares before / after is `farust ai-tune matrix`
//! (`tests/ai-matrix/rules-<N>.txt`).

use std::sync::OnceLock;

/// The pins file, compiled in so a test binary always checks the file it was built with.
const BANDS_TXT: &str = include_str!("../tests/ai-bands.txt");

/// An exact rational bound (`num / den`, `den > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ratio {
    pub num: i64,
    pub den: i64,
}

impl Ratio {
    /// `80%`, `4/15`, `11`, `-1/2` or `0.8` (decimals as exact tenths, hundredths, …).
    fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("bad bound '{s}'");
        if let Some(p) = s.strip_suffix('%') {
            let r = Self::parse(p)?;
            return Ok(Self { num: r.num, den: r.den * 100 });
        }
        if let Some((a, b)) = s.split_once('/') {
            let (num, den) = (a.parse::<i64>().map_err(|_| bad())?, b.parse::<i64>().map_err(|_| bad())?);
            return if den > 0 { Ok(Self { num, den }) } else { Err(bad()) };
        }
        if let Some((int, frac)) = s.split_once('.') {
            let den = 10i64.checked_pow(frac.len() as u32).ok_or_else(bad)?;
            let neg = int.starts_with('-');
            let i = int.parse::<i64>().map_err(|_| bad())?.abs();
            let f = frac.parse::<i64>().map_err(|_| bad())?;
            let n = i * den + f;
            return Ok(Self { num: if neg { -n } else { n }, den });
        }
        Ok(Self { num: s.parse().map_err(|_| bad())?, den: 1 })
    }

    fn f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// `num / den` compared exactly with `self` (`den > 0`).
    fn le(self, num: i64, den: i64) -> bool {
        (self.num as i128) * (den as i128) <= (num as i128) * (self.den as i128)
    }

    fn ge(self, num: i64, den: i64) -> bool {
        (self.num as i128) * (den as i128) >= (num as i128) * (self.den as i128)
    }
}

impl std::fmt::Display for Ratio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.den == 1 { write!(f, "{}", self.num) } else { write!(f, "{}/{}", self.num, self.den) }
    }
}

/// One pinned strength band.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Band {
    pub id: String,
    pub lo: Option<Ratio>,
    pub hi: Option<Ratio>,
    /// `RULES_VERSION` the band was last pinned under.
    pub rules: u32,
    pub date: String,
    pub reason: String,
}

impl Band {
    fn bounds(&self) -> String {
        let b = |r: &Option<Ratio>| r.map_or("-".to_string(), |r| r.to_string());
        format!("[{}, {}]", b(&self.lo), b(&self.hi))
    }

    fn fail(&self, what: String) -> String {
        format!(
            "[AI strength band] {}: {what} is outside {} (pinned under rules {} on {}: {}). \
             A rules or AI change may move this band: re-pin it in tests/ai-bands.txt with the \
             rules version, date and reason, and compare `farust ai-tune matrix` before / after.",
            self.id,
            self.bounds(),
            self.rules,
            self.date,
            self.reason
        )
    }
}

/// Parses the pins file: `id lo hi rules date reason…` per line, `-` for an open bound,
/// `#` comments.
pub fn parse(text: &str) -> Result<Vec<Band>, String> {
    let mut out: Vec<Band> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |e: String| format!("tests/ai-bands.txt:{}: {e}", i + 1);
        let mut it = line.split_whitespace();
        let mut field = |name: &str| it.next().ok_or_else(|| at(format!("missing {name}")));
        let id = field("id")?.to_string();
        let bound = |s: &str| if s == "-" { Ok(None) } else { Ratio::parse(s).map(Some) };
        let lo = bound(field("lo")?).map_err(at)?;
        let hi = bound(field("hi")?).map_err(at)?;
        let rules = field("rules")?.parse::<u32>().map_err(|_| at("bad rules version".into()))?;
        let date = field("date")?.to_string();
        let reason = it.collect::<Vec<_>>().join(" ");
        let d = date.as_bytes();
        if d.len() != 10 || d[4] != b'-' || d[7] != b'-' {
            return Err(at(format!("date '{date}' is not YYYY-MM-DD")));
        }
        if reason.is_empty() {
            return Err(at("every pin needs a reason".into()));
        }
        if lo.is_none() && hi.is_none() {
            return Err(at("a band needs at least one bound".into()));
        }
        if let (Some(l), Some(h)) = (lo, hi)
            && l.f64() > h.f64()
        {
            return Err(at("lo > hi".into()));
        }
        if out.iter().any(|b| b.id == id) {
            return Err(at(format!("duplicate band '{id}'")));
        }
        out.push(Band { id, lo, hi, rules, date, reason });
    }
    Ok(out)
}

/// Every pinned band.
pub fn all() -> &'static [Band] {
    static B: OnceLock<Vec<Band>> = OnceLock::new();
    B.get_or_init(|| parse(BANDS_TXT).unwrap_or_else(|e| panic!("{e}")))
}

/// The band `id` (panics if it is not pinned: every band must be in the file).
pub fn band(id: &str) -> &'static Band {
    all().iter().find(|b| b.id == id).unwrap_or_else(|| panic!("AI band '{id}' is not pinned in tests/ai-bands.txt"))
}

/// Whether `num / den` (`den > 0`) lies in band `id`, exactly.
pub fn holds(id: &str, num: i64, den: i64) -> bool {
    let b = band(id);
    assert!(den > 0, "AI band {id}: denominator {den}");
    b.lo.is_none_or(|lo| lo.le(num, den)) && b.hi.is_none_or(|hi| hi.ge(num, den))
}

/// Strength band on the rate `num / den` (`80%` pins compare exactly, like `num * 100 >= den * 80`).
pub fn rate(id: &str, num: i64, den: i64, what: &str) {
    assert!(holds(id, num, den), "{}", band(id).fail(format!("{what} = {num}/{den}")));
}

/// Strength band on a count.
pub fn count(id: &str, v: i64, what: &str) {
    assert!(holds(id, v, 1), "{}", band(id).fail(format!("{what} = {v}")));
}

/// Strength band on a measured float (bounds as decimals).
pub fn value(id: &str, v: f64, what: &str) {
    let b = band(id);
    let ok = b.lo.is_none_or(|lo| v >= lo.f64()) && b.hi.is_none_or(|hi| v <= hi.f64());
    assert!(ok, "{}", b.fail(format!("{what} = {v:.4}")));
}

/// A "plays by the rules" gate: a hard failure, never re-pinned.
#[macro_export]
macro_rules! ai_rule {
    ($cond:expr, $($arg:tt)+) => {
        assert!($cond, "[AI rule] {}", format_args!($($arg)+))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_file_parses_and_every_band_is_used_by_a_test() {
        let bands = all();
        assert!(!bands.is_empty());
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut text = String::new();
        let mut stack = vec![src];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("ai_bands.rs") {
                    text.push_str(&std::fs::read_to_string(&p).unwrap());
                }
            }
        }
        for b in bands {
            assert!(b.rules <= crate::skirmish::RULES_VERSION, "{}: pinned under a future rules version", b.id);
            assert!(text.contains(&format!("\"{}\"", b.id)), "band {} is pinned but no test checks it", b.id);
        }
    }

    #[test]
    fn bounds_compare_exactly() {
        let r = |s| Ratio::parse(s).unwrap();
        assert_eq!(r("80%"), Ratio { num: 80, den: 100 });
        assert_eq!(r("4/15"), Ratio { num: 4, den: 15 });
        assert_eq!(r("-1/2"), Ratio { num: -1, den: 2 });
        assert_eq!(r("0.25"), Ratio { num: 25, den: 100 });
        assert_eq!(r("-0.5"), Ratio { num: -5, den: 10 });
        assert!(r("80%").le(15, 18) && !r("80%").le(14, 18), "15/18 >= 80 % > 14/18");
        assert!(r("4/15").le(72, 270) && !r("4/15").le(71, 270));
        assert!(r("50%").ge(9, 18) && !r("50%").ge(10, 18));
        let text = "a 1 2 39 2026-12-13 why\n";
        assert_eq!(parse(text).unwrap()[0].hi, Some(Ratio { num: 2, den: 1 }));
        assert!(parse("a 1 2 39 2026-12-13\n").is_err(), "a pin needs a reason");
        assert!(parse("a - - 39 2026-12-13 why\n").is_err(), "a band needs a bound");
        assert!(parse("a 3 2 39 2026-12-13 why\n").is_err(), "lo > hi");
        assert!(parse("a 1 2 39 13.12.2026 why\n").is_err(), "date format");
        assert!(parse("a 1 2 39 2026-12-13 x\na 1 2 39 2026-12-13 y\n").is_err(), "duplicate");
    }
}
