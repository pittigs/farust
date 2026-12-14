//! Phase 182: platform-independent transcendental maths for everything that runs inside the
//! simulation (today: the Lua VM's `math.*` library and the `^` operator, see `lua_vm.rs`).
//!
//! `f64::sin`, `f64::exp`, `f64::powf` and friends call the platform C maths library. Those
//! functions are not correctly rounded, so glibc, musl, the Windows CRT and Apple's libm give
//! different last bits for the same input (Phase 114 measured glibc against musl on this
//! machine: sin, cos, tan, atan, atan2, exp and pow differ). A map script that feeds such a
//! value into game state would desync players on different systems.
//!
//! The functions here are a vendored copy of the FreeBSD msun / musl algorithms as ported to
//! Rust by the `libm` crate, version 0.2.15 (MIT; see `LICENSE-libm.txt` next to this file and
//! the Sun copyright notices kept in each source file). They use only IEEE-754 `+ - * /`,
//! `sqrt`, integer and bit operations, which are correctly rounded or exact on every target
//! Rust supports for this game (x86_64 and aarch64; Linux, Windows, macOS), and Rust never
//! contracts `a * b + c` into a fused multiply-add, whatever `-C target-cpu` says. So the
//! results are the same bits everywhere.
//!
//! Why vendored rather than a `libm` dependency: the source is fixed in this repository, so a
//! crate update can never change simulation results silently, and Cargo feature unification
//! (another crate enabling `libm`'s `arch` paths) cannot reach it. The copy differs from the
//! crate only in plumbing: helpers (`floor`, `scalbn`, word access) are local, indexing is
//! bounds-checked, the x87-only code is dropped, and `rem_pio2_large` uses its 66-entry 2/pi
//! table on every target (the 690-entry one on 64-bit hosts only adds digits for quad
//! precision; double precision reads the same entries). The known-answer tests in
//! `tests.rs` pin exact output bits, so any change to these files that moves a result fails.
//!
//! Every public function returns the canonical quiet NaN (`0x7ff8000000000000`) for any NaN
//! result: the sign and payload of a NaN produced by `0.0 / 0.0` differ between x86 and ARM.
//!
//! A change to any result here changes what scripts compute, so it needs a `RULES_VERSION`
//! bump (CONTRIBUTING.md).

// The upstream code keeps C-style names, constants and casts; keep it close to the source so
// it can be compared line by line.
#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::excessive_precision,
    clippy::approx_constant,
    unused_assignments,
    non_upper_case_globals
)]

/// Evaluates an expression whose only purpose upstream is to raise a floating-point flag; the
/// value is returned so the x87 "round to storage" idiom would also work.
macro_rules! force_eval {
    ($e:expr) => {
        ::core::hint::black_box($e)
    };
}

/// Upstream's unchecked indexing helper, made bounds-checked.
macro_rules! i {
    ($array:expr, $index:expr) => {
        $array[$index]
    };
    ($array:expr, $index:expr, = , $rhs:expr) => {
        $array[$index] = $rhs;
    };
    ($array:expr, $index:expr, -= , $rhs:expr) => {
        $array[$index] -= $rhs;
    };
    ($array:expr, $index:expr, += , $rhs:expr) => {
        $array[$index] += $rhs;
    };
    ($array:expr, $index:expr, &= , $rhs:expr) => {
        $array[$index] &= $rhs;
    };
    ($array:expr, $index:expr, == , $rhs:expr) => {
        $array[$index] == $rhs
    };
}

macro_rules! div {
    ($a:expr, $b:expr) => {
        $a / $b
    };
}

mod atan;
mod atan2;
mod cos;
mod exp;
mod k_cos;
mod k_sin;
mod k_tan;
mod log;
mod pow;
mod rem_pio2;
mod rem_pio2_large;
mod sin;
mod tan;

#[cfg(test)]
mod tests;

use k_cos::k_cos;
use k_sin::k_sin;
use k_tan::k_tan;
use rem_pio2::rem_pio2;
use rem_pio2_large::rem_pio2_large;

/// The one NaN every function here returns.
pub const CANONICAL_NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);

#[inline]
fn canon(x: f64) -> f64 {
    if x.is_nan() { CANONICAL_NAN } else { x }
}

/// Sine of `x` (radians).
pub fn sin(x: f64) -> f64 {
    canon(sin::sin(x))
}

/// Cosine of `x` (radians).
pub fn cos(x: f64) -> f64 {
    canon(cos::cos(x))
}

/// Tangent of `x` (radians).
pub fn tan(x: f64) -> f64 {
    canon(tan::tan(x))
}

/// Arc tangent of `x`, in `[-pi/2, pi/2]`.
pub fn atan(x: f64) -> f64 {
    canon(atan::atan(x))
}

/// Arc tangent of `y / x` using the signs of both for the quadrant, in `[-pi, pi]`.
pub fn atan2(y: f64, x: f64) -> f64 {
    canon(atan2::atan2(y, x))
}

/// Natural logarithm of `x`.
pub fn ln(x: f64) -> f64 {
    canon(log::log(x))
}

/// `e` raised to `x`.
pub fn exp(x: f64) -> f64 {
    canon(exp::exp(x))
}

/// `x` raised to `y` (C99 `pow` special cases: `pow(x, 0) = 1` even for NaN `x`, ...).
pub fn pow(x: f64, y: f64) -> f64 {
    canon(pow::pow(x, y))
}

// ---------------------------------------------------------------------------
// Local helpers (upstream: `libm::{floor, scalbn, fabs, sqrt}` and the word accessors)
// ---------------------------------------------------------------------------

/// Exact `floor`, by bit manipulation (no call into the C library on targets without a
/// rounding instruction).
fn floor(x: f64) -> f64 {
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32 - 0x3ff;
    if e >= 52 {
        return x; // already integral, or Inf / NaN
    }
    let neg = bits >> 63 != 0;
    if e < 0 {
        // |x| < 1
        if bits << 1 == 0 {
            return x; // +-0
        }
        return if neg { -1.0 } else { 0.0 };
    }
    let m = 0x000f_ffff_ffff_ffffu64 >> e;
    if bits & m == 0 {
        return x;
    }
    if neg { f64::from_bits((bits + m) & !m) } else { f64::from_bits(bits & !m) }
}

/// `x * 2^n`, correctly rounded (musl `scalbn`).
fn scalbn(x: f64, mut n: i32) -> f64 {
    let x1p1023 = f64::from_bits(0x7fe0_0000_0000_0000); // 2^1023
    let x1p53 = f64::from_bits(0x4340_0000_0000_0000); // 2^53
    let x1p_1022 = f64::from_bits(0x0010_0000_0000_0000); // 2^-1022
    let mut y = x;
    if n > 1023 {
        y *= x1p1023;
        n -= 1023;
        if n > 1023 {
            y *= x1p1023;
            n -= 1023;
            if n > 1023 {
                n = 1023;
            }
        }
    } else if n < -1022 {
        // Keep the final n below -53 to avoid double rounding in the subnormal range.
        y *= x1p_1022 * x1p53;
        n += 1022 - 53;
        if n < -1022 {
            y *= x1p_1022 * x1p53;
            n += 1022 - 53;
            if n < -1022 {
                n = -1022;
            }
        }
    }
    y * f64::from_bits(((0x3ff + n) as u64) << 52)
}

#[inline]
fn fabs(x: f64) -> f64 {
    x.abs()
}

/// IEEE-754 square root: correctly rounded on every target.
#[inline]
fn sqrt(x: f64) -> f64 {
    x.sqrt()
}

#[inline]
fn get_high_word(x: f64) -> u32 {
    (x.to_bits() >> 32) as u32
}

#[inline]
fn with_set_high_word(f: f64, hi: u32) -> f64 {
    let mut tmp = f.to_bits();
    tmp &= 0x0000_0000_ffff_ffff;
    tmp |= (hi as u64) << 32;
    f64::from_bits(tmp)
}

#[inline]
fn with_set_low_word(f: f64, lo: u32) -> f64 {
    let mut tmp = f.to_bits();
    tmp &= 0xffff_ffff_0000_0000;
    tmp |= lo as u64;
    f64::from_bits(tmp)
}
