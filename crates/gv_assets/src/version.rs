//! Package versions and version requirements (a small, dependency-free subset of Cargo's
//! semver rules).
//!
//! - Versions: `MAJOR[.MINOR[.PATCH]]` with an optional `-pre`/`+build` suffix. Missing parts
//!   are 0. Suffixes are kept for display and ignored in comparisons.
//! - Requirements: comma-separated comparators, all must match (`">=0.2, <0.4"`).
//!   `*` any · `=1.2` same major.minor · `>1.2` · `>=1.2` · `<2` · `<=1.2` · `~1.2` (>=1.2.0,
//!   <1.3.0) · `^1.2` or bare `1.2` (>=1.2.0, <2.0.0; for 0.x the minor is the breaking part).
use std::{cmp::Ordering, fmt};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// `-pre` / `+build` suffix as written (not used for ordering).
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
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        self.triple().cmp(&o.triple())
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
    fn matches(&self, x: &Version) -> bool {
        let (a, b, c) = (self.v.major, self.v.minor, self.v.patch);
        let xt = x.triple();
        match self.op {
            Op::Exact => match self.parts {
                1 => x.major == a,
                2 => x.major == a && x.minor == b,
                _ => xt == (a, b, c),
            },
            Op::Gt => match self.parts {
                1 => x.major > a,
                2 => (x.major, x.minor) > (a, b),
                _ => xt > (a, b, c),
            },
            Op::Ge => xt >= (a, b, c),
            Op::Lt => xt < (a, b, c),
            Op::Le => match self.parts {
                1 => x.major <= a,
                2 => (x.major, x.minor) <= (a, b),
                _ => xt <= (a, b, c),
            },
            Op::Tilde => match self.parts {
                1 => x.major == a,
                _ => xt >= (a, b, c) && x.major == a && x.minor == b,
            },
            Op::Caret => {
                if xt < (a, b, c) {
                    return false;
                }
                if a > 0 || self.parts == 1 {
                    x.major == a
                } else if b > 0 || self.parts == 2 {
                    x.major == 0 && x.minor == b
                } else {
                    xt == (0, 0, c)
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
}
