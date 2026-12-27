//! Changing a repeat: a draft of its rule, what each choice does to it, and when it would run.

use chrono::{Datelike as _, Local, NaiveDate, TimeZone as _};
use roostr_core::repeat::{
    DAY, DAY_MINUTES, RepeatDraft, after_next, draft_slots, fit_more, ordinal_of, slotted, sod, sorted_times,
};
use roostr_core::{RepeatFreq, RepeatRule};

/// Types with no Repeat. Queries, collections and types repeat: their run
/// hands the agent what they hold.
pub const NO_REPEAT: &[&str] = &["channel", "chat", "relation", "template", "agent", "tool"];

/// Local midnight of a calendar day as unix ms.
fn local_midnight_ms(date: NaiveDate) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).expect("midnight");
    Local.from_local_datetime(&naive).earliest().map_or_else(|| naive.and_utc().timestamp_millis(), |d| d.timestamp_millis())
}

/// The local calendar day of a unix ms.
pub fn date_of(ms: i64) -> NaiveDate {
    Local.timestamp_millis_opt(ms).earliest().map_or_else(|| Local::now().date_naive(), |d| d.date_naive())
}

pub const FREQS: [RepeatFreq; 6] = [
    RepeatFreq::Minute,
    RepeatFreq::Hour,
    RepeatFreq::Day,
    RepeatFreq::Week,
    RepeatFreq::Month,
    RepeatFreq::Year,
];

pub fn freq_word(freq: RepeatFreq, plural: bool) -> String {
    let w = roostr_core::repeat::freq_name(freq);
    if plural {
        format!("{w}s")
    } else {
        w.to_string()
    }
}

/// The units a quiet timer waits in.
pub const AFTER_FREQS: [RepeatFreq; 3] = [RepeatFreq::Minute, RepeatFreq::Hour, RepeatFreq::Day];

/// The largest interval: hourly calendar rules stay within a day; a wait does not.
pub fn max_interval(freq: RepeatFreq, after: bool) -> u32 {
    if freq == RepeatFreq::Hour && !after {
        23
    } else {
        999
    }
}

pub fn weekday(ms: i64) -> u8 {
    date_of(ms).weekday().num_days_from_sunday() as u8
}

/// "Sat, Oct 18, 9:00 AM" (`toLocaleString` weekday/month short, day, hour, 2-digit minute).
pub fn fmt_long(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map_or_else(String::new, |d| {
            d.format("%a, %b %-d, %-I:%M %p").to_string()
        })
}

pub fn hhmm(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// "HH:MM" as minutes after midnight, or None while incomplete.
pub fn minutes_of(value: &str) -> Option<u32> {
    let (h, m) = value.trim().split_once(':')?;
    let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Local midnight `n` days after local midnight `ms`: the half day of slack absorbs a DST hour.
fn add_days(ms: i64, n: i64) -> i64 {
    sod(ms + n * DAY + DAY / 2)
}

fn add_months(ms: i64, n: i64, day: u32) -> i64 {
    let d = date_of(ms);
    let idx = d.year() as i64 * 12 + d.month0() as i64 + n;
    let (y, m) = (idx.div_euclid(12) as i32, idx.rem_euclid(12) as u32 + 1);
    let last = last_day(y, m);
    local_midnight_ms(NaiveDate::from_ymd_opt(y, m, day.min(last)).expect("valid"))
}

fn last_day(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|f| f.pred_opt())
        .map_or(31, |l| l.day())
}

/// "2nd Tuesday" of the month containing `ms`; ordinal 5 = last.
fn nth_weekday(ms: i64, wd: u8, ordinal: usize) -> i64 {
    let d = date_of(ms);
    if ordinal == 5 {
        let mut day = NaiveDate::from_ymd_opt(d.year(), d.month(), last_day(d.year(), d.month()))
            .expect("valid");
        while day.weekday().num_days_from_sunday() as u8 != wd {
            day = day.pred_opt().expect("valid");
        }
        return local_midnight_ms(day);
    }
    let mut day = NaiveDate::from_ymd_opt(d.year(), d.month(), 1).expect("valid");
    while day.weekday().num_days_from_sunday() as u8 != wd {
        day = day.succ_opt().expect("valid");
    }
    local_midnight_ms(day + chrono::Duration::days(7 * (ordinal as i64 - 1)))
}

/// Whether the rule runs on the local day starting at `ms`.
fn day_fits(d: &RepeatDraft, ms: i64) -> bool {
    if d.freq.is_sub_daily() {
        return d.weekdays.is_empty() || d.weekdays.contains(&weekday(ms));
    }
    d.freq != RepeatFreq::Week || d.weekdays.contains(&weekday(ms))
}

/// Next occurrence day strictly after `from` (preview only; the engine computes `next`).
fn step_from(d: &RepeatDraft, from: i64) -> i64 {
    // Each period its own times: every period is a candidate.
    let interval = if slotted(d) { 1 } else { d.interval };
    let d = &RepeatDraft {
        interval,
        ..d.clone()
    };
    match d.freq {
        RepeatFreq::Minute | RepeatFreq::Hour => {
            let mut cur = add_days(from, 1);
            for _ in 0..7 {
                if day_fits(d, cur) {
                    break;
                }
                cur = add_days(cur, 1);
            }
            cur
        }
        RepeatFreq::Day => add_days(from, d.interval as i64),
        RepeatFreq::Week => {
            let days = if d.weekdays.is_empty() {
                vec![weekday(d.anchor)]
            } else {
                d.weekdays.clone()
            };
            let week_start = |ms: i64| add_days(ms, -(weekday(ms) as i64));
            let w0 = week_start(d.anchor);
            let mut cur = add_days(from, 1);
            for _ in 0..400 {
                let weeks = ((week_start(cur) - w0) as f64 / (7 * DAY) as f64).round() as i64;
                if weeks % d.interval as i64 == 0 && days.contains(&weekday(cur)) {
                    return cur;
                }
                cur = add_days(cur, 1);
            }
            cur
        }
        RepeatFreq::Month => {
            if d.monthly == "weekday" {
                let m = add_months(from, d.interval as i64, 1);
                return nth_weekday(m, weekday(d.anchor), ordinal_of(d.anchor));
            }
            add_months(from, d.interval as i64, date_of(d.anchor).day())
        }
        RepeatFreq::Year => {
            let f = date_of(from);
            let y = f.year() + d.interval as i32;
            let date = NaiveDate::from_ymd_opt(y, f.month(), f.day())
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(y, 3, 1).expect("valid"));
            local_midnight_ms(date)
        }
    }
}

/// Which period of the cycle the day `ms` is in (0 = the anchor's).
fn period_of(d: &RepeatDraft, ms: i64) -> usize {
    let (a, b) = (date_of(d.anchor), date_of(ms));
    let periods = match d.freq {
        RepeatFreq::Week => {
            let start =
                |x: NaiveDate| x - chrono::Days::new(x.weekday().num_days_from_sunday() as u64);
            (start(b) - start(a)).num_days() / 7
        }
        RepeatFreq::Month => {
            (b.year() as i64 * 12 + b.month() as i64) - (a.year() as i64 * 12 + a.month() as i64)
        }
        RepeatFreq::Year => (b.year() - a.year()) as i64,
        _ => (b - a).num_days(),
    };
    periods.rem_euclid(d.interval.max(1) as i64) as usize
}

/// The occurrence times on the day `ms` (none: its period is off).
fn day_times(d: &RepeatDraft, ms: i64) -> Vec<u32> {
    if !d.freq.is_sub_daily() {
        return match period_of(d, ms) {
            k if k > 0 && slotted(d) => sorted_times(&d.more[k - 1]),
            _ => sorted_times(&d.times),
        };
    }
    let [from, until] = d.window.unwrap_or([0, DAY_MINUTES - 1]);
    let period = d.interval * if d.freq == RepeatFreq::Hour { 60 } else { 1 };
    (from..=until).step_by(period.max(1) as usize).collect()
}

/// The next five occurrences from now; a quiet timer's one next run, the wait
/// after the newest message (`last_message`) or now, whichever is later.
pub fn preview(d: &RepeatDraft, last_message: i64) -> Vec<i64> {
    let now = chrono::Utc::now().timestamp_millis();
    if d.after {
        return vec![after_next(d, last_message.max(now))];
    }
    let mut out = Vec::new();
    let mut day = if day_fits(d, d.anchor) {
        d.anchor
    } else {
        step_from(d, d.anchor)
    };
    for _ in 0..400 {
        if out.len() >= 5 {
            break;
        }
        let date = date_of(day);
        for t in &day_times(d, day) {
            let naive = date.and_hms_opt(t / 60, t % 60, 0).expect("valid time");
            let at = Local
                .from_local_datetime(&naive)
                .earliest()
                .map_or(0, |x| x.timestamp_millis());
            if out.len() < 5 && at > now {
                out.push(at);
            }
        }
        day = step_from(d, day);
    }
    out
}

pub fn same_rule(a: &RepeatDraft, b: &RepeatDraft) -> bool {
    let mut aw = a.weekdays.clone();
    let mut bw = b.weekdays.clone();
    aw.sort_unstable();
    bw.sort_unstable();
    a.freq == b.freq
        && a.interval == b.interval
        && a.monthly == b.monthly
        && a.anchor == b.anchor
        && sorted_times(&a.times) == sorted_times(&b.times)
        && draft_slots(a) == draft_slots(b)
        && a.window == b.window
        && a.after == b.after
        && aw == bw
}

pub fn seed() -> RepeatDraft {
    let anchor = sod(chrono::Utc::now().timestamp_millis());
    RepeatDraft {
        freq: RepeatFreq::Week,
        interval: 1,
        weekdays: vec![weekday(anchor)],
        monthly: "date".into(),
        anchor,
        times: vec![9 * 60],
        more: Vec::new(),
        window: None,
        after: false,
    }
}

pub fn set_freq(d: &mut RepeatDraft, freq: RepeatFreq) {
    if freq.is_sub_daily() != d.freq.is_sub_daily() {
        d.weekdays = if freq.is_sub_daily() { vec![] } else { vec![weekday(d.anchor)] };
    }
    d.freq = freq;
    d.interval = d.interval.min(max_interval(freq, d.after));
    // One slot of times per period of the cycle.
    fit_more(d);
}

pub fn set_interval(d: &mut RepeatDraft, interval: u32) {
    d.interval = interval.clamp(1, max_interval(d.freq, d.after));
    fit_more(d);
}

/// On a schedule, or a quiet timer after the last message: the wait keeps a minute, hour or day
/// unit (a day from a longer calendar unit).
pub fn set_after(d: &mut RepeatDraft, after: bool) {
    if after == d.after {
        return;
    }
    d.after = after;
    if after {
        if !AFTER_FREQS.contains(&d.freq) {
            d.freq = RepeatFreq::Day;
        }
        d.weekdays.clear();
    } else {
        d.weekdays = if d.freq.is_sub_daily() { vec![] } else { vec![weekday(d.anchor)] };
        if d.freq == RepeatFreq::Day && d.times.is_empty() {
            d.times = vec![9 * 60];
        }
    }
    set_freq(d, d.freq);
}

pub fn set_anchor(d: &mut RepeatDraft, next: i64) {
    if d.freq == RepeatFreq::Week && d.weekdays == [weekday(d.anchor)] {
        d.weekdays = vec![weekday(next)];
    }
    d.anchor = next;
}

pub fn toggle_weekday(d: &mut RepeatDraft, day: u8) {
    if d.weekdays.contains(&day) {
        d.weekdays.retain(|x| *x != day);
    } else {
        d.weekdays.push(day);
    }
    if d.weekdays.is_empty() && d.freq == RepeatFreq::Week {
        d.weekdays = vec![day];
    }
}

/// Period `k`'s times: 0 the first (the plain rule's), then Day 2 ….
pub fn slot_mut(d: &mut RepeatDraft, k: usize) -> Option<&mut Vec<u32>> {
    if k == 0 { Some(&mut d.times) } else { d.more.get_mut(k - 1) }
}

pub fn add_time(d: &mut RepeatDraft, k: usize) {
    // An empty period starts at the first period's time (9:00 by default).
    let first = d.times.first().copied().unwrap_or(9 * 60);
    let Some(slot) = slot_mut(d, k) else { return };
    let mut t = slot.last().map_or(first, |last| (last + 60) % DAY_MINUTES);
    for _ in 0..24 {
        if !slot.contains(&t) {
            break;
        }
        t = (t + 60) % DAY_MINUTES;
    }
    slot.push(t);
}

pub fn remove_time(d: &mut RepeatDraft, k: usize, i: usize) {
    if let Some(slot) = slot_mut(d, k)
        && i < slot.len()
    {
        slot.remove(i);
    }
}

/// Why the draft can't be saved, "" when it can.
pub fn invalid(d: &RepeatDraft) -> &'static str {
    match d.window {
        Some([a, b]) if (d.freq.is_sub_daily() || d.after) && a > b => "The window ends before it starts.",
        _ if d.after => "",
        _ if !d.freq.is_sub_daily() && d.times.is_empty() && !slotted(d) => "Give at least one period a time.",
        _ => "",
    }
}

/// The rule a draft says, in this device's time zone.
pub fn rule_of(d: &RepeatDraft) -> RepeatRule {
    let tz = iana_time_zone::get_timezone().unwrap_or_default();
    if d.after {
        return RepeatRule {
            freq: d.freq,
            interval: d.interval,
            weekdays: vec![],
            monthly: d.monthly.clone(),
            times: vec![],
            slots: vec![],
            window: d.window,
            tz,
            anchor_ms: None,
            after: true,
        };
    }
    let sub = d.freq.is_sub_daily();
    RepeatRule {
        freq: d.freq,
        interval: d.interval,
        weekdays: if d.freq == RepeatFreq::Week || sub { d.weekdays.clone() } else { vec![] },
        monthly: d.monthly.clone(),
        // With slots, the times are their union (the engine checks it).
        times: if sub { vec![] } else { sorted_times(&[d.times.clone(), d.more.concat()].concat()) },
        slots: if sub { vec![] } else { draft_slots(d) },
        window: if sub { d.window } else { None },
        tz,
        // Noon, so the engine lands on the same wall-clock day across DST.
        anchor_ms: Some(d.anchor + DAY / 2),
        after: false,
    }
}
