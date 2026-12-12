//! Text fields for custom prices in USD per million tokens.

use serde_json::Number;
use tern_protocol::usage::UsageModelPriceOverride;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateField {
    Input,
    Output,
    CacheRead,
    CacheWrite,
}

impl RateField {
    pub const ALL: [Self; 4] = [Self::Input, Self::Output, Self::CacheRead, Self::CacheWrite];

    pub fn optional(self) -> bool {
        matches!(self, Self::CacheRead | Self::CacheWrite)
    }

    fn saved(self, price: &UsageModelPriceOverride) -> Option<&Number> {
        match self {
            Self::Input => Some(&price.input_cost_per_million_tokens),
            Self::Output => Some(&price.output_cost_per_million_tokens),
            Self::CacheRead => price.cache_read_cost_per_million_tokens.as_ref(),
            Self::CacheWrite => price.cache_write_cost_per_million_tokens.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rates([String; 4]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateError {
    Required(RateField),
    Invalid(RateField),
}

impl Rates {
    pub fn from_price(price: Option<&UsageModelPriceOverride>) -> Self {
        Self(RateField::ALL.map(|field| {
            price
                .and_then(|price| field.saved(price))
                .map_or_else(String::new, |rate| {
                    if rate.as_f64() == Some(0.) {
                        "0".to_owned()
                    } else {
                        rate.to_string()
                    }
                })
        }))
    }

    pub fn get(&self, field: RateField) -> &str {
        &self.0[field as usize]
    }

    pub fn set(&mut self, field: RateField, value: String) {
        self.0[field as usize] = value;
    }

    pub fn is_blank(&self) -> bool {
        self.0.iter().all(|value| trim(value).is_empty())
    }

    pub fn parse(
        &self,
        saved: Option<&UsageModelPriceOverride>,
    ) -> Result<UsageModelPriceOverride, RateError> {
        let rate = |field| self.parse_field(field, saved);
        let [input, output, cache_read, cache_write] = RateField::ALL.map(rate);
        Ok(UsageModelPriceOverride {
            input_cost_per_million_tokens: input?.ok_or(RateError::Required(RateField::Input))?,
            output_cost_per_million_tokens: output?
                .ok_or(RateError::Required(RateField::Output))?,
            cache_read_cost_per_million_tokens: cache_read?,
            cache_write_cost_per_million_tokens: cache_write?,
        })
    }

    fn parse_field(
        &self,
        field: RateField,
        saved: Option<&UsageModelPriceOverride>,
    ) -> Result<Option<Number>, RateError> {
        let raw = trim(self.get(field));
        if raw.is_empty() {
            return if field.optional() {
                Ok(None)
            } else {
                Err(RateError::Required(field))
            };
        }
        let original = saved.and_then(|price| field.saved(price));
        let normalized = raw.replace(',', ".");
        let value = normalized
            .parse::<f64>()
            .ok()
            .filter(|value| {
                value.is_finite()
                    && *value >= 0.
                    && matches!(normalized.as_bytes().first(), Some(b'0'..=b'9' | b'.'))
            })
            .ok_or(RateError::Invalid(field))?;
        // Keep the saved JSON number if this cell still represents the same price.
        // In particular, editing a different field must not round a saved integer.
        Ok(original
            .filter(|price| price.as_f64() == Some(value))
            .cloned()
            .or_else(|| Number::from_f64(value)))
    }
}

/// The wire uses JavaScript's String.trim, which includes BOM but excludes NEL.
pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}
