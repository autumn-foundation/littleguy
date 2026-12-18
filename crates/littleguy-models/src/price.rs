//! The price of one Claude call, from our own rate table (ADR
//! `the-cache-is-measured-and-priced`).
//!
//! The engine prices a call from its `TokenUsage` alone. That usage holds
//! one count of cache writes, and a one-hour write costs more than a
//! five-minute write. So littleguy keeps its own table, with both write
//! rates, and the Claude adapter prices each call with the exact split of
//! its response.

use autumn_harvest_agent::TokenUsage;

/// The rates of one model, in billionths of a US dollar per token.
///
/// A price of `$4` per million tokens is `4_000` here, so a cache read of
/// `$0.20` per million tokens is a whole number: `200`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rates {
    /// One uncached prompt token.
    pub input: u64,
    /// One output token.
    pub output: u64,
    /// One prompt token read from the cache.
    pub cache_read: u64,
    /// One prompt token written to the cache for five minutes.
    pub write_5m: u64,
    /// One prompt token written to the cache for an hour.
    pub write_1h: u64,
}

impl Rates {
    /// The rates of a model with `input`, `output` and `cache_read`. A
    /// five-minute write costs 1.25 times the input, and a one-hour write
    /// twice.
    const fn claude(input: u64, output: u64, cache_read: u64) -> Self {
        Self {
            input,
            output,
            cache_read,
            write_5m: input * 5 / 4,
            write_1h: input * 2,
        }
    }
}

/// The cache writes of one call, by how long the cache keeps them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheWrites {
    /// Prompt tokens written for five minutes.
    pub five_minutes: u32,
    /// Prompt tokens written for an hour.
    pub one_hour: u32,
}

/// The token counts of one call: input, output, cache reads and cache
/// writes. The engine asks for the cost of a call by its usage alone, so
/// an adapter keeps the cost of each recent call under this key.
pub type UsageKey = (u32, u32, u32, u32);

/// The token counts of `usage`, as a key.
#[must_use]
pub const fn usage_key(usage: &TokenUsage) -> UsageKey {
    (
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
    )
}

/// The name of `model` with no settings and no date: the part before the
/// first `+`, with a trailing `-YYYYMMDD` cut off.
#[must_use]
pub fn bare(model: &str) -> &str {
    let name = model.split('+').next().unwrap_or(model);
    match name.rsplit_once('-') {
        Some((head, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => name,
    }
}

/// The rates of `model`, or `None` when the table does not know it.
///
/// The table matches the bare name, so a model id with settings, such as
/// `claude-opus-5-5+effort=high`, gets the rates of its model.
#[must_use]
pub fn rates(model: &str) -> Option<Rates> {
    let rates = match bare(model) {
        "claude-opus-5-5" => Rates::claude(4_000, 20_000, 200),
        "claude-opus-5" => Rates::claude(5_000, 25_000, 500),
        "claude-sonnet-5-5" => Rates::claude(2_000, 10_000, 100),
        "claude-fable-5-2" => Rates::claude(8_000, 40_000, 200),
        _ => return None,
    };
    Some(rates)
}

/// The cost of one call with `usage` at `rates`, in millionths of a US
/// dollar.
///
/// `usage.input_tokens` holds the whole prompt, and the cache counts are
/// parts of it. `writes.one_hour` of the writes cost the one-hour rate, and
/// the rest of `usage.cache_write_tokens` the five-minute rate. The cost
/// rounds to the nearest millionth. The math saturates, so no count
/// underflows or overflows.
#[must_use]
pub fn cost_usd_micros(rates: Rates, usage: &TokenUsage, writes: CacheWrites) -> u64 {
    let one_hour = writes.one_hour.min(usage.cache_write_tokens);
    let five_minutes = usage.cache_write_tokens.saturating_sub(one_hour);
    let uncached = usage
        .input_tokens
        .saturating_sub(usage.cache_read_tokens)
        .saturating_sub(usage.cache_write_tokens);
    let part = |tokens: u32, rate: u64| u128::from(tokens).saturating_mul(u128::from(rate));
    let nanos = part(uncached, rates.input)
        .saturating_add(part(usage.cache_read_tokens, rates.cache_read))
        .saturating_add(part(five_minutes, rates.write_5m))
        .saturating_add(part(one_hour, rates.write_1h))
        .saturating_add(part(usage.output_tokens, rates.output));
    u64::try_from(nanos.saturating_add(500) / 1_000).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opus 5.5 usage with each kind of token.
    fn usage() -> TokenUsage {
        TokenUsage {
            input_tokens: 2_000 + 25_000 + 11_000,
            output_tokens: 1_000,
            cache_read_tokens: 25_000,
            cache_write_tokens: 11_000,
        }
    }

    #[test]
    fn each_part_of_an_opus_call_has_its_own_rate() {
        let rates = rates("claude-opus-5-5").unwrap();
        let writes = CacheWrites {
            five_minutes: 3_000,
            one_hour: 8_000,
        };
        // Input 8000, read 5000, 5m write 15000, 1h write 64000, output
        // 20000.
        assert_eq!(cost_usd_micros(rates, &usage(), writes), 112_000);
    }

    #[test]
    fn writes_with_no_split_cost_the_five_minute_rate() {
        let rates = rates("claude-opus-5-5").unwrap();
        // 11000 writes at $5 per million tokens is 55000.
        assert_eq!(
            cost_usd_micros(rates, &usage(), CacheWrites::default()),
            8_000 + 5_000 + 55_000 + 20_000
        );
    }

    #[test]
    fn the_table_holds_each_model_littleguy_runs() {
        let opus = rates("claude-opus-5-5").unwrap();
        assert_eq!((opus.write_5m, opus.write_1h), (5_000, 8_000));
        let sonnet = rates("claude-sonnet-5-5").unwrap();
        assert_eq!(
            (sonnet.input, sonnet.output, sonnet.cache_read),
            (2_000, 10_000, 100)
        );
        assert_eq!((sonnet.write_5m, sonnet.write_1h), (2_500, 4_000));
        let fable = rates("claude-fable-5-2").unwrap();
        assert_eq!(
            (fable.input, fable.output, fable.cache_read),
            (8_000, 40_000, 200)
        );
        let opus_5 = rates("claude-opus-5").unwrap();
        assert_eq!(
            (opus_5.input, opus_5.output, opus_5.cache_read),
            (5_000, 25_000, 500)
        );
    }

    #[test]
    fn an_unknown_model_has_no_price() {
        assert_eq!(rates("claude-haiku-9"), None);
        assert_eq!(rates("gpt-test"), None);
        assert_eq!(rates(""), None);
    }

    #[test]
    fn an_id_with_settings_or_a_date_gets_the_rates_of_its_model() {
        let opus = rates("claude-opus-5-5");
        assert_eq!(rates("claude-opus-5-5+effort=high+fallbacks=default"), opus);
        assert_eq!(rates("claude-opus-5-5-20261101"), opus);
        assert_eq!(bare("claude-opus-5"), "claude-opus-5");
        assert_eq!(bare("claude-opus-5-5"), "claude-opus-5-5");
    }

    #[test]
    fn the_math_never_underflows_or_overflows() {
        let rates = rates("claude-opus-5-5").unwrap();
        // More cache tokens than input tokens prices no uncached input.
        let odd = TokenUsage {
            input_tokens: 1,
            output_tokens: 0,
            cache_read_tokens: 10,
            cache_write_tokens: 10,
        };
        let split = CacheWrites {
            five_minutes: 0,
            one_hour: u32::MAX,
        };
        assert_eq!(cost_usd_micros(rates, &odd, split), 2 + 80);
        let max = TokenUsage {
            input_tokens: u32::MAX,
            output_tokens: u32::MAX,
            cache_read_tokens: u32::MAX,
            cache_write_tokens: u32::MAX,
        };
        assert!(cost_usd_micros(rates, &max, split) > 0);
        let huge = Rates {
            input: u64::MAX,
            output: u64::MAX,
            cache_read: u64::MAX,
            write_5m: u64::MAX,
            write_1h: u64::MAX,
        };
        assert_eq!(cost_usd_micros(huge, &max, split), u64::MAX);
    }
}
