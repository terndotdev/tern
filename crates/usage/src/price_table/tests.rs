use serde_json::json;

use super::*;
use crate::price_form::RateField::{CacheRead, CacheWrite, Input, Output};

fn priced_model(model: &str) -> Row {
    let mut row = Row::new(model);
    row.rates.set(Input, " 1,25 ".to_owned());
    row.rates.set(Output, "2e1".to_owned());
    row
}

fn mapped(model: &str, alias: &str) -> Row {
    let mut row = Row::new(model);
    row.alias = alias.to_owned();
    row
}

#[test]
fn rates_accept_decimals_and_exponents_and_keep_explicit_zero() {
    let mut row = priced_model(" new-model ");
    row.rates.set(CacheRead, "0".to_owned());
    let patch = changes(&UsageModelPrices::default(), &[row]).unwrap();
    let wire = serde_json::to_value(patch).unwrap();
    assert_eq!(
        wire,
        json!({"usagePriceOverrides": {"new-model": {
            "inputCostPerMillionTokens": 1.25,
            "outputCostPerMillionTokens": 20.0,
            "cacheReadCostPerMillionTokens": 0.0
        }}})
    );
}

#[test]
fn blank_models_and_duplicate_ids_are_rejected_after_trimming() {
    let draft = [
        priced_model(" \u{feff} "),
        priced_model(" model"),
        mapped("model  ", "replacement"),
    ];
    assert_eq!(
        changes(&UsageModelPrices::default(), &draft),
        Err(BTreeMap::from([
            (0, RowError::ModelRequired),
            (1, RowError::DuplicateModel),
            (2, RowError::DuplicateModel),
        ]))
    );
}

#[test]
fn missing_and_invalid_rates_name_the_field() {
    let saved = UsageModelPrices::default();
    let mut row = priced_model("model");
    row.rates.set(Output, " ".to_owned());
    assert_eq!(
        changes(&saved, &[row]),
        Err(BTreeMap::from([(
            0,
            RowError::Rate(RateError::Required(Output))
        )]))
    );
    for raw in ["1,2.3", "no", "NaN", "-1", "+4", "0x10", "1e900"] {
        let mut row = priced_model("model");
        row.rates.set(CacheWrite, raw.to_owned());
        assert_eq!(
            changes(&saved, &[row]),
            Err(BTreeMap::from([(
                0,
                RowError::Rate(RateError::Invalid(CacheWrite))
            )]))
        );
    }
}

#[test]
fn cycles_are_checked_against_the_final_table_including_saved_links() {
    let saved = UsageModelPrices {
        usage_model_aliases: BTreeMap::from([("b".to_owned(), "a".to_owned())]),
        ..UsageModelPrices::default()
    };
    let mut draft = rows(&saved);
    draft.push(mapped("a", "b"));
    draft.push(mapped("self", "self"));
    assert_eq!(
        changes(&saved, &draft),
        Err(BTreeMap::from([
            (0, RowError::MappingCycle),
            (1, RowError::MappingCycle),
            (2, RowError::MappingCycle),
        ]))
    );
    draft.pop();
    draft[0].alias.clear();
    assert_eq!(
        serde_json::to_value(changes(&saved, &draft).unwrap()).unwrap(),
        json!({"usageModelAliases": {"a": "b", "b": null}})
    );
}

fn saved() -> UsageModelPrices {
    serde_json::from_value(json!({
        "usagePriceOverrides": {
            "model": {"inputCostPerMillionTokens": 9007199254740993u64,
                      "outputCostPerMillionTokens": 2}
        },
        "usageModelAliases": {"alias": "model", "model": "third"}
    }))
    .unwrap()
}

#[test]
fn unchanged_rows_send_nothing_and_reset_only_the_chosen_model() {
    let saved = saved();
    let mut draft = rows(&saved);
    assert_eq!(
        changes(&saved, &draft),
        Ok(UsageModelPricesPatch::default())
    );

    draft[1].reset = true;
    assert_eq!(
        serde_json::to_value(changes(&saved, &draft).unwrap()).unwrap(),
        json!({"usagePriceOverrides": {"model": null}, "usageModelAliases": {"model": null}})
    );
}

#[test]
fn switching_between_a_price_and_a_mapping_clears_the_previous_choice() {
    let saved = saved();
    let mut draft = rows(&saved);
    draft[0].alias.clear();
    draft[0].rates = priced_model("alias").rates;
    draft[1].alias = "other".to_owned();
    let patch = changes(&saved, &draft).unwrap();
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        json!({
            "usagePriceOverrides": {
                "alias": {"inputCostPerMillionTokens": 1.25, "outputCostPerMillionTokens": 20.0},
                "model": null
            },
            "usageModelAliases": {"alias": null, "model": "other"}
        })
    );
}

#[test]
fn editing_one_rate_preserves_other_saved_numbers() {
    let saved = saved();
    let mut draft = rows(&saved);
    draft[1].alias.clear();
    draft[1].rates.set(Output, "3".to_owned());
    let patch = changes(&saved, &draft).unwrap();
    let price = patch
        .usage_price_overrides
        .unwrap()
        .remove("model")
        .flatten()
        .unwrap();
    assert_eq!(
        price.input_cost_per_million_tokens.as_u64(),
        Some(9007199254740993)
    );
    assert_eq!(price.output_cost_per_million_tokens.as_f64(), Some(3.));
}

#[test]
fn a_servers_patch_never_includes_rows_from_another_servers_snapshot() {
    let a = saved();
    let mut b = UsageModelPrices::default();
    b.usage_price_overrides.insert(
        "model".to_owned(),
        priced_model("model").rates.parse(None).unwrap(),
    );
    let mut b_rows = rows(&b);
    b_rows[0].reset = true;
    assert_eq!(changes(&a, &rows(&a)), Ok(UsageModelPricesPatch::default()));
    assert_eq!(
        serde_json::to_value(changes(&b, &b_rows).unwrap()).unwrap(),
        json!({"usagePriceOverrides": {"model": null}})
    );
}
