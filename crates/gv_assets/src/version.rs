//! Package versions and version requirements (a small, dependency-free subset of Cargo's
//! semver rules).
//!
//! - Versions: `MAJOR[.MINOR[.PATCH]]` with an optional `-pre`/`+build` suffix. Missing parts
//!   are 0. Ordering follows semver precedence: a pre-release sorts below its release
//!   (`0.2.0-dev < 0.2.0`), pre-release identifiers compare numerically when both are numbers,
//!   numbers sort below words, and `+build` is ignored (equality agrees with the ordering).
//! - Requirements: comma-separated comparators, all must match (`">=0.2, <0.4"`).
//!   `*` any · `=1.2` same major.minor · `>1.2` · `>=1.2` · `<2` · `<=1.2` · `~1.2` (>=1.2.0,
//!   <1.3.0) · `^1.2` or bare `1.2` (>=1.2.0, <2.0.0; for 0.x the minor is the breaking part).
//!   Comparators use that precedence, so `>=0.2` and `^0.2` are *not* met by `0.2.0-dev`.
//!   Divergence from Cargo: a pre-release is not limited to comparators that name its own
//!   triple (`>=0.1` accepts `0.2.0-dev`, and `*` accepts everything), so a `-dev` engine still
//!   loads packages written for older engines.
use std::{cmp::Ordering, fmt};

#[derive(Clone, Debug)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// `-pre` / `+build` suffix as written. The `-pre` part takes part in ordering, `+build`
    /// does not.
    pub suffix: String,
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Version { major, minor, patch, suffix: String::new() }
    }
    pub fn parse(s: &str) -> Result<Self, String> {
        let (v, _) = parse_parts(s)?;
        Ok(v)
    }
    fn triple(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }
    /// Pre-release identifiers (`"rc.1"` for `1.0.0-rc.1+b5`), empty for a release.
    pub fn pre(&self) -> &str {
        let s = self.suffix.split('+').next().unwrap_or("");
        s.strip_prefix('-').unwrap_or("")
    }
}

/// Semver precedence of two pre-release strings (empty = release, which ranks highest).
fn cmp_pre(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let (mut ia, mut ib) = (a.split('.'), b.split('.'));
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let o = match (numeric(x), numeric(y)) {
                    (true, true) => {
                        let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                        x.len().cmp(&y.len()).then_with(|| x.cmp(y))
                    }
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => x.cmp(y),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

impl PartialEq for Version {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Version {}
impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        self.triple().cmp(&o.triple()).then_with(|| cmp_pre(self.pre(), o.pre()))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}{}", self.major, self.minor, self.patch, self.suffix)
    }
}

/// Parse a version, returning it and how many numeric parts were written (1..=3).
fn parse_parts(s: &str) -> Result<(Version, u8), String> {
    let t = s.trim();
    let t = t.strip_prefix('v').unwrap_or(t);
    let cut = t.find(['-', '+']).unwrap_or(t.len());
    let (nums, suffix) = t.split_at(cut);
    let parts: Vec<&str> = nums.split('.').collect();
    if nums.is_empty() || parts.len() > 3 {
        return Err(format!("bad version '{s}': expected MAJOR.MINOR.PATCH, e.g. '0.1.0'"));
    }
    let mut n = [0u64; 3];
    for (i, p) in parts.iter().enumerate() {
        n[i] = p.parse().map_err(|_| format!("bad version '{s}': '{p}' is not a number (expected e.g. '1.2.3')"))?;
    }
    Ok((Version { major: n[0], minor: n[1], patch: n[2], suffix: suffix.to_string() }, parts.len() as u8))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Exact,
    Gt,
    Ge,
    Lt,
    Le,
    Tilde,
    Caret,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Comparator {
    op: Op,
    v: Version,
    parts: u8,
}

impl Comparator {
    /// Bounds use full precedence (`x >= v` is false for `0.2.0-dev` against `0.2`).
    fn matches(&self, x: &Version) -> bool {
        let (a, b, c) = (self.v.major, self.v.minor, self.v.patch);
        let v = &self.v;
        match self.op {
            Op::Exact => match self.parts {
                1 => x.major == a,
                2 => x.major == a && x.minor == b,
                _ => x == v,
            },
            Op::Gt => match self.parts {
                1 => x.major > a,
                2 => (x.major, x.minor) > (a, b),
                _ => x > v,
            },
            Op::Ge => x >= v,
            Op::Lt => x < v,
            Op::Le => match self.parts {
                1 => x.major <= a,
                2 => (x.major, x.minor) <= (a, b),
                _ => x <= v,
            },
            Op::Tilde => match self.parts {
                1 => x.major == a,
                _ => x >= v && x.major == a && x.minor == b,
            },
            Op::Caret => {
                if x < v {
                    return false;
                }
                if a > 0 || self.parts == 1 {
                    x.major == a
                } else if b > 0 || self.parts == 2 {
                    x.major == 0 && x.minor == b
                } else {
                    x.triple() == (0, 0, c)
                }
            }
        }
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = match self.op {
            Op::Exact => "=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Tilde => "~",
            Op::Caret => "^",
        };
        let v = &self.v;
        match self.parts {
            1 => write!(f, "{op}{}", v.major),
            2 => write!(f, "{op}{}.{}", v.major, v.minor),
            _ => write!(f, "{op}{}.{}.{}", v.major, v.minor, v.patch),
        }
    }
}

/// A version requirement such as `">=0.1"`, `"^1.2"`, `"*"`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct VersionReq {
    comparators: Vec<Comparator>,
}

impl VersionReq {
    /// Matches every version.
    pub fn any() -> Self {
        VersionReq::default()
    }
    pub fn parse(s: &str) -> Result<Self, String> {
        let t = s.trim();
        if t.is_empty() || t == "*" {
            return Ok(VersionReq::any());
        }
        let mut comparators = Vec::new();
        for part in t.split(',') {
            let p = part.trim();
            let (op, rest) =
                [(">=", Op::Ge), ("<=", Op::Le), (">", Op::Gt), ("<", Op::Lt), ("=", Op::Exact), ("~", Op::Tilde), ("^", Op::Caret)]
                    .iter()
                    .find_map(|(sym, op)| p.strip_prefix(sym).map(|r| (*op, r)))
                    .unwrap_or((Op::Caret, p));
            let (v, parts) = parse_parts(rest)
                .map_err(|e| format!("bad version requirement '{s}': {e}; use e.g. '>=0.1', '^1.2', '~1.2.3', '>=0.2, <0.4' or '*'"))?;
            comparators.push(Comparator { op, v, parts });
        }
        Ok(VersionReq { comparators })
    }
    pub fn matches(&self, v: &Version) -> bool {
        self.comparators.iter().all(|c| c.matches(v))
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.comparators.is_empty() {
            return write!(f, "*");
        }
        for (i, c) in self.comparators.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{c}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(req: &str, v: &str) -> bool {
        VersionReq::parse(req).unwrap().matches(&Version::parse(v).unwrap())
    }
    #[test]
    fn versions_and_requirements() {
        assert_eq!(Version::parse("1.2").unwrap(), Version::new(1, 2, 0));
        assert_eq!(Version::parse("v0.1.0-alpha").unwrap().to_string(), "0.1.0-alpha");
        assert!(Version::parse("1.x").is_err());
        assert!(Version::parse("").is_err());
        assert!(m("*", "9.9.9"));
        assert!(m(">=0.1", "0.1.0") && m(">=0.1", "3.0.0") && !m(">=0.1", "0.0.9"));
        assert!(m("^1.2", "1.9.0") && !m("^1.2", "2.0.0") && !m("^1.2", "1.1.9"));
        assert!(m("0.3", "0.3.7") && !m("0.3", "0.4.0"), "bare = caret; 0.x minor is breaking");
        assert!(m("^0.0.3", "0.0.3") && !m("^0.0.3", "0.0.4"));
        assert!(m("~1.2.3", "1.2.9") && !m("~1.2.3", "1.3.0"));
        assert!(m("=1.2", "1.2.5") && !m("=1.2", "1.3.0"));
        assert!(m(">1.2", "1.3.0") && !m(">1.2", "1.2.9"));
        assert!(m("<=1.2", "1.2.9") && !m("<=1.2", "1.3.0"));
        assert!(m(">=0.2, <0.4", "0.3.1") && !m(">=0.2, <0.4", "0.4.0"));
        assert!(VersionReq::parse(">=abc").unwrap_err().contains("e.g."));
        assert_eq!(VersionReq::parse(">=0.2,<0.4").unwrap().to_string(), ">=0.2, <0.4");
    }

    /// gap2-14: pre-releases sort below their release, equality agrees with the ordering, and
    /// requirements use that precedence.
    #[test]
    fn pre_releases() {
        let v = |s: &str| Version::parse(s).unwrap();
        let chain =
            ["1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta", "1.0.0-beta.2", "1.0.0-beta.11", "1.0.0-rc.1", "1.0.0"];
        for w in chain.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
            assert_ne!(v(w[0]), v(w[1]));
        }
        assert!(v("1.0.0-a") != v("1.0.0-b") && v("1.0.0-a").cmp(&v("1.0.0-b")) == Ordering::Less, "Eq agrees with Ord");
        assert_eq!(v("1.0.0+build.1"), v("1.0.0+build.2"), "build metadata is ignored");
        assert_eq!(v("1.0.0-rc.1+b"), v("1.0.0-rc.1"));
        assert_eq!(v("1.0.0+b").to_string(), "1.0.0+b", "suffix kept for display");
        assert!(v("0.9.9") < v("1.0.0-alpha"));

        assert!(!m(">=0.2", "0.2.0-dev"), "a 0.2 requirement is not met by a 0.2 pre-release");
        assert!(!m("^0.2", "0.2.0-dev") && !m("0.2", "0.2.0-dev"));
        assert!(!m("^1.0", "1.0.0-alpha"));
        assert!(m(">=0.1", "0.2.0-dev"), "older requirements still accept a -dev engine");
        assert!(m("*", "0.2.0-dev"));
        assert!(m(">=0.2.0-beta", "0.2.0-dev") && !m(">=0.2.0-rc", "0.2.0-dev"));
        assert!(m("=1.2.3", "1.2.3+b") && !m("=1.2.3", "1.2.3-dev"));
        assert!(m("<1.0", "1.0.0-rc.1") && !m("<=0.9", "1.0.0-rc.1"));
    }
}
