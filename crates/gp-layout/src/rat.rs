//! Exact rational arithmetic for beat onsets.
//!
//! The reference implementation (`analysis/tools/beat_spacing.py`) uses Python's
//! `fractions.Fraction`; onsets are compared for equality and sorted, so floating
//! point would give wrong grids (0.1+0.2 style drift) and wrong beat counts. This
//! module is the same idea in `i64`: always reduced, denominator positive, the
//! sign carried by the numerator — exactly `Fraction`'s canonical form, so
//! `Display` produces the same strings the Python reference writes into its JSON
//! (`"3/2"`, `"4"`).

use std::cmp::Ordering;
use std::fmt;

fn gcd(a: i64, b: i64) -> i64 {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    if a == 0 {
        1
    } else {
        a
    }
}

/// A reduced rational number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rat {
    num: i64,
    den: i64,
}

impl Default for Rat {
    /// `Rat::ZERO` — a derived `Default` would be 0/0, which is not a rational.
    fn default() -> Self {
        Rat::ZERO
    }
}

impl Rat {
    pub const ZERO: Rat = Rat { num: 0, den: 1 };
    pub const ONE: Rat = Rat { num: 1, den: 1 };

    /// Build a reduced rational. `den` must not be zero; the sign moves to `num`.
    pub fn new(num: i64, den: i64) -> Self {
        assert!(den != 0, "Rat denominator must not be zero");
        let g = if den < 0 { -gcd(num, den) } else { gcd(num, den) };
        Rat {
            num: num / g,
            den: den / g,
        }
    }

    pub fn from_i64(n: i64) -> Self {
        Rat { num: n, den: 1 }
    }

    pub fn num(self) -> i64 {
        self.num
    }

    pub fn den(self) -> i64 {
        self.den
    }

    pub fn is_zero(self) -> bool {
        self.num == 0
    }

    pub fn add(self, o: Rat) -> Rat {
        let g = gcd(self.den, o.den);
        let l = self.den / g * o.den;
        let n = self.num * (o.den / g) + o.num * (self.den / g);
        Rat::new(n, l)
    }

    pub fn sub(self, o: Rat) -> Rat {
        self.add(Rat::new(-o.num, o.den))
    }

    pub fn mul(self, o: Rat) -> Rat {
        Rat::new(self.num * o.num, self.den * o.den)
    }

    pub fn div(self, o: Rat) -> Rat {
        assert!(o.num != 0, "Rat division by zero");
        Rat::new(self.num * o.den, self.den * o.num)
    }

    /// `self` raised to a real power — only used for the `gap^rp` spacing law.
    pub fn powf(self, p: f64) -> f64 {
        self.to_f64().powf(p)
    }

    pub fn to_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Parse `"3/2"` / `"4"` / `"-1/2"` (the strings `Display` emits).
    pub fn parse(s: &str) -> Option<Rat> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        match s.split_once('/') {
            Some((n, d)) => {
                let num: i64 = n.trim().parse().ok()?;
                let den: i64 = d.trim().parse().ok()?;
                if den == 0 {
                    return None;
                }
                Some(Rat::new(num, den))
            }
            None => s.parse::<i64>().ok().map(Rat::from_i64),
        }
    }
}

impl PartialOrd for Rat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Rat {
    fn cmp(&self, other: &Self) -> Ordering {
        // Cross-multiply in i128: dens are positive, so the comparison survives.
        let l = self.num as i128 * other.den as i128;
        let r = other.num as i128 * self.den as i128;
        l.cmp(&r)
    }
}

impl fmt::Display for Rat {
    /// `Fraction.__str__`: an integer stays bare, otherwise `num/den`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den == 1 {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduction_and_sign() {
        assert_eq!(Rat::new(2, 4), Rat::new(1, 2));
        assert_eq!(Rat::new(1, -2), Rat::new(-1, 2));
        assert_eq!(Rat::new(-2, -4), Rat::new(1, 2));
        assert_eq!(Rat::new(0, -7), Rat::ZERO);
        assert_eq!(Rat::new(6, 3).to_string(), "2");
        assert_eq!(Rat::new(3, 6).to_string(), "1/2");
        assert_eq!(Rat::new(-3, 6).to_string(), "-1/2");
    }

    #[test]
    fn arithmetic_matches_fractions() {
        let a = Rat::new(1, 3);
        let b = Rat::new(1, 6);
        assert_eq!(a.add(b), Rat::new(1, 2));
        assert_eq!(a.sub(b), Rat::new(1, 6));
        assert_eq!(a.mul(b), Rat::new(1, 18));
        assert_eq!(a.div(b), Rat::new(2, 1));
    }

    #[test]
    fn ordering_is_exact() {
        let mut v = vec![Rat::new(3, 4), Rat::new(1, 2), Rat::new(1, 4), Rat::ZERO];
        v.sort();
        assert_eq!(
            v.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
            vec!["0", "1/4", "1/2", "3/4"]
        );
        // 1/3 vs 0.333_333: the exact comparison must not be fooled by f64.
        assert!(Rat::new(1, 3) > Rat::new(333_333, 1_000_000));
    }

    #[test]
    fn parse_round_trip() {
        for s in ["0", "4", "3/2", "-1/2", "1/64"] {
            assert_eq!(Rat::parse(s).unwrap().to_string(), s);
        }
        assert_eq!(Rat::parse("1/0"), None);
        assert_eq!(Rat::parse(""), None);
    }
}
