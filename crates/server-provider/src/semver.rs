//! Version comparison as upstream's `packages/shared/src/semver.ts` does it.

use std::cmp::Ordering;

struct Parsed {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<String>,
}

fn is_number(segment: &str) -> bool {
    !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit())
}

/// `normalizeSemverVersion`: build metadata dropped and missing segments filled with `0`.
pub fn normalize(version: &str) -> String {
    let without_build = version.trim().split('+').next().unwrap_or_default();
    let mut parts = without_build.split('-');
    let main = parts.next().unwrap_or_default();
    let prerelease = parts.collect::<Vec<_>>().join("-");
    let mut segments: Vec<&str> = main
        .split('.')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    while !segments.is_empty() && segments.len() < 3 {
        segments.push("0");
    }
    let joined = segments.join(".");
    if prerelease.is_empty() {
        joined
    } else {
        format!("{joined}-{prerelease}")
    }
}

fn parse(value: &str) -> Option<Parsed> {
    let normalized = normalize(value);
    let normalized = normalized.strip_prefix('v').unwrap_or(&normalized);
    let mut parts = normalized.split('-');
    let main = parts.next().unwrap_or_default();
    let prerelease = parts.collect::<Vec<_>>().join("-");
    let segments: Vec<&str> = main.split('.').collect();
    let [major, minor, patch] = segments.as_slice() else {
        return None;
    };
    if !(is_number(major) && is_number(minor) && is_number(patch)) {
        return None;
    }
    Some(Parsed {
        major: major.parse().ok()?,
        minor: minor.parse().ok()?,
        patch: patch.parse().ok()?,
        prerelease: prerelease
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect(),
    })
}

/// `parseSemver(text) !== null`: whether `text` reads as a version.
pub fn is_version(text: &str) -> bool {
    parse(text).is_some()
}

fn compare_identifier(left: &str, right: &str) -> Ordering {
    match (is_number(left), is_number(right)) {
        (true, true) => {
            let left = left.trim_start_matches('0');
            let right = right.trim_start_matches('0');
            left.len().cmp(&right.len()).then_with(|| left.cmp(right))
        }
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

/// `compareSemverVersions`. Two strings that are not versions compare as text.
pub fn compare(left: &str, right: &str) -> Ordering {
    let (Some(left_parsed), Some(right_parsed)) = (parse(left), parse(right)) else {
        return left.cmp(right);
    };
    let release = (left_parsed.major, left_parsed.minor, left_parsed.patch).cmp(&(
        right_parsed.major,
        right_parsed.minor,
        right_parsed.patch,
    ));
    if release != Ordering::Equal {
        return release;
    }
    match (
        left_parsed.prerelease.is_empty(),
        right_parsed.prerelease.is_empty(),
    ) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    let length = left_parsed
        .prerelease
        .len()
        .max(right_parsed.prerelease.len());
    for index in 0..length {
        match (
            left_parsed.prerelease.get(index),
            right_parsed.prerelease.get(index),
        ) {
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(left), Some(right)) => {
                let comparison = compare_identifier(left, right);
                if comparison != Ordering::Equal {
                    return comparison;
                }
            }
        }
    }
    Ordering::Equal
}

/// A version as a range compares it: `X[.Y[.Z]]` with missing parts as 0, a prerelease or build
/// accepted and ignored.
fn release_of(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    let end = text.find(['-', '+']).unwrap_or(text.len());
    let (main, rest) = text.split_at(end);
    let valid_rest = rest.is_empty() || {
        let (prerelease, build) = match rest.find('+') {
            Some(plus) => (&rest[..plus], Some(&rest[plus + 1..])),
            None => (rest, None),
        };
        let prerelease_ok = prerelease.is_empty()
            || (prerelease.len() > 1
                && prerelease[1..]
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'));
        let build_ok = build.is_none_or(|build| {
            build.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        });
        prerelease_ok && build_ok
    };
    if !valid_rest {
        return None;
    }
    let parts: Vec<&str> = main.split('.').collect();
    if parts.is_empty() || parts.len() > 3 || !parts.iter().all(|part| is_number(part)) {
        return None;
    }
    let number = |index: usize| parts.get(index).map_or(Some(0), |part| part.parse().ok());
    Some((number(0)?, number(1)?, number(2)?))
}

/// One comparator of a range: its operator, and its target with which parts were written.
fn comparator(text: &str) -> Option<(&str, (u64, u64, u64), usize)> {
    let operator = ["^", ">=", "<=", ">", "<", "="]
        .into_iter()
        .find(|operator| text.starts_with(operator))
        .unwrap_or("");
    let target = text[operator.len()..].trim_start();
    let target = target.strip_prefix('v').unwrap_or(target);
    let parts: Vec<&str> = target.split('.').collect();
    if parts.is_empty() || parts.len() > 3 || !parts.iter().all(|part| is_number(part)) {
        return None;
    }
    let number = |index: usize| parts.get(index).map_or(Some(0), |part| part.parse().ok());
    let operator = if operator.is_empty() { "=" } else { operator };
    Some((operator, (number(0)?, number(1)?, number(2)?), parts.len()))
}

/// `satisfiesSemverRange`: whether `version` is in `range`, groups joined by `||` and the
/// comparators of a group (`^ >= > <= < =`) all holding. Versions compare on `X.Y.Z` only.
pub fn satisfies(version: &str, range: &str) -> bool {
    let Some(version) = release_of(version) else {
        return false;
    };
    range.split("||").any(|group| {
        // An operator written apart from its version belongs to it.
        let mut comparators: Vec<String> = Vec::new();
        let mut pending: Option<String> = None;
        for token in group.split_whitespace() {
            let joined = match pending.take() {
                Some(operator) if token.starts_with(|c: char| c == 'v' || c.is_ascii_digit()) => {
                    format!("{operator}{token}")
                }
                Some(operator) => {
                    comparators.push(operator);
                    token.to_owned()
                }
                None => token.to_owned(),
            };
            if matches!(joined.as_str(), "^" | ">=" | ">" | "<=" | "<" | "=") {
                pending = Some(joined);
            } else {
                comparators.push(joined);
            }
        }
        comparators.extend(pending);
        !comparators.is_empty()
            && comparators.iter().all(|text| {
                let Some((operator, target, written)) = comparator(text) else {
                    return false;
                };
                let compared = version.cmp(&target);
                match operator {
                    "^" => {
                        if compared == Ordering::Less {
                            false
                        } else if target.0 > 0 || written < 2 {
                            version.0 == target.0
                        } else if target.1 > 0 || written < 3 {
                            version.0 == 0 && version.1 == target.1
                        } else {
                            version.0 == 0 && version.1 == 0 && version.2 == target.2
                        }
                    }
                    ">=" => compared != Ordering::Less,
                    ">" => compared == Ordering::Greater,
                    "<=" => compared != Ordering::Greater,
                    "<" => compared == Ordering::Less,
                    _ => compared == Ordering::Equal,
                }
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_release_then_prerelease() {
        assert_eq!(compare("2.1.280", "2.1.111"), Ordering::Greater);
        assert_eq!(compare("2.1", "2.1.0"), Ordering::Equal);
        assert_eq!(compare("v2.1.0+build", "2.1.0"), Ordering::Equal);
        assert_eq!(compare("2.1.0-beta.2", "2.1.0"), Ordering::Less);
        assert_eq!(compare("2.1.0-beta.10", "2.1.0-beta.9"), Ordering::Greater);
        assert_eq!(compare("2.1.0-1", "2.1.0-alpha"), Ordering::Less);
    }

    #[test]
    fn ranges_hold_when_every_comparator_of_a_group_does() {
        assert!(satisfies("0.1.13", ">=0.0.44"));
        assert!(satisfies("1.5.12", ">=1.5.0 <2"));
        assert!(!satisfies("2.0.0", ">=1.5.0 <2"));
        assert!(satisfies("0.149.3", ">= 0.149.0 < 0.156.0"));
        assert!(satisfies("1.2.0-beta.1+build", "<1.2.1"));
        assert!(satisfies("3.0.0", "<1 || >=3"));
        assert!(satisfies("1.9.0", "^1.2"));
        assert!(!satisfies("2.0.0", "^1.2"));
        assert!(satisfies("0.2.9", "^0.2.3"));
        assert!(!satisfies("0.3.0", "^0.2.3"));
        assert!(!satisfies("0.0.4", "^0.0.3"));
        assert!(!satisfies("abc", ">=0"));
        assert!(!satisfies("1.0.0", ""));
    }
}
