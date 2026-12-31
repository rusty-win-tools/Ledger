use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, NaiveDate};
use rusty_ledger_engine::{
    forecast::{Book, Plan, Snapshot, Status},
    import::{Import, PAGE},
    local::{Profile, export},
    statement::{Entry, Order, date, money},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Engine {
    session: Option<Session>,
}

struct Session {
    profile: Profile,
    snapshot: Snapshot,
    import: Import,
    revision: u64,
    follow_today: bool,
}

impl Engine {
    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        if self.session.is_none() {
            self.session = Some(Session::open(
                crate::data_dir()?.join("ledger.json"),
                Local::now().date_naive(),
            )?);
        }
        let session = self.session.as_mut().context("Profile unavailable")?;
        if request["op"] == "view" {
            session.advance_day(Local::now().date_naive())?;
        }
        session.handle(request)
    }
}

impl Session {
    fn open(path: PathBuf, from: NaiveDate) -> Result<Self> {
        let (profile, book) = Profile::open::<Book>(path)?;
        Ok(Self {
            profile,
            snapshot: Snapshot::build(book, from)?,
            import: Import::default(),
            revision: u64::from(std::process::id()) << 32,
            follow_today: true,
        })
    }

    fn advance_day(&mut self, today: NaiveDate) -> Result<()> {
        if self.follow_today && self.snapshot.from != today {
            self.snapshot = Snapshot::build(self.snapshot.book.clone(), today)?;
            self.revision += 1;
        }
        Ok(())
    }

    fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("Choose an action")?;
        let snapshot = &self.snapshot;
        match op {
            "view" => return self.view(request),
            "read_statement" | "clear_import" | "preview_statement" | "preview_page" => {
                let mut value = self.import.handle(request, &snapshot.book.statements)?;
                if value.is_object() {
                    value["revision"] = json!(self.revision);
                }
                return Ok(value);
            }
            "date" => {
                let from = match request["date"].as_str() {
                    Some(day) => date(day, Order::Ymd)?,
                    None => Local::now().date_naive(),
                };
                self.snapshot = Snapshot::build(snapshot.book.clone(), from)?;
                self.follow_today = request["date"].is_null();
                self.revision += 1;
                return Ok(json!(true));
            }
            _ => ensure!(
                request["revision"].as_u64() == Some(self.revision),
                "Data changed. Refresh this view before proceeding"
            ),
        }
        let id = || request["id"].as_u64().context("Select an entry");
        if op == "export" {
            let path = Path::new(request["path"].as_str().context("Choose a new file")?);
            match request["kind"].as_str() {
                Some("plans") => export(path, |out| snapshot.write_plans(out))?,
                Some("forecast") => export(path, |out| snapshot.write_events(out))?,
                _ => bail!("Choose a report"),
            }
            return Ok(json!(true));
        }
        let mut book = snapshot.book.clone();
        match op {
            "commit" => self.import.apply(request, &mut book.statements)?,
            "rule" => {
                let key = snapshot
                    .plans
                    .get(id()? as usize)
                    .context("Select a subscription")?
                    .key
                    .clone();
                let include = match request["mode"].as_str() {
                    Some("include") => Some(true),
                    Some("exclude") => Some(false),
                    Some("auto") => None,
                    _ => bail!("Choose a rule"),
                };
                book.set_rule(key, include);
            }
            "reset_rule" => {
                let key = book
                    .rules
                    .get(id()? as usize)
                    .context("Select a rule")?
                    .key
                    .clone();
                book.set_rule(key, None);
            }
            "ignore" => {
                let id = id()?;
                ensure!(
                    book.statements.get(id).is_some_and(|row| row.units < 0),
                    "Only debits can be ignored"
                );
                if request["ignore"]
                    .as_bool()
                    .context("Choose ignore or restore")?
                {
                    book.ignored.insert(id);
                } else {
                    book.ignored.remove(&id);
                }
            }
            "remove" => {
                ensure!(
                    request["confirmed"] == true,
                    "Confirm removing the import first"
                );
                let batch = id()?;
                let count = book
                    .statements
                    .rows
                    .iter()
                    .filter(|s| s.batch == batch)
                    .count();
                ensure!(
                    request["count"].as_u64() == Some(count as u64),
                    "Check the transaction count first"
                );
                book.remove_batch(batch)?;
            }
            _ => bail!("Unknown Ledger action"),
        }
        let next = Snapshot::build(book, snapshot.from)?;
        self.profile.save(&next.book)?;
        self.snapshot = next;
        self.revision += 1;
        if matches!(op, "commit" | "remove") {
            self.import.clear();
        }
        Ok(json!(true))
    }

    fn view(&self, request: &Value) -> Result<Value> {
        let snap = &self.snapshot;
        let book = &snap.book;
        let filter = request["filter"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let matches = |s: &str| s.to_lowercase().contains(&filter);
        let mode = request["mode"].as_u64().unwrap_or(0);
        let offset = request["offset"].as_u64().unwrap_or_default() as usize;
        let mut total = 0;
        let mut rows = vec![];
        let mut push = |render: &dyn Fn() -> Value| {
            if (offset..offset.saturating_add(PAGE)).contains(&total) {
                rows.push(render());
            }
            total += 1;
        };
        let mut data = json!({"revision":self.revision,"date":snap.from,"end":snap.months[12],
            "live":self.follow_today,"entries":book.statements.rows.len(),
            "latest":snap.order.first().map(|&i|book.statements.rows[i].date), "offset":offset,
            "omitted":snap.plans.iter().filter(|p|!p.status.active()).count(),
            "missed":snap.plans.iter().filter(|p|p.status==Status::Missed).count()});
        match request["kind"].as_str() {
            Some("forecast") => {
                let currencies: BTreeSet<_> =
                    snap.plans.iter().map(|p| p.key.currency.as_str()).collect();
                let code = request["currency"]
                    .as_str()
                    .filter(|c| currencies.contains(c))
                    .or_else(|| snap.forecasts.keys().next().map(String::as_str))
                    .or_else(|| currencies.first().copied())
                    .unwrap_or("");
                data["currencies"] = json!(currencies);
                data["currency"] = json!(code);
                if let Some(forecast) = snap.forecasts.get(code) {
                    let peak = forecast
                        .totals
                        .iter()
                        .copied()
                        .max()
                        .unwrap_or_default()
                        .max(1);
                    let months:Vec<_>=forecast.totals.iter().enumerate().map(|(index,&cost)| {
                        json!({"date":snap.months[index],"last":snap.months[index + 1].pred_opt(),
                            "cost":money(cost,code),"percent":(cost*100/peak) as u8})
                    }).collect();
                    data["summary"] = json!({"plans":forecast.plans,"month":money(forecast.totals[0],code),"annual":money(forecast.annual(),code),"months":months});
                    for event in &forecast.events {
                        let plan = &snap.plans[event.plan];
                        let within = match mode {
                            1 => event.day < snap.months[1],
                            2 => event.day < snap.months[3],
                            _ => true,
                        };
                        if within
                            && (matches(&plan.name)
                                || matches(code)
                                || matches(&event.day.to_string()))
                        {
                            push(&|| plan_row(event.plan, plan, Some(event.day)));
                        }
                    }
                }
            }
            Some("plans") => {
                for (index, plan) in snap.plans.iter().enumerate() {
                    let show = match mode {
                        1 => plan.status.active(),
                        2 => plan.status == Status::Missed,
                        3 => plan.status == Status::Excluded,
                        4 => plan.status == Status::Included,
                        5 => !plan.status.active(),
                        _ => true,
                    };
                    if show && (matches(&plan.name) || matches(&plan.key.currency)) {
                        push(&|| plan_row(index, plan, None));
                    }
                }
            }
            Some("statements") | Some("overrides") => {
                let overrides = request["kind"] == "overrides";
                if overrides && mode != 2 {
                    for (index, rule) in book.rules.iter().enumerate() {
                        if matches(&rule.key.merchant) || matches(&rule.key.currency) {
                            push(&|| {
                                json!({"id":index,"kind":"rule","name":rule.key.merchant,
                                "plan":snap.plans.binary_search_by(|p|p.key.cmp(&rule.key)).ok(),
                                "amount":money(rule.key.units,&rule.key.currency),
                                "detail":if rule.include {"Include missed"} else {"Excluded"}})
                            });
                        }
                    }
                }
                let mut batches = std::collections::HashMap::new();
                for row in &book.statements.rows {
                    *batches.entry(row.batch).or_insert(0usize) += 1;
                }
                for (position, &i) in snap.order.iter().enumerate() {
                    let row = &book.statements.rows[i];
                    let ignored = book.ignored.contains(&row.id);
                    let show = if overrides {
                        ignored && mode != 1
                    } else {
                        match mode {
                            1 => !ignored && row.units < 0 && row.date <= snap.from,
                            2 => row.units > 0,
                            3 => ignored,
                            4 => !ignored && row.units < 0 && row.date > snap.from,
                            5 => row.units < 0,
                            _ => true,
                        }
                    };
                    if show
                        && (matches(&row.merchant)
                            || matches(&row.currency)
                            || matches(&row.date.to_string()))
                    {
                        push(&|| {
                            statement_row(row, ignored, batches[&row.batch], snap.from, position)
                        });
                    }
                }
            }
            _ => bail!("Choose a Ledger view"),
        }
        data["rows"] = json!(rows);
        data["total"] = json!(total);
        Ok(data)
    }
}

fn plan_row(index: usize, plan: &Plan, renewal: Option<NaiveDate>) -> Value {
    let code = &plan.key.currency;
    let description = if let Some(day) = renewal {
        format!("{day}  ·  {}", plan.cycle.label())
    } else {
        let date = if plan.status.active() {
            format!("Next {}", plan.next)
        } else {
            format!("Expected {}", plan.expected)
        };
        format!(
            "{}  ·  {}  ·  {} charges  ·  {date}",
            plan.cycle.label(),
            plan.status.label(),
            plan.dates.len()
        )
    };
    let dates: Vec<_> = plan.dates.iter().rev().take(10).collect();
    json!({"id":index,"kind":"plan","name":plan.name,"amount":money(plan.key.units,code),
        "detail":description,"dates":dates,"observed":plan.dates.len(),"status":plan.status.label(),
        "expected":plan.expected,"next":plan.status.active().then_some(plan.next),
        "month":money(plan.month,code),"annual":money(plan.year,code)})
}

fn statement_row(
    row: &Entry,
    ignored: bool,
    count: usize,
    from: NaiveDate,
    position: usize,
) -> Value {
    let status = if ignored {
        "Ignored"
    } else if row.units > 0 {
        "Credit"
    } else if row.date > from {
        "Future debit"
    } else {
        "Debit"
    };
    json!({"id":row.id,"kind":"entry","position":position,"name":row.merchant,"amount":money(row.units,&row.currency),
        "detail":format!("{}  ·  {status}  ·  Import #{}",row.date,row.batch),"debit":row.units<0,
        "ignored":ignored,"batch":row.batch,"count":count})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(name: &str) -> Self {
            let dir = std::env::current_dir()
                .unwrap()
                .join(format!(".ledger-{name}-{}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn open(&self) -> Result<Session> {
            Session::open(self.0.join("ledger.json"), "2024-04-01".parse().unwrap())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn review(session: &mut Session) -> Value {
        let mapping=session.handle(&json!({"op":"read_statement","text":"Date,Merchant,Amount,Currency\n2024-01-31,Test,-8,EUR\n2024-02-29,Test,-8,EUR\n2024-03-31,Test,-8,EUR"})).unwrap();
        session.handle(&json!({"op":"preview_statement","ticket":mapping["ticket"],"date":0,"merchant":1,"amount":2,"currency":3,"order":0,"sign":0})).unwrap()
    }
    #[test]
    fn review_is_read_only_and_commit_is_single_use() {
        let fixture = Fixture::new("import");
        let mut session = fixture.open().unwrap();
        let p = review(&mut session);
        assert!(!fixture.0.join("ledger.json").exists());
        let mut commit = json!({"op":"commit","ticket":p["ticket"],"revision":p["revision"]});
        assert!(session.handle(&commit).is_err());
        commit["confirmed"] = json!(true);
        session.handle(&commit).unwrap();
        assert!(session.handle(&commit).is_err());
        let mut reopened = fixture.open().unwrap();
        let data = reopened
            .handle(&json!({"op":"view","kind":"forecast"}))
            .unwrap();
        assert_eq!(data["summary"]["annual"], "EUR 96.00");
        assert_eq!(review(&mut reopened)["existing"], 3);
    }
    #[test]
    fn forecast_filters_only_narrow_the_renewal_list_and_missed_plans_remain_reviewable() {
        let fixture = Fixture::new("filters");
        let mut session = fixture.open().unwrap();
        let p = review(&mut session);
        session
            .handle(&json!({"op":"commit","ticket":p["ticket"],"revision":p["revision"],"confirmed":true}))
            .unwrap();
        let month = session
            .handle(&json!({"op":"view","kind":"forecast","mode":1}))
            .unwrap();
        assert_eq!(month["total"], 1);
        assert_eq!(month["summary"]["annual"], "EUR 96.00");
        session
            .handle(&json!({"op":"date","date":"2024-06-01"}))
            .unwrap();
        for (mode, count) in [(1, 0), (2, 1)] {
            let plans = session
                .handle(&json!({"op":"view","kind":"plans","mode":mode}))
                .unwrap();
            assert_eq!(plans["total"], count);
        }
    }
    #[test]
    fn stale_profile_and_invalid_removal_leave_saved_and_in_memory_data_intact() {
        let fixture = Fixture::new("conflict");
        let (mut left, mut right) = (fixture.open().unwrap(), fixture.open().unwrap());
        let p = review(&mut left);
        review(&mut right);
        let command =
            json!({"op":"commit","ticket":p["ticket"],"revision":p["revision"],"confirmed":true});
        left.handle(&command).unwrap();
        assert!(right.handle(&command).is_err());
        assert!(right.snapshot.book.statements.rows.is_empty());
        assert!(
            left.handle(
                &json!({"op":"remove","revision":left.revision,"id":1,"count":2,"confirmed":true})
            )
            .is_err()
        );
        assert_eq!(
            fixture.open().unwrap().snapshot.book.statements.rows.len(),
            3
        );
    }

    #[test]
    fn date_rollover_keeps_custom_dates_and_rules_point_to_the_correct_pattern() -> Result<()> {
        let fixture = Fixture::new("rollover");
        let mut session = fixture.open()?;
        let p = review(&mut session);
        session.handle(
            &json!({"op":"commit","ticket":p["ticket"],"revision":p["revision"],"confirmed":true}),
        )?;
        session.advance_day("2024-05-01".parse()?)?;
        let missed = session.view(&json!({"kind":"plans","mode":5,"filter":"eur"}))?;
        assert_eq!(missed["total"], 1);
        assert_eq!(missed["rows"][0]["status"], "Missed");
        session
            .handle(&json!({"op":"rule","id":0,"mode":"include","revision":session.revision}))?;
        let rules = session.view(&json!({"kind":"overrides","filter":"EUR"}))?;
        assert_eq!(rules["rows"][0]["plan"], 0);
        session.handle(&json!({"op":"date","date":"2024-03-01"}))?;
        session.advance_day("2024-05-02".parse()?)?;
        let entries = session.view(&json!({"kind":"statements","mode":5,"filter":"02-29"}))?;
        assert_eq!(entries["date"], "2024-03-01");
        assert_eq!(entries["total"], 1);
        assert!(session.view(&json!({"kind":"overrides"}))?["rows"][0]["plan"].is_null());
        Ok(())
    }

    #[test]
    fn ignored_debit_locates_its_page_and_removal_must_match_the_review() -> Result<()> {
        let fixture = Fixture::new("pages");
        let mut session = fixture.open()?;
        let mut text = "Date,Merchant,Amount,Currency\n".to_owned();
        for i in 1..=102 {
            text.push_str(&format!("2024-01-15,Shop {i},-1,USD\n"));
        }
        let sheet = session.handle(&json!({"op":"read_statement","text":text}))?;
        let preview = session.handle(&json!({"op":"preview_statement","ticket":sheet["ticket"],
            "date":0,"merchant":1,"amount":2,"currency":3,"order":0,"sign":0}))?;
        let last = session
            .handle(&json!({"op":"preview_page","ticket":preview["ticket"],"offset":100}))?;
        assert_eq!(last["rows"].as_array().unwrap().len(), 2);
        session.handle(&json!({"op":"commit","ticket":preview["ticket"],"revision":session.revision,"confirmed":true}))?;
        session.handle(&json!({"op":"ignore","id":1,"ignore":true,"revision":session.revision}))?;
        let ignored = session.view(&json!({"kind":"overrides","mode":2}))?;
        let position = ignored["rows"][0]["position"].as_u64().unwrap();
        assert_eq!(position, 101);
        let page = session.view(&json!({"kind":"statements","offset":100}))?;
        assert_eq!(page["rows"][1]["id"], 1);
        let mut remove = json!({"op":"remove","id":1,"count":102,"revision":session.revision});
        assert!(session.handle(&remove).is_err());
        remove["confirmed"] = json!(true);
        session.handle(&remove)?;
        assert_eq!(
            fixture.open()?.view(&json!({"kind":"overrides"}))?["total"],
            0
        );
        Ok(())
    }
}
