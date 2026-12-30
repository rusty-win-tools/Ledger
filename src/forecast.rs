use crate::{
    local::safe_text,
    statement::{Entry, Statements, currency, decimal},
};
use anyhow::{Result, ensure};
use chrono::{Datelike, Days, Months, NaiveDate as Date};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Key {
    pub merchant: String,
    pub currency: String,
    pub units: i64,
}

impl Key {
    fn from_debit(row: &Entry) -> Self {
        Self {
            merchant: row.merchant.to_lowercase(),
            currency: row.currency.clone(),
            units: -row.units,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Rule {
    pub key: Key,
    pub include: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Book {
    version: u8,
    pub statements: Statements,
    pub ignored: BTreeSet<u64>,
    pub rules: Vec<Rule>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            version: 1,
            statements: Statements::default(),
            ignored: BTreeSet::new(),
            rules: Vec::new(),
        }
    }
}

impl Book {
    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported Ledger data version");
        self.statements.validate()?;
        ensure!(
            self.ignored
                .iter()
                .all(|id| self.statements.get(*id).is_some_and(|e| e.units < 0)),
            "Invalid saved statement exclusion"
        );
        let mut seen = BTreeSet::new();
        for rule in &self.rules {
            let key = &rule.key;
            ensure!(
                key.units > 0
                    && !key.merchant.is_empty()
                    && currency(&key.currency)? == key.currency
                    && seen.insert(key),
                "Invalid saved subscription rule"
            );
        }
        Ok(())
    }

    pub fn set_rule(&mut self, key: Key, include: Option<bool>) {
        self.rules.retain(|r| r.key != key);
        if let Some(include) = include {
            self.rules.push(Rule { key, include });
        }
    }

    pub fn remove_batch(&mut self, batch: u64) -> Result<()> {
        let before = self.statements.rows.len();
        self.statements.rows.retain(|r| r.batch != batch);
        ensure!(
            self.statements.rows.len() != before,
            "This import is no longer available"
        );
        self.ignored.retain(|id| self.statements.get(*id).is_some());
        let keys: BTreeSet<_> = self
            .statements
            .rows
            .iter()
            .filter(|e| e.units < 0)
            .map(Key::from_debit)
            .collect();
        self.rules.retain(|rule| keys.contains(&rule.key));
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cycle {
    Weekly,
    Fortnightly,
    FourWeeks,
    Monthly,
    Quarterly,
    HalfYear,
    Yearly,
}

impl Cycle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Weekly => "Weekly",
            Self::Fortnightly => "Every 2 weeks",
            Self::FourWeeks => "Every 4 weeks",
            Self::Monthly => "Monthly",
            Self::Quarterly => "Quarterly",
            Self::HalfYear => "Every 6 months",
            Self::Yearly => "Yearly",
        }
    }

    fn months(self) -> Option<u32> {
        match self {
            Self::Monthly => Some(1),
            Self::Quarterly => Some(3),
            Self::HalfYear => Some(6),
            Self::Yearly => Some(12),
            _ => None,
        }
    }

    fn days(self) -> u64 {
        match self {
            Self::Weekly => 7,
            Self::Fortnightly => 14,
            Self::FourWeeks => 28,
            _ => unreachable!(),
        }
    }

    fn tolerance(self) -> i64 {
        match self {
            Self::Weekly => 1,
            Self::Fortnightly | Self::FourWeeks => 2,
            Self::Monthly => 3,
            Self::Quarterly => 4,
            Self::HalfYear => 5,
            Self::Yearly => 7,
        }
    }

    // Always count from the anchor, never from a shortened February payment.
    fn at(self, anchor: Date, n: usize, month_end: bool) -> Date {
        if let Some(months) = self.months() {
            let offset = months * n as u32;
            if month_end {
                (anchor.with_day(1).unwrap() + Months::new(offset + 1))
                    .pred_opt()
                    .unwrap()
            } else {
                anchor + Months::new(offset)
            }
        } else {
            anchor + Days::new(self.days() * n as u64)
        }
    }

    fn next_index(self, anchor: Date, observed: usize, from: Date, month_end: bool) -> usize {
        let periods = if let Some(months) = self.months() {
            let delta =
                (from.year() - anchor.year()) * 12 + from.month() as i32 - anchor.month() as i32;
            delta as usize / months as usize
        } else {
            (from - anchor).num_days() as usize / self.days() as usize
        };
        let n = observed.max(periods);
        n + usize::from(self.at(anchor, n, month_end) < from)
    }
}

struct Run {
    cycle: Cycle,
    start: usize,
    end: usize,
    drift: i64,
}

fn detect(dates: &[Date]) -> Option<Run> {
    let mut best: Option<Run> = None;
    for cycle in [
        Cycle::Monthly,
        Cycle::Weekly,
        Cycle::Fortnightly,
        Cycle::FourWeeks,
        Cycle::Quarterly,
        Cycle::HalfYear,
        Cycle::Yearly,
    ] {
        let mut start = 0;
        let mut drift = 0;
        for end in 1..dates.len() {
            let delta = |a| {
                (dates[end] - cycle.at(dates[a], end - a, false))
                    .num_days()
                    .abs()
            };
            let gap = delta(end - 1);
            let shift = delta(start);
            if gap > cycle.tolerance() {
                start = end;
                drift = 0;
            } else if shift > cycle.tolerance() {
                start = end - 1;
                drift = gap;
            } else {
                drift += shift;
            }
            // Two intervals, not simply two charges. Prefer a recent, long, low-drift run.
            if end - start >= 2
                && best
                    .as_ref()
                    .is_none_or(|b| (end, end - start, -drift) > (b.end, b.end - b.start, -b.drift))
            {
                best = Some(Run {
                    cycle,
                    start,
                    end,
                    drift,
                });
            }
        }
    }
    best
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Status {
    Active,
    Included,
    Missed,
    Excluded,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Detected",
            Self::Included => "Included",
            Self::Missed => "Missed",
            Self::Excluded => "Excluded",
        }
    }

    pub fn active(self) -> bool {
        matches!(self, Self::Active | Self::Included)
    }
}

pub struct Plan {
    pub key: Key,
    pub name: String,
    pub dates: Vec<Date>,
    pub cycle: Cycle,
    pub expected: Date,
    pub status: Status,
    pub next: Date,
    pub month: i128,
    pub year: i128,
}

pub struct Event {
    pub day: Date,
    pub plan: usize,
}

#[derive(Default)]
pub struct Forecast {
    pub plans: usize,
    pub totals: [i128; 12],
    pub events: Vec<Event>,
}

impl Forecast {
    pub fn annual(&self) -> i128 {
        self.totals.iter().sum()
    }
}

pub struct Snapshot {
    pub book: Book,
    pub from: Date,
    pub months: [Date; 13],
    pub plans: Vec<Plan>,
    pub forecasts: BTreeMap<String, Forecast>,
    pub order: Vec<usize>,
}

impl Snapshot {
    pub fn build(book: Book, from: Date) -> Result<Self> {
        book.validate()?;
        ensure!(
            (1900..=9998).contains(&from.year()),
            "Forecast year must be 1900–9998"
        );
        let rows = &book.statements.rows;
        let mut order: Vec<_> = (0..rows.len()).collect();
        order.sort_unstable_by_key(|&i| std::cmp::Reverse((rows[i].date, rows[i].id)));
        let rules: BTreeMap<_, _> = book.rules.iter().map(|r| (&r.key, r.include)).collect();
        let mut groups = BTreeMap::new();
        for entry in rows {
            if entry.units < 0 && entry.date <= from && !book.ignored.contains(&entry.id) {
                let group = groups
                    .entry(Key::from_debit(entry))
                    .or_insert_with(|| (&entry.merchant, Vec::new()));
                group.1.push(entry.date);
            }
        }
        let months: [Date; 13] = std::array::from_fn(|i| from + Months::new(i as u32));
        let mut forecasts = BTreeMap::<String, Forecast>::new();
        let mut plans = Vec::new();
        for (key, (name, mut days)) in groups {
            days.sort_unstable();
            days.dedup();
            let Some(run) = detect(&days) else { continue };
            let cycle = run.cycle;
            let dates = days[run.start..=run.end].to_vec();
            let end = dates.iter().all(|d| d.succ_opt().unwrap().day() == 1);
            let anchor = dates[0];
            let expected = cycle.at(anchor, dates.len(), end);
            let status = match rules.get(&key) {
                Some(true) => Status::Included,
                Some(false) => Status::Excluded,
                None if expected < from => Status::Missed,
                None => Status::Active,
            };
            let mut index = cycle.next_index(anchor, dates.len(), from, end);
            let next = cycle.at(anchor, index, end);
            let mut month = 0;
            let mut year = 0;
            if status.active() {
                let forecast = forecasts.entry(key.currency.clone()).or_default();
                forecast.plans += 1;
                loop {
                    let day = cycle.at(anchor, index, end);
                    if day >= months[12] {
                        break;
                    }
                    let bucket = months.partition_point(|&start| start <= day) - 1;
                    let cost = i128::from(key.units);
                    forecast.events.push(Event {
                        day,
                        plan: plans.len(),
                    });
                    forecast.totals[bucket] += cost;
                    year += cost;
                    if bucket == 0 {
                        month += cost;
                    }
                    index += 1;
                }
            }
            plans.push(Plan {
                key,
                name: name.clone(),
                dates,
                cycle,
                expected,
                status,
                next,
                month,
                year,
            });
        }
        for forecast in forecasts.values_mut() {
            forecast.events.sort_unstable_by_key(|e| (e.day, e.plan));
        }
        Ok(Self {
            book,
            from,
            months,
            plans,
            forecasts,
            order,
        })
    }

    pub fn write_events(&self, out: &mut csv::Writer<Vec<u8>>) -> Result<()> {
        out.write_record([
            "Renewal",
            "Merchant",
            "Currency",
            "Amount",
            "Cadence",
            "Last observed",
            "Status",
            "Forecast start",
        ])?;
        for (currency, forecast) in &self.forecasts {
            for event in &forecast.events {
                let p = &self.plans[event.plan];
                out.write_record([
                    &event.day.to_string(),
                    &safe_text(&p.name),
                    currency.as_str(),
                    &decimal(p.key.units, currency),
                    p.cycle.label(),
                    &p.dates.last().unwrap().to_string(),
                    p.status.label(),
                    &self.from.to_string(),
                ])?;
            }
        }
        Ok(())
    }

    pub fn write_plans(&self, out: &mut csv::Writer<Vec<u8>>) -> Result<()> {
        out.write_record([
            "Merchant",
            "Currency",
            "Per renewal",
            "Cadence",
            "Evidence count",
            "First",
            "Last",
            "Expected after last",
            "Status",
            "Next projected",
            "Next month",
            "Next 12 months",
            "Forecast start",
        ])?;
        for p in &self.plans {
            let c = &p.key.currency;
            let next = if p.status.active() {
                p.next.to_string()
            } else {
                String::new()
            };
            out.write_record([
                &safe_text(&p.name),
                c.as_str(),
                &decimal(p.key.units, c),
                p.cycle.label(),
                &p.dates.len().to_string(),
                &p.dates[0].to_string(),
                &p.dates.last().unwrap().to_string(),
                &p.expected.to_string(),
                p.status.label(),
                &next,
                &decimal(p.month, c),
                &decimal(p.year, c),
                &self.from.to_string(),
            ])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statement::{Mapping, Sheet};

    fn day(text: &str) -> Date {
        text.parse().unwrap()
    }

    fn book(charges: &[(&str, &str, &str, &[&str])]) -> Book {
        let mut csv = "Merchant,Amount,Currency,Date\n".to_string();
        for (merchant, amount, code, dates) in charges {
            for date in *dates {
                csv.push_str(&format!("{merchant},{amount},{code},{date}\n"));
            }
        }
        let sheet = Sheet::parse(csv.as_bytes(), String::new()).unwrap();
        let mut book = Book::default();
        let preview = book
            .statements
            .preview(&sheet, &Mapping::guess(&sheet))
            .unwrap();
        book.statements.import(&preview).unwrap();
        book
    }

    #[test]
    fn calendar_anchor_and_forecast_windows_are_exact_and_separate() {
        let dates = &["2024-03-31", "2024-01-31", "2024-02-29"];
        let db = book(&[
            ("Fixture", "-7.01", "USD", dates),
            ("Fixture", "-8.11", "EUR", dates),
            ("Fixture", "5.00", "USD", dates),
        ]);
        let view = Snapshot::build(db, day("2024-04-01")).unwrap();
        assert_eq!(view.plans.len(), 2);
        let usd = &view.forecasts["USD"];
        assert_eq!(usd.events[0].day, day("2024-04-30"));
        assert_eq!(usd.events[1].day, day("2024-05-31"));
        assert_eq!(usd.totals[0], 701);
        assert_eq!(usd.annual(), 8412);
        assert_eq!(view.forecasts["EUR"].annual(), 9732);
    }

    #[test]
    fn rejects_irregular_duplicates_and_mixed_currency_sequences() {
        let db = book(&[
            (
                "A",
                "-3",
                "USD",
                &["2024-01-01", "2024-01-03", "2024-02-10", "2024-06-15"],
            ),
            ("B", "-3", "USD", &["2024-01-01", "2024-02-01"]),
            ("B", "-3", "EUR", &["2024-03-01"]),
            (
                "C",
                "-3",
                "USD",
                &["2024-01-01", "2024-01-01", "2024-02-01"],
            ),
            (
                "D",
                "-3",
                "USD",
                &["2024-01-01", "2024-02-01", "2025-01-01"],
            ),
            ("D", "-4", "USD", &["2024-03-01"]),
        ]);
        assert!(
            Snapshot::build(db, day("2024-06-20"))
                .unwrap()
                .plans
                .is_empty()
        );
    }

    #[test]
    fn intervals_allow_posting_drift_but_do_not_drift_the_prediction() {
        for (dates, cycle, next) in [
            (
                ["2024-01-01", "2024-01-09", "2024-01-15"],
                Cycle::Weekly,
                "2024-01-22",
            ),
            (
                ["2024-01-01", "2024-01-15", "2024-01-29"],
                Cycle::Fortnightly,
                "2024-02-12",
            ),
            (
                ["2024-01-01", "2024-01-29", "2024-02-26"],
                Cycle::FourWeeks,
                "2024-03-25",
            ),
            (
                ["2024-01-25", "2024-02-26", "2024-03-24"],
                Cycle::Monthly,
                "2024-04-25",
            ),
            (
                ["2023-10-12", "2024-01-13", "2024-04-12"],
                Cycle::Quarterly,
                "2024-07-12",
            ),
            (
                ["2023-01-15", "2023-07-15", "2024-01-15"],
                Cycle::HalfYear,
                "2024-07-15",
            ),
            (
                ["2020-02-29", "2021-02-28", "2022-02-28"],
                Cycle::Yearly,
                "2023-02-28",
            ),
        ] {
            let db = book(&[("A", "-1", "JPY", &dates)]);
            let view = Snapshot::build(db, day(dates[2])).unwrap();
            assert_eq!(
                (view.plans[0].cycle, view.plans[0].next),
                (cycle, day(next))
            );
        }
    }

    #[test]
    fn manual_overrides_survive_reload_and_row_exclusions_recompute() {
        let mut db = book(&[(
            "A",
            "-0.10",
            "USD",
            &["2024-01-01", "2024-01-08", "2024-01-15"],
        )]);
        let from = day("2024-04-01");
        let view = Snapshot::build(db.clone(), from).unwrap();
        assert!(view.forecasts.is_empty());
        assert_eq!(view.plans[0].status, Status::Missed);
        let key = view.plans[0].key.clone();
        db.set_rule(key.clone(), Some(true));
        let restored = serde_json::from_slice(&serde_json::to_vec(&db).unwrap()).unwrap();
        let view = Snapshot::build(restored, from).unwrap();
        assert_eq!(view.forecasts["USD"].totals[0], 50);
        assert_eq!(view.forecasts["USD"].annual(), 530);
        db.set_rule(key.clone(), Some(false));
        assert!(
            Snapshot::build(db.clone(), day("2024-01-20"))
                .unwrap()
                .forecasts
                .is_empty()
        );
        db.set_rule(key, None);
        db.ignored.insert(1);
        assert!(Snapshot::build(db.clone(), from).unwrap().plans.is_empty());
        db.remove_batch(1).unwrap();
        assert!(db.statements.rows.is_empty() && db.ignored.is_empty());
    }

    #[test]
    fn export_is_quoted_formula_safe_and_uses_exclusive_end_boundary() {
        let db = book(&[(
            "\"=TEST,PLAN\"",
            "-1.05",
            "USD",
            &["2024-01-01", "2024-02-01", "2024-03-01"],
        )]);
        let view = Snapshot::build(db, day("2024-04-01")).unwrap();
        let mut csv = csv::Writer::from_writer(Vec::new());
        view.write_events(&mut csv).unwrap();
        let bytes = csv.into_inner().unwrap();
        let rows: Vec<_> = csv::Reader::from_reader(bytes.as_slice())
            .records()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(rows.len(), 12);
        assert_eq!(&rows[0][1], "'=TEST,PLAN");
        assert_eq!(&rows[11][0], "2025-03-01");
    }
}
