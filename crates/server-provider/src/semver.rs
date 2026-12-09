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
}
