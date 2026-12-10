//! The order upstream lists things in: `localeCompare` for names, and the providers' own order
//! (`orderProviderSnapshots` in `providerStatusCache.ts`).

use std::cmp::Ordering;

use serde_json::Value;

/// `String.prototype.localeCompare` as far as tern's names need it: letters compare without
/// their case first, then a lowercase letter before its capital, then the text itself.
///
/// ICU's root collation also weighs punctuation and accents differently from their code
/// points; names that differ only there may order differently from upstream's.
pub fn locale_compare(left: &str, right: &str) -> Ordering {
    let folded = |text: &str| text.to_lowercase();
    folded(left)
        .cmp(&folded(right))
        .then_with(|| {
            // On a tie without case, a lowercase letter comes first.
            for (left, right) in left.chars().zip(right.chars()) {
                if left != right {
                    return match (left.is_lowercase(), right.is_lowercase()) {
                        (true, false) => Ordering::Less,
                        (false, true) => Ordering::Greater,
                        _ => left.cmp(&right),
                    };
                }
            }
            Ordering::Equal
        })
        .then_with(|| left.cmp(right))
}

/// Where a driver's providers come in the list.
fn driver_rank(driver: &str) -> usize {
    const ORDER: [&str; 8] = [
        "codex",
        "claudeAgent",
        "cursor",
        "grok",
        "opencode",
        "antigravity",
        "fx",
        "kiro",
    ];
    ORDER
        .iter()
        .position(|known| *known == driver)
        .unwrap_or(ORDER.len())
}

/// `orderProviderSnapshots`: by driver, then display name, then instance id.
pub fn order_providers(providers: &mut [Value]) {
    let field = |provider: &Value, key: &str| -> String {
        provider[key].as_str().unwrap_or_default().to_owned()
    };
    providers.sort_by(|left, right| {
        let (left_driver, right_driver) = (field(left, "driver"), field(right, "driver"));
        driver_rank(&left_driver)
            .cmp(&driver_rank(&right_driver))
            .then_with(|| locale_compare(&left_driver, &right_driver))
            .then_with(|| locale_compare(&field(left, "displayName"), &field(right, "displayName")))
            .then_with(|| locale_compare(&field(left, "instanceId"), &field(right, "instanceId")))
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_compare_without_case_first() {
        assert_eq!(locale_compare("b", "C"), Ordering::Less);
        assert_eq!(locale_compare("a", "A"), Ordering::Less);
        assert_eq!(locale_compare("Work", "work"), Ordering::Greater);
        assert_eq!(locale_compare("same", "same"), Ordering::Equal);
    }

    #[test]
    fn providers_list_codex_then_claude_then_the_rest_by_name() {
        let mut providers = vec![
            json!({ "driver": "antigravity", "instanceId": "antigravity" }),
            json!({ "driver": "claudeAgent", "instanceId": "work", "displayName": "work" }),
            json!({ "driver": "acpRegistry", "instanceId": "devReplay" }),
            json!({ "driver": "claudeAgent", "instanceId": "claudeAgent", "displayName": "Claude" }),
            json!({ "driver": "codex", "instanceId": "codex" }),
        ];
        order_providers(&mut providers);
        let ids: Vec<&str> = providers
            .iter()
            .map(|provider| provider["instanceId"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["codex", "claudeAgent", "work", "antigravity", "devReplay"]
        );
    }
}
