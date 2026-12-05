//! Version ranges, as in xepress's plugin.json: ">=8.2", ">8.1 <9", "^8.3", "8.2" (= >=8.2), "a || b".
//! Versions compare number by number (8.2 = 8.2.0); a suffix like -dev comes before the version itself.

use std::cmp::Ordering;

pub fn valid(range: &str) -> bool {
    let range = range.trim();
    !range.is_empty() && range.len() <= 100 && alternatives(range).iter().all(|alt| alt.iter().all(|c| parse(c).is_some()))
}

pub fn satisfies(version: &str, range: &str) -> bool {
    if range.trim().is_empty() {
        return true;
    }
    if !valid(range) {
        return false;
    }
    alternatives(range).iter().any(|alt| alt.iter().all(|c| holds(version, c)))
}

pub fn compare(a: &str, b: &str) -> Ordering {
    let (an, asuf) = split(a);
    let (bn, bsuf) = split(b);
    for i in 0..an.len().max(bn.len()).max(3) {
        let x = an.get(i).copied().unwrap_or(0);
        let y = bn.get(i).copied().unwrap_or(0);
        if x != y {
            return x.cmp(&y);
        }
    }
    match (asuf.is_empty(), bsuf.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => asuf.cmp(&bsuf),
    }
}

fn split(v: &str) -> (Vec<u64>, String) {
    let v = v.trim().trim_start_matches('v');
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let nums = v[..end].split('.').filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect();
    (nums, v[end..].to_string())
}

fn alternatives(range: &str) -> Vec<Vec<String>> {
    range
        .split("||")
        .map(|part| {
            let mut joined = part.trim().to_string();
            for op in [">=", "<=", ">", "<", "=", "^"] {
                joined = joined.replace(&format!("{op} "), op);
            }
            joined.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>()
        })
        .map(|v| if v.is_empty() { vec![String::new()] } else { v })
        .collect()
}

fn parse(constraint: &str) -> Option<(&str, &str)> {
    let op = [">=", "<=", ">", "<", "=", "^"].into_iter().find(|op| constraint.starts_with(op)).unwrap_or("");
    let version = &constraint[op.len()..];
    let v = version.trim_start_matches('v');
    let (nums, rest) = v.split_at(v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len()));
    let parts: Vec<&str> = nums.split('.').collect();
    let ok = !nums.is_empty()
        && parts.len() <= 3
        && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        && (rest.is_empty() || (rest.starts_with('-') && rest.len() > 1 && rest[1..].chars().all(|c| c.is_ascii_alphanumeric() || c == '.')));
    ok.then_some((op, version))
}

fn holds(version: &str, constraint: &str) -> bool {
    let Some((op, target)) = parse(constraint) else { return false };
    let cmp = compare(version, target);
    match op {
        ">" => cmp == Ordering::Greater,
        "<" => cmp == Ordering::Less,
        "<=" => cmp != Ordering::Greater,
        "=" => cmp == Ordering::Equal,
        "^" => cmp != Ordering::Less && compare(version, &caret(target)) == Ordering::Less,
        _ => cmp != Ordering::Less,
    }
}

/// The first version ^x.y.z no longer allows: the next major, or for 0.x the next minor.
fn caret(v: &str) -> String {
    let (n, _) = split(v);
    let (a, b, c) = (n.first().copied().unwrap_or(0), n.get(1).copied().unwrap_or(0), n.get(2).copied().unwrap_or(0));
    if a > 0 {
        format!("{}.0.0", a + 1)
    } else if b > 0 {
        format!("0.{}.0", b + 1)
    } else {
        format!("0.0.{}", c + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert!(satisfies("8.3.6", ">=8.2"));
        assert!(!satisfies("8.1.0", ">=8.2"));
        assert!(satisfies("8.3.6", "^8.2"));
        assert!(!satisfies("9.0.0", "^8.2"));
        assert!(satisfies("8.3.6", ">=8.2 <8.4"));
        assert!(satisfies("8.4.1", "8.4"));
        assert!(satisfies("7.4.0", "^7.4 || ^8.2"));
        assert!(!satisfies("8.0.0", "^7.4 || >=8.2"));
        assert!(satisfies("8.3.0", ">= 8.3"));
        assert!(!satisfies("8.4.0-dev", ">=8.4"));
        assert!(satisfies("8.3.6", ""));
        assert!(!valid("eight"));
        assert!(!valid(">=8.2 <"));
        assert_eq!(compare("8.3", "8.3.0"), Ordering::Equal);
    }
}
