//! Phase 170: right-to-left text for the UI (Arabic and Hebrew text entry: player names,
//! chat, search).
//!
//! Strings stay in logical order everywhere; only drawing and measuring use the visual
//! form from [`visual`]:
//!
//! - Arabic letters are shaped to their isolated / final / initial / medial forms
//!   (Unicode Presentation Forms-B), including the lam-alef ligatures; harakat are
//!   transparent for joining.
//! - A simplified bidi pass: the paragraph direction is the first strong character's; runs
//!   of right-to-left letters are reversed, digits and Latin keep their order, neutrals
//!   take the direction of their neighbours (or the paragraph's), and brackets mirror
//!   inside right-to-left runs.
//!
//! [`caret_x`] places a caret for a logical index in the visual string.

/// Whether `c` is a strong right-to-left letter (Hebrew, Arabic and their presentation forms).
pub fn is_rtl(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Whether the string needs [`visual`] (contains a right-to-left letter).
pub fn needs_bidi(s: &str) -> bool {
    s.chars().any(is_rtl)
}

/// Visual form of a logical string.
#[derive(Debug, Clone, PartialEq)]
pub struct Visual {
    /// Shaped characters in left-to-right drawing order.
    pub chars: Vec<char>,
    /// For each visual character, the logical index of its (first) source character.
    pub map: Vec<usize>,
    /// Paragraph direction is right-to-left.
    pub rtl: bool,
}

impl Visual {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Join {
    /// Joins on both sides.
    Dual,
    /// Joins only to the preceding letter.
    Right,
    /// Does not join.
    None,
    /// Transparent (harakat).
    Transparent,
    /// Join-causing (tatweel).
    Causing,
}

/// `(isolated, final, initial, medial)` presentation forms (0 = none).
fn forms(c: char) -> Option<[u32; 4]> {
    let d = |b: u32| Some([b, b + 1, b + 2, b + 3]);
    let r = |b: u32| Some([b, b + 1, 0, 0]);
    match c as u32 {
        0x0621 => Some([0xFE80, 0, 0, 0]),
        0x0622 => r(0xFE81),
        0x0623 => r(0xFE83),
        0x0624 => r(0xFE85),
        0x0625 => r(0xFE87),
        0x0626 => d(0xFE89),
        0x0627 => r(0xFE8D),
        0x0628 => d(0xFE8F),
        0x0629 => r(0xFE93),
        0x062A => d(0xFE95),
        0x062B => d(0xFE99),
        0x062C => d(0xFE9D),
        0x062D => d(0xFEA1),
        0x062E => d(0xFEA5),
        0x062F => r(0xFEA9),
        0x0630 => r(0xFEAB),
        0x0631 => r(0xFEAD),
        0x0632 => r(0xFEAF),
        0x0633 => d(0xFEB1),
        0x0634 => d(0xFEB5),
        0x0635 => d(0xFEB9),
        0x0636 => d(0xFEBD),
        0x0637 => d(0xFEC1),
        0x0638 => d(0xFEC5),
        0x0639 => d(0xFEC9),
        0x063A => d(0xFECD),
        0x0641 => d(0xFED1),
        0x0642 => d(0xFED5),
        0x0643 => d(0xFED9),
        0x0644 => d(0xFEDD),
        0x0645 => d(0xFEE1),
        0x0646 => d(0xFEE5),
        0x0647 => d(0xFEE9),
        0x0648 => r(0xFEED),
        0x0649 => r(0xFEEF),
        0x064A => d(0xFEF1),
        _ => None,
    }
}

fn join_type(c: char) -> Join {
    match c as u32 {
        0x0640 => Join::Causing,
        0x064B..=0x065F | 0x0670 => Join::Transparent,
        _ => match forms(c) {
            Some(f) if f[2] != 0 => Join::Dual,
            Some(f) if f[1] != 0 => Join::Right,
            _ => Join::None,
        },
    }
}

/// Lam-alef ligature `(isolated, final)` for the alef following a lam.
fn lam_alef(alef: char) -> Option<(u32, u32)> {
    match alef as u32 {
        0x0622 => Some((0xFEF5, 0xFEF6)),
        0x0623 => Some((0xFEF7, 0xFEF8)),
        0x0625 => Some((0xFEF9, 0xFEFA)),
        0x0627 => Some((0xFEFB, 0xFEFC)),
        _ => None,
    }
}

/// Arabic contextual shaping in logical order: `(shaped char, logical index)`.
fn shape(chars: &[char]) -> Vec<(char, usize)> {
    let n = chars.len();
    let jt: Vec<Join> = chars.iter().map(|&c| join_type(c)).collect();
    let prev_strong = |i: usize| (0..i).rev().find(|&j| jt[j] != Join::Transparent);
    let next_strong = |i: usize| (i + 1..n).find(|&j| jt[j] != Join::Transparent);
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let c = chars[i];
        let Some(f) = forms(c) else {
            out.push((c, i));
            i += 1;
            continue;
        };
        let joins_prev = prev_strong(i).is_some_and(|p| matches!(jt[p], Join::Dual | Join::Causing)) && f[1] != 0;
        // Lam followed by an alef: one ligature glyph.
        if c == '\u{0644}'
            && let Some(nx) = next_strong(i)
            && let Some((iso, fin)) = lam_alef(chars[nx])
        {
            let g = if joins_prev { fin } else { iso };
            out.push((char::from_u32(g).unwrap_or(c), i));
            for (k, &ch) in chars.iter().enumerate().take(nx).skip(i + 1) {
                out.push((ch, k));
            }
            i = nx + 1;
            continue;
        }
        let joins_next = matches!(jt[i], Join::Dual)
            && next_strong(i).is_some_and(|q| matches!(jt[q], Join::Dual | Join::Right | Join::Causing));
        let g = match (joins_prev, joins_next) {
            (true, true) => f[3],
            (true, false) => f[1],
            (false, true) => f[2],
            (false, false) => f[0],
        };
        out.push((char::from_u32(g).filter(|_| g != 0).unwrap_or(c), i));
        i += 1;
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    L,
    R,
    N,
}

fn dir_of(c: char) -> Dir {
    if is_rtl(c) && join_type(c) != Join::Transparent {
        Dir::R
    } else if c.is_alphanumeric() {
        Dir::L
    } else if is_rtl(c) {
        // Harakat follow their base letter.
        Dir::R
    } else {
        Dir::N
    }
}

fn mirror(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        _ => c,
    }
}

/// The visual (drawing) form of a logical string.
pub fn visual(s: &str) -> Visual {
    let chars: Vec<char> = s.chars().collect();
    let shaped = shape(&chars);
    let dirs: Vec<Dir> = shaped.iter().map(|(c, _)| dir_of(*c)).collect();
    let rtl = dirs.iter().find(|d| **d != Dir::N) == Some(&Dir::R);
    let para = if rtl { Dir::R } else { Dir::L };
    // Resolve neutrals: same strong direction on both sides, else the paragraph's.
    let mut res = dirs.clone();
    for i in 0..res.len() {
        if res[i] != Dir::N {
            continue;
        }
        let before = dirs[..i].iter().rev().find(|d| **d != Dir::N).copied().unwrap_or(para);
        let after = dirs[i + 1..].iter().find(|d| **d != Dir::N).copied().unwrap_or(para);
        res[i] = if before == after { before } else { para };
    }
    // Runs of one direction.
    let mut runs: Vec<(Dir, Vec<(char, usize)>)> = Vec::new();
    for (k, &(c, li)) in shaped.iter().enumerate() {
        match runs.last_mut() {
            Some((d, v)) if *d == res[k] => v.push((c, li)),
            _ => runs.push((res[k], vec![(c, li)])),
        }
    }
    if rtl {
        runs.reverse();
    }
    let (mut out, mut map) = (Vec::with_capacity(shaped.len()), Vec::with_capacity(shaped.len()));
    for (d, mut v) in runs {
        if d == Dir::R {
            v.reverse();
            for (c, li) in v {
                out.push(mirror(c));
                map.push(li);
            }
        } else {
            for (c, li) in v {
                out.push(c);
                map.push(li);
            }
        }
    }
    Visual { chars: out, map, rtl }
}

/// X offset (from the start of the drawn visual string) of a caret before logical character
/// `index` (`index == len` places it after the last character). `width(a..b)` measures the
/// visual characters `a..b`.
pub fn caret_x(v: &Visual, logical: &[char], index: usize, width: &dyn Fn(usize, usize) -> f32) -> f32 {
    let n = v.chars.len();
    if n == 0 {
        return 0.0;
    }
    let pos_of = |li: usize| v.map.iter().position(|&m| m == li).or_else(|| v.map.iter().position(|&m| m > li));
    if index < logical.len()
        && let Some(p) = pos_of(index)
    {
        // Before an RTL letter means at its right edge.
        return if is_rtl(logical[index]) { width(0, p + 1) } else { width(0, p) };
    }
    // After the last character: next to the last logical character.
    let last = logical.len().saturating_sub(1);
    match pos_of(last) {
        Some(p) if is_rtl(logical[last]) || v.rtl && dir_of(logical[last]) == Dir::N => width(0, p),
        Some(p) => width(0, p + 1),
        None => width(0, n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(v: &Visual) -> Vec<u32> {
        v.chars.iter().map(|&c| c as u32).collect()
    }

    #[test]
    fn arabic_is_shaped_and_reversed() {
        // "سلام" (seen lam alef meem): seen initial, lam-alef final ligature, meem isolated.
        let v = visual("سلام");
        assert!(v.rtl);
        assert_eq!(hex(&v), vec![0xFEE1, 0xFEFC, 0xFEB3], "visual order is right to left");
        assert_eq!(v.map, vec![3, 1, 0]);
        // "بيت": beh initial, yeh medial, teh final.
        assert_eq!(hex(&visual("بيت")), vec![0xFE96, 0xFEF4, 0xFE91]);
    }

    #[test]
    fn digits_and_latin_keep_their_order_inside_rtl() {
        let v = visual("لاعب 42");
        assert!(v.rtl);
        let t = v.text();
        assert!(t.starts_with("42"), "number stays left-to-right at the visual start: {t:?}");
        let v = visual("Player مرحبا (1)");
        assert!(!v.rtl, "first strong letter is Latin");
        assert!(v.text().starts_with("Player "));
        assert!(!needs_bidi("Commander"));
        assert!(needs_bidi("قائد"));
    }

    #[test]
    fn caret_moves_left_while_typing_arabic() {
        let s = "قائد";
        let logical: Vec<char> = s.chars().collect();
        let v = visual(s);
        let w = |a: usize, b: usize| (b - a) as f32 * 10.0;
        let xs: Vec<f32> = (0..=logical.len()).map(|i| caret_x(&v, &logical, i, &w)).collect();
        assert_eq!(xs[0], 40.0, "start of an RTL paragraph is its right edge: {xs:?}");
        assert!(xs.windows(2).all(|p| p[1] < p[0]), "each typed letter moves the caret left: {xs:?}");
        assert_eq!(*xs.last().unwrap(), 0.0);
    }
}
