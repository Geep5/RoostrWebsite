//! This device's clock, for queries that count in days: dates are stored as local midnights, so
//! the engine cuts "today" and "last month" where this device does (`zone_of` in core/query.odin).

use chrono::{Local, Offset as _, TimeZone, Utc};
use serde_json::{Value as Json, json};

const DAY_MS: i64 = 86_400_000;

/// Adds the clock (`zone`) to a query that has a filter with a range of days.
pub(crate) fn tell(body: &mut Json) {
    if counts_days(&body["filters"]) {
        body["zone"] = steps(&Local, Utc::now().timestamp_millis());
    }
}

fn counts_days(rules: &Json) -> bool {
    let day = |r: &Json| r.get("quickOption").is_some() || r.get("nested").is_some_and(counts_days);
    rules.as_array().is_some_and(|rules| rules.iter().any(day))
}

/// `[[from_ms, offset_min], ...]`: the offset five years ago, then each change until the end of
/// next year.
fn steps(zone: &impl TimeZone, now: i64) -> Json {
    let offset = |ms: i64| {
        let at = Utc.timestamp_millis_opt(ms).unwrap().naive_utc();
        zone.offset_from_utc_datetime(&at).fix().local_minus_utc() / 60
    };
    let mut at = now - 5 * 366 * DAY_MS;
    let mut last = offset(at);
    let mut steps = vec![json!([at, last])];
    while at < now + 2 * 366 * DAY_MS {
        let next = at + 7 * DAY_MS;
        let changed = offset(next);
        if changed != last {
            let (mut before, mut after) = (at, next);
            while after - before > 1 {
                let middle = before + (after - before) / 2;
                if offset(middle) == last { before = middle } else { after = middle }
            }
            steps.push(json!([after, changed]));
            last = changed;
        }
        at = next;
    }
    json!(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_that_counts_days_says_this_devices_clock() {
        let mut plain = json!({ "type": "task", "filters": [{ "key": "done", "condition": "equal", "value": true }] });
        let before = plain.clone();
        tell(&mut plain);
        assert_eq!(plain, before);
        let mut nested = json!({ "filters": [{ "operator": "or", "nested": [{ "key": "due", "condition": "equal", "quickOption": "today" }] }] });
        tell(&mut nested);
        let now = Utc::now().timestamp_millis();
        let steps = nested["zone"].as_array().unwrap();
        let current = steps.iter().rev().find(|s| s[0].as_i64().unwrap() <= now).unwrap();
        assert_eq!(current[1], crate::store::tz_offset_min());
    }
}
