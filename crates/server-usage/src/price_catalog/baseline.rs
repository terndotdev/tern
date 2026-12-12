//! A small offline baseline from the LiteLLM catalog revision dated 2026-12-12 UTC.
//! Includes only fields the estimator reads and representative exact model IDs.

use std::sync::LazyLock;

use serde_json::json;

use crate::pricing::RateTable;

pub(super) const SOURCE: &str = "https://raw.githubusercontent.com/BerriAI/litellm/04f1b9478b7c52c3eb44930ea54b8b4d72d74a9f/model_prices_and_context_window.json";

pub(super) static RATES: LazyLock<RateTable> = LazyLock::new(|| {
    RateTable::parse(&json!({
        "claude-opus-5-5": {
            "cache_creation_input_token_cost": 5e-06,
            "cache_creation_input_token_cost_above_1hr": 8e-06,
            "cache_read_input_token_cost": 2e-07,
            "input_cost_per_token": 4e-06,
            "output_cost_per_token": 2e-05,
            "provider_specific_entry": {
                "fast": 2
            }
        },
        "claude-sonnet-5-5": {
            "cache_creation_input_token_cost": 2.5e-06,
            "cache_creation_input_token_cost_above_1hr": 4e-06,
            "cache_read_input_token_cost": 1e-07,
            "input_cost_per_token": 2e-06,
            "output_cost_per_token": 1e-05
        },
        "gpt-5.5": {
            "cache_read_input_token_cost": 5e-07,
            "cache_read_input_token_cost_above_272k_tokens": 1e-06,
            "cache_read_input_token_cost_priority": 1.25e-06,
            "input_cost_per_token": 5e-06,
            "input_cost_per_token_above_272k_tokens": 1e-05,
            "input_cost_per_token_priority": 1.25e-05,
            "output_cost_per_token": 3e-05,
            "output_cost_per_token_above_272k_tokens": 4.5e-05,
            "output_cost_per_token_priority": 7.5e-05
        },
        "gemini-3.5-flash": {
            "cache_read_input_token_cost": 1.5e-07,
            "cache_read_input_token_cost_priority": 2.7e-07,
            "input_cost_per_token": 1.5e-06,
            "input_cost_per_token_priority": 2.7e-06,
            "output_cost_per_token": 9e-06,
            "output_cost_per_token_priority": 1.62e-05
        },
        "gemini-3-flash-preview": {
            "cache_read_input_token_cost": 5e-08,
            "cache_read_input_token_cost_priority": 9e-08,
            "input_cost_per_token": 5e-07,
            "input_cost_per_token_priority": 9e-07,
            "output_cost_per_token": 3e-06,
            "output_cost_per_token_priority": 5.4e-06
        }
    }))
});
