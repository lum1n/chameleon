//! The usage overview: what sessions spent, per account and per local day,
//! as the harnesses reported it.
//!
//! ```text
//! ╭ usage ───────────────────────────────────────────────────────────────╮
//! │                                                                      │
//! │  all sessions                in 1.2M · out 84k · cache 9.1M  $41.20  │
//! │                                                                      │
//! │  accounts                                                            │
//! │  Claude Code  me@example.com · max       12 sessions        $38.90  │
//! │               5h ▰▰▰▱▱▱  48%   7d ▰▱▱▱▱▱  12%                         │
//! │  Codex        plus                         3 sessions         $2.30  │
//! │                                                                      │
//! │  days                                                                │
//! │  2026-10-15   in 410k · out 31k            $12.10   claude $11.80 · …  │
//! ╰──────────────────────────────────────────────── j/k scroll · esc ───╯
//! ```

use acc_core::event::Cost;
use acc_core::usage::{Spend, roll_up};

use crate::model::App;
use crate::style::{Line, Span, Style};
use crate::view::overlay::{centered, fit_content};
use crate::view::status::{gauge, other_cost, short, short_window};
use crate::view::{OverlayView, Rect};
use crate::wrap::{fit, truncate, width};

/// Days shown, newest first.
const DAYS: usize = 30;

fn tokens(s: &Spend) -> String {
    let mut parts = vec![
        format!("in {}", short(s.input_tokens)),
        format!("out {}", short(s.output_tokens)),
    ];
    let cache = s.cache_read_tokens + s.cache_write_tokens;
    if cache > 0 {
        parts.push(format!("cache {}", short(cache)));
    }
    parts.join(" · ")
}

fn cost(s: &Spend) -> String {
    if s.cost_usd > 0.0 {
        format!("${:.2}", s.cost_usd)
    } else {
        String::new()
    }
}

/// A cost in a column of its own, right-aligned.
fn cost_col(s: &Spend) -> String {
    format!("{:>9}", cost(s))
}

/// Totals in units other than dollars (Copilot's AI Credits), before the
/// dollar column; nothing when there are none.
fn other(s: &Spend) -> Vec<Span> {
    if s.other_costs.is_empty() {
        return Vec::new();
    }
    vec![Span::raw(others(s)), Span::raw("  ")]
}

/// `3.50 AI Credits · 2.00 X`.
fn others(s: &Spend) -> String {
    let text: Vec<String> = s
        .other_costs
        .iter()
        .map(|(unit, &amount)| {
            other_cost(&Cost {
                amount,
                currency: unit.clone(),
            })
        })
        .collect();
    text.join(" · ")
}

/// `left`, then `right` flush right in `w` columns.
fn spread(mut left: Line, right: Vec<Span>, w: usize) -> Line {
    let rw: usize = right.iter().map(|s| width(&s.text)).sum();
    let pad = w.saturating_sub(left.width() + rw).max(1);
    left.push(Span::raw(" ".repeat(pad)));
    left.spans.extend(right);
    left
}

pub fn build(app: &App, scroll: usize, area: Rect) -> OverlayView {
    let theme = app.theme;
    let muted = Style::new().fg(theme.muted);
    let head = Style::new().fg(theme.accent).bold();
    let rect = centered(area, 84, area.h.saturating_sub(2).max(8));
    let inner = rect.inner();
    let w = (inner.w as usize).saturating_sub(4);
    let pad = |mut l: Line| {
        l.spans.insert(0, Span::raw("  "));
        l
    };
    let records = app.usage_records();
    let r = roll_up(&records, app.utc_offset_min);
    let mut lines = vec![Line::default()];
    if records.is_empty() {
        lines.push(pad(Line::styled(
            "nothing yet: usage appears as sessions report it",
            muted,
        )));
    } else {
        let mut right = vec![Span::new(tokens(&r.total), muted), Span::raw("  ")];
        right.extend(other(&r.total));
        right.push(Span::new(cost_col(&r.total), Style::new().bold()));
        lines.push(pad(spread(
            Line::styled("all sessions", Style::new().bold()),
            right,
            w,
        )));
        lines.push(Line::default());
        lines.push(pad(Line::styled("accounts", head)));
        for a in &r.accounts {
            let who: Vec<&str> = [a.account.as_deref().or(a.profile.as_deref()), a.plan.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            let sessions = format!("{} session{}", a.sessions, if a.sessions == 1 { "" } else { "s" });
            let left = Line::new(vec![
                Span::new(fit(a.harness.display_name(), 13), Style::new().bold()),
                Span::new(truncate(&who.join(" · "), w.saturating_sub(40)), muted),
            ]);
            let mut right = vec![Span::new(sessions, muted), Span::raw("  ")];
            right.extend(other(&a.spend));
            right.push(Span::new(cost_col(&a.spend), Style::new()));
            lines.push(pad(spread(left, right, w)));
            let mut gauges = Line::raw(" ".repeat(13));
            for win in a.quota.iter().flat_map(|q| &q.windows) {
                if let Some(p) = win.used_percent {
                    let label = short_window(&win.id, win.window_minutes);
                    gauges
                        .spans
                        .extend(gauge(&label, p.round().clamp(0.0, 100.0) as u64, 6, app));
                    gauges.push(Span::raw("   "));
                }
            }
            if gauges.spans.len() > 1 {
                lines.push(pad(gauges));
            }
        }
        lines.push(Line::default());
        lines.push(pad(Line::styled("days", head)));
        for d in r.days.iter().rev().take(DAYS) {
            let per: Vec<String> = d
                .harnesses
                .iter()
                .filter(|h| h.spend.cost_usd > 0.0 || !h.spend.other_costs.is_empty())
                .map(|h| {
                    // Credits beside dollars, never added in.
                    let spent: Vec<String> = [cost(&h.spend), others(&h.spend)]
                        .into_iter()
                        .filter(|t| !t.is_empty())
                        .collect();
                    format!("{} {}", h.harness.program(), spent.join(" · "))
                })
                .collect();
            let mut l = Line::new(vec![
                Span::new(format!("{}   ", d.date), Style::new()),
                Span::new(fit(&tokens(&d.spend), 34), muted),
                Span::new(cost_col(&d.spend), Style::new().bold()),
            ]);
            let room = w.saturating_sub(l.width() + 2);
            if room > 6 && !per.is_empty() {
                l.push(Span::new(
                    format!("  {}", truncate(&per.join(" · "), room)),
                    muted,
                ));
            }
            lines.push(pad(l));
        }
    }
    lines.push(Line::default());
    lines.push(pad(Line::styled(
        "as the harnesses reported it, for the sessions this client has seen",
        muted.italic(),
    )));
    let room = (inner.h as usize).saturating_sub(1);
    let scroll = scroll.min(lines.len().saturating_sub(room));
    let lines: Vec<Line> = lines.into_iter().skip(scroll).take(room).collect();
    let (rect, lines, _) = fit_content(rect, lines, None);
    OverlayView {
        rect,
        title: "usage".into(),
        lines,
        footer: Some(Line::styled("j/k scroll · esc close", muted)),
        cursor: None,
        tone: None,
    }
}

#[cfg(test)]
mod tests {
    use acc_core::Harness;
    use acc_core::event::Quota;
    use acc_core::usage::{BUCKET_MS, Bucket, UsageRecord};

    use super::*;

    const DAY: u64 = 24 * 60 * 60 * 1000;

    /// A session that spent `spend` on day `day`, on `account`.
    fn session(id: &str, harness: Harness, account: Option<&str>, day: u64, spend: Spend) -> UsageRecord {
        UsageRecord {
            session_id: id.into(),
            harness,
            buckets: vec![Bucket {
                start_ms: day * DAY + BUCKET_MS,
                spend,
            }],
            quota: account.map(|a| Quota {
                account: Some(a.into()),
                ..Quota::default()
            }),
            quota_at_ms: account.map(|_| 1),
            profile: None,
        }
    }

    fn spend(cost_usd: f64, credits: &[(&str, f64)]) -> Spend {
        Spend {
            input_tokens: 100,
            output_tokens: 10,
            cost_usd,
            other_costs: credits.iter().map(|&(u, n)| (u.to_owned(), n)).collect(),
            ..Spend::default()
        }
    }

    fn texts(records: Vec<UsageRecord>) -> Vec<String> {
        let mut a = App::new(crate::config::Config::default(), "test");
        for r in records {
            a.usage.insert(r.session_id.clone(), r);
        }
        let area = Rect {
            x: 0,
            y: 0,
            w: 120,
            h: 60,
        };
        build(&a, 0, area)
            .lines
            .iter()
            .map(|l| l.text().trim_end().to_owned())
            .collect()
    }

    fn line<'a>(lines: &'a [String], start: &str) -> &'a str {
        lines
            .iter()
            .find(|l| l.trim_start().starts_with(start))
            .unwrap_or_else(|| panic!("no line {start:?} in {lines:#?}"))
    }

    #[test]
    fn nothing_recorded_says_so() {
        let lines = texts(Vec::new());
        assert!(lines.iter().any(|l| l.contains("nothing yet")), "{lines:#?}");
        assert!(!lines.iter().any(|l| l.contains("all sessions")));
    }

    #[test]
    fn other_costs_show_per_account_even_when_a_harness_has_several() {
        let lines = texts(vec![
            session("a", Harness::Copilot, Some("me"), 0, spend(0.0, &[("cr", 2.0)])),
            session("b", Harness::Copilot, Some("work"), 0, spend(0.0, &[("cr", 3.5)])),
            session("c", Harness::Claude, None, 0, spend(1.25, &[])),
        ]);
        // The total adds credits up per unit, beside dollars, never into them.
        let all = line(&lines, "all sessions");
        assert!(all.contains("5.50 cr") && all.ends_with("$1.25"), "{all}");
        let accounts: Vec<&String> = lines.iter().filter(|l| l.contains("1 session")).collect();
        assert_eq!(accounts.len(), 3, "{lines:#?}");
        assert!(
            accounts
                .iter()
                .any(|l| l.contains("me") && l.ends_with("2.00 cr")),
            "{accounts:#?}"
        );
        assert!(
            accounts
                .iter()
                .any(|l| l.contains("work") && l.ends_with("3.50 cr")),
            "{accounts:#?}"
        );
        // No credits: no credit column, only dollars.
        let claude = accounts.iter().find(|l| l.contains("Claude Code")).unwrap();
        assert!(claude.ends_with("$1.25") && !claude.contains("cr"), "{claude}");
    }

    #[test]
    fn sessions_without_an_account_show_their_profile() {
        let mut work = session("a", Harness::Claude, None, 0, spend(2.0, &[]));
        work.profile = Some("work".into());
        let lines = texts(vec![
            work,
            session("b", Harness::Claude, None, 0, spend(1.25, &[])),
        ]);
        let accounts: Vec<&String> = lines.iter().filter(|l| l.contains("1 session")).collect();
        assert_eq!(accounts.len(), 2, "{lines:#?}");
        let work = accounts.iter().find(|l| l.contains("work")).unwrap();
        assert!(work.ends_with("$2.00"), "{work}");
    }

    #[test]
    fn days_name_what_each_harness_spent_in_credits_and_dollars() {
        let lines = texts(vec![
            session("a", Harness::Pi, None, 0, spend(1.0, &[("cr", 2.0)])),
            session("b", Harness::Copilot, None, 1, spend(0.0, &[("cr", 3.0)])),
            // Tokens but no cost of any kind: not named.
            session("c", Harness::Codex, None, 2, spend(0.0, &[])),
        ]);
        assert!(
            line(&lines, "1970-01-01").ends_with("pi $1.00 · 2.00 cr"),
            "{lines:#?}"
        );
        assert!(
            line(&lines, "1970-01-02").ends_with("copilot 3.00 cr"),
            "{lines:#?}"
        );
        let codex_day = line(&lines, "1970-01-03");
        assert!(!codex_day.contains("codex"), "{codex_day}");
        // Newest day first.
        let at = |d: &str| lines.iter().position(|l| l.contains(d)).unwrap();
        assert!(at("1970-01-03") < at("1970-01-02") && at("1970-01-02") < at("1970-01-01"));
    }
}
