//! What sessions spent, kept across sessions and restarts for the usage
//! overview.
//!
//! acc dates usage replayed from a log to the session's start, since logs
//! have no times. So a session's record is taken whole only the first time
//! it is seen; after that, what its total grows by is added at the time it
//! was read, and the record keeps the days it was really spent on. The
//! runtime stores the records ([`Effect::SaveUsage`]) and hands them back
//! at the next start ([`App::load_usage`]).

use acc_core::session::Session;
use acc_core::usage::{BUCKET_MS, Bucket, Spend, UsageRecord};

use crate::event::Effect;
use crate::model::App;

/// Records are written at most this often while sessions spend.
const SAVE_EVERY_MS: u64 = 30_000;
/// Records with nothing newer than this are dropped when saving.
const KEEP_MS: u64 = 90 * 24 * 60 * 60 * 1000;

fn total(r: &UsageRecord) -> Spend {
    let mut s = Spend::default();
    for b in &r.buckets {
        s.add(&b.spend);
    }
    s
}

/// What a cost grew by (never negative). The same cost added up in other
/// steps differs by a rounding error, which is not growth; real growth
/// this small counts once it has added up, as totals are compared.
fn cost_growth(now: f64, before: f64) -> f64 {
    let grown = now - before;
    if grown > 1e-9 { grown } else { 0.0 }
}

/// What `now` has that `before` hadn't (never negative).
fn growth(now: &Spend, before: &Spend) -> Spend {
    Spend {
        input_tokens: now.input_tokens.saturating_sub(before.input_tokens),
        output_tokens: now.output_tokens.saturating_sub(before.output_tokens),
        cache_read_tokens: now.cache_read_tokens.saturating_sub(before.cache_read_tokens),
        cache_write_tokens: now.cache_write_tokens.saturating_sub(before.cache_write_tokens),
        cost_usd: cost_growth(now.cost_usd, before.cost_usd),
        other_costs: now
            .other_costs
            .iter()
            .map(|(unit, &n)| {
                (
                    unit.clone(),
                    cost_growth(n, before.other_costs.get(unit).copied().unwrap_or(0.0)),
                )
            })
            .filter(|(_, n)| *n > 0.0)
            .collect(),
    }
}

/// The newest time a record says anything about.
fn newest(r: &UsageRecord) -> u64 {
    let spent = r.buckets.iter().map(|b| b.start_ms).max().unwrap_or(0);
    spent.max(r.quota_at_ms.unwrap_or(0))
}

/// Folds a session's latest record into the stored one.
pub(crate) fn fold(stored: &mut UsageRecord, latest: UsageRecord, now_ms: u64) {
    let grown = growth(&total(&latest), &total(stored));
    if !grown.is_zero() {
        let start = now_ms - now_ms % BUCKET_MS;
        match stored.buckets.iter_mut().find(|b| b.start_ms == start) {
            Some(b) => b.spend.add(&grown),
            None => {
                stored.buckets.push(Bucket {
                    start_ms: start,
                    spend: grown,
                });
                stored.buckets.sort_by_key(|b| b.start_ms);
            }
        }
    }
    if latest.quota.is_some() && latest.quota_at_ms >= stored.quota_at_ms {
        stored.quota = latest.quota;
        stored.quota_at_ms = latest.quota_at_ms;
    }
    // Records saved before acc 0.9.0 don't name the profile.
    if latest.profile.is_some() {
        stored.profile = latest.profile;
    }
}

impl App {
    /// Records kept from earlier runs, as [`Effect::SaveUsage`] wrote them.
    /// An `other_cost` field beside a record, from before acc counted
    /// other costs in its ledger, is ignored.
    pub fn load_usage(&mut self, json: &str) {
        let records: Vec<UsageRecord> = serde_json::from_str(json).unwrap_or_default();
        for r in records {
            self.usage.entry(r.session_id.clone()).or_insert(r);
        }
    }

    /// The local time zone's offset from UTC, that days are split in.
    pub fn set_utc_offset(&mut self, minutes: i32) {
        self.utc_offset_min = minutes;
    }

    /// Every record, the newest of each session.
    pub fn usage_records(&self) -> Vec<UsageRecord> {
        self.usage.values().cloned().collect()
    }

    /// Takes in what a session reported spending.
    pub(crate) fn record_usage(&mut self, session: &Session) {
        let latest = session.usage_record();
        match self.usage.get_mut(&latest.session_id) {
            Some(stored) => fold(stored, latest, self.now_ms),
            None => {
                self.usage.insert(latest.session_id.clone(), latest);
            }
        }
        self.usage_dirty = true;
    }

    /// Saves the records when they changed and it's time (or `now`).
    pub(crate) fn save_usage(&mut self, now: bool) -> Option<Effect> {
        if !self.usage_dirty || (!now && self.now_ms < self.usage_saved_ms + SAVE_EVERY_MS) {
            return None;
        }
        self.usage_dirty = false;
        self.usage_saved_ms = self.now_ms;
        let cutoff = self.now_ms.saturating_sub(KEEP_MS);
        self.usage.retain(|_, r| newest(r) >= cutoff);
        let json = serde_json::to_string(&self.usage_records()).ok()?;
        Some(Effect::SaveUsage { json })
    }
}

#[cfg(test)]
mod tests {
    use acc_core::Harness;

    use super::*;

    fn rec(buckets: &[(u64, u64)]) -> UsageRecord {
        UsageRecord {
            session_id: "s1".into(),
            harness: Harness::Claude,
            buckets: buckets
                .iter()
                .map(|&(start_ms, output_tokens)| Bucket {
                    start_ms,
                    spend: Spend {
                        output_tokens,
                        ..Spend::default()
                    },
                })
                .collect(),
            quota: None,
            profile: None,
            quota_at_ms: None,
        }
    }

    #[test]
    fn other_costs_grow_like_the_rest_and_old_files_still_load() {
        let credits = |n: f64| {
            let mut r = rec(&[(0, 10)]);
            r.buckets[0].spend.other_costs.insert("AI Credits".into(), n);
            r
        };
        let mut stored = credits(2.0);
        fold(&mut stored, credits(5.5), BUCKET_MS);
        assert_eq!(total(&stored).other_costs["AI Credits"], 5.5);
        assert_eq!(stored.buckets[1].spend.other_costs["AI Credits"], 3.5);

        // usage.json as an earlier chameleon wrote it, a total beside the record.
        let old = r#"[{"session_id":"s1","harness":"claude","buckets":[],
            "other_cost":{"cost":{"amount":2.0,"currency":"AI Credits"},"at_ms":5}}]"#;
        let mut a = App::new(crate::config::Config::default(), "test");
        a.load_usage(old);
        assert_eq!(a.usage_records().len(), 1);
    }

    #[test]
    fn rounding_between_the_same_costs_is_not_growth() {
        let costs = |amounts: &[f64]| {
            let mut r = rec(&vec![(0, 0); amounts.len()]);
            for (b, &n) in r.buckets.iter_mut().zip(amounts) {
                b.spend.cost_usd = n;
                b.spend.other_costs.insert("AI Credits".into(), n);
            }
            r
        };
        // The same 0.6, added up in other steps: 0.1 + 0.2 + 0.3 > 0.6.
        let mut stored = costs(&[0.6]);
        fold(&mut stored, costs(&[0.1, 0.2, 0.3]), BUCKET_MS);
        assert_eq!(stored, costs(&[0.6]));
    }

    #[test]
    fn tiny_real_growth_counts_once_it_has_added_up() {
        let cost = |n: f64| {
            let mut r = rec(&[(0, 0)]);
            r.buckets[0].spend.cost_usd = n;
            r
        };
        let mut stored = cost(1.0);
        // Too small to tell from rounding: nothing added, and nothing lost,
        // as the next read is compared with the stored total.
        fold(&mut stored, cost(1.0 + 5e-10), BUCKET_MS);
        assert_eq!(stored.buckets.len(), 1);
        fold(&mut stored, cost(1.0 + 2e-9), BUCKET_MS);
        assert_eq!(stored.buckets.len(), 2);
        assert!((total(&stored).cost_usd - (1.0 + 2e-9)).abs() < 1e-15);
        // A lower total (a unit gone, or a reset) never takes anything back.
        let mut credits = rec(&[(0, 0)]);
        credits.buckets[0]
            .spend
            .other_costs
            .insert("AI Credits".into(), 4.0);
        let before = credits.clone();
        fold(&mut credits, rec(&[(0, 0)]), BUCKET_MS);
        assert_eq!(credits, before);
    }

    #[test]
    fn the_newest_quota_is_kept() {
        let quota = |plan: &str, at: u64| {
            let mut r = rec(&[(0, 10)]);
            r.quota = Some(acc_core::event::Quota {
                plan: Some(plan.into()),
                ..Default::default()
            });
            r.quota_at_ms = Some(at);
            r
        };
        let plan = |r: &UsageRecord| r.quota.as_ref().and_then(|q| q.plan.clone());
        let mut stored = quota("pro", 5);
        fold(&mut stored, quota("max", 9), BUCKET_MS);
        assert_eq!((plan(&stored), stored.quota_at_ms), (Some("max".into()), Some(9)));
        // An older reading, or none, leaves it.
        fold(&mut stored, quota("pro", 7), BUCKET_MS);
        fold(&mut stored, rec(&[(0, 10)]), BUCKET_MS);
        assert_eq!((plan(&stored), stored.quota_at_ms), (Some("max".into()), Some(9)));
    }

    #[test]
    fn a_record_from_before_profiles_learns_its_sessions() {
        let mut stored = rec(&[(0, 10)]);
        let mut latest = rec(&[(0, 10)]);
        latest.profile = Some("work".into());
        fold(&mut stored, latest, BUCKET_MS);
        assert_eq!(stored.profile.as_deref(), Some("work"));
    }

    #[test]
    fn saving_drops_old_records_and_keeps_recent_ones() {
        let now = 2 * KEEP_MS;
        let mut a = App::new(crate::config::Config::default(), "test");
        a.now_ms = now;
        for (id, at) in [("old", 0), ("recent", now)] {
            let mut r = rec(&[(at, 10)]);
            r.session_id = id.into();
            r.buckets[0].spend.other_costs.insert("AI Credits".into(), 2.0);
            a.usage.insert(id.into(), r);
        }
        a.usage_dirty = true;
        let Some(Effect::SaveUsage { json }) = a.save_usage(true) else {
            panic!("saves");
        };
        assert_eq!(a.usage.keys().collect::<Vec<_>>(), vec!["recent"]);
        let mut b = App::new(crate::config::Config::default(), "test");
        b.load_usage(&json);
        assert_eq!(total(&b.usage["recent"]).other_costs["AI Credits"], 2.0);
        // Nothing changed since: nothing saved.
        assert!(a.save_usage(true).is_none());
    }

    #[test]
    fn loading_keeps_what_is_already_known() {
        let mut a = App::new(crate::config::Config::default(), "test");
        let mut known = rec(&[(0, 10)]);
        known.session_id = "s1".into();
        a.usage.insert("s1".into(), known);
        a.load_usage(
            r#"[{"session_id":"s1","harness":"claude","buckets":[],"quota":null,"quota_at_ms":null}]"#,
        );
        assert_eq!(total(&a.usage["s1"]).output_tokens, 10);
        // Garbage is ignored.
        a.load_usage("not json");
        assert_eq!(a.usage.len(), 1);
    }

    #[test]
    fn a_replayed_record_only_adds_its_growth_at_the_time_read() {
        let day = 24 * 60 * 60 * 1000;
        // Spent 100 yesterday, as recorded live.
        let mut stored = rec(&[(day, 100)]);
        // Reattached today: the replay dates all 100 to the start, plus 30 new.
        let now = 2 * day + 5 * BUCKET_MS + 7;
        fold(&mut stored, rec(&[(0, 130)]), now);
        assert_eq!(
            stored
                .buckets
                .iter()
                .map(|b| (b.start_ms, b.spend.output_tokens))
                .collect::<Vec<_>>(),
            vec![(day, 100), (2 * day + 5 * BUCKET_MS, 30)]
        );
        // Nothing new: nothing added.
        fold(&mut stored, rec(&[(0, 130)]), now + 1);
        assert_eq!(total(&stored).output_tokens, 130);
    }
}
