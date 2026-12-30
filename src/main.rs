#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod forecast;
mod import;
mod local;
mod statement;

use anyhow::{Result, ensure};
use chrono::{Local, NaiveDate as Date};
use forecast::{Book, Key as PlanKey, Plan, Snapshot, Status};
use import::{Action, Import};
use local::Worker;
use pulse_ui::{self as p, Palette, Shell, eframe, egui::*};
use statement::{Order, Preview, Sheet, date, decimal, money};
use std::{path::PathBuf, sync::Arc, time::Duration};

const FORECAST: usize = 0;
const PLANS: usize = 1;
const STATEMENTS: usize = 2;
const RULES: usize = 3;
const IMPORT: usize = 4;
const NAV: &[(&str, &str)] = &[
    ("\u{e9d2}", "Forecast"),
    ("\u{e8ee}", "Subscriptions"),
    ("\u{e8a5}", "Statements"),
    ("\u{e71c}", "Overrides"),
    ("\u{e896}", "Import CSV"),
];

fn main() {
    p::run("Ledger", |cc, shell| App::new(&cc.egui_ctx, shell));
}

enum Effect {
    Date(bool),
    Changed,
    Added(usize),
    Removed,
}

enum Output {
    View(Arc<Snapshot>, Effect),
    Sheet(Sheet),
    Preview(Arc<Preview>),
    Export,
}

struct App {
    shell: Shell,
    page: usize,
    worker: Worker<Output>,
    view: Option<Arc<Snapshot>>,
    import: Option<Import>,
    start: String,
    follow_today: bool,
    code: String,
    plan_search: String,
    plan_filter: usize,
    selected_plan: Option<PlanKey>,
    tx_search: String,
    tx_filter: usize,
    selected_id: Option<u64>,
    remove: Option<(u64, usize)>,
}

impl App {
    fn new(ctx: &Context, shell: Shell) -> Self {
        let mut app = Self {
            shell,
            page: FORECAST,
            worker: Worker::new(ctx),
            view: None,
            import: None,
            start: String::new(),
            follow_today: true,
            code: String::new(),
            plan_search: String::new(),
            plan_filter: 0,
            selected_plan: None,
            tx_search: String::new(),
            tx_filter: 0,
            selected_id: None,
            remove: None,
        };
        app.load();
        app
    }

    fn file(&self) -> PathBuf {
        self.shell.dir.join("ledger.json")
    }

    fn load(&mut self) {
        let file = self.file();
        self.worker.start("Reading local statements…", move || {
            let book = local::load(&file)?;
            Ok(Output::View(
                Arc::new(Snapshot::build(book, Local::now().date_naive())?),
                Effect::Date(true),
            ))
        });
    }

    fn receive(&mut self) {
        let Some(result) = self.worker.take() else {
            return;
        };
        match result {
            Output::Sheet(sheet) => {
                self.import = Some(Import::new(sheet));
                self.page = IMPORT;
            }
            Output::Preview(preview) => {
                if let Some(import) = &mut self.import {
                    import.preview = Some(preview);
                }
                self.page = IMPORT;
            }
            Output::Export => self
                .shell
                .notice("CSV saved. Keep exported financial data private."),
            Output::View(view, effect) => {
                match effect {
                    Effect::Date(auto) => {
                        self.start = view.from.to_string();
                        self.follow_today = auto;
                    }
                    Effect::Added(count) => {
                        self.import = None;
                        self.page = FORECAST;
                        self.shell.notice(format!(
                            "Saved {count} transactions. Review the detected subscriptions."
                        ));
                    }
                    Effect::Removed => {
                        self.selected_id = None;
                        if let Some(import) = &mut self.import {
                            import.preview = None;
                        }
                        self.shell
                            .notice("Import removed. The source CSV is unchanged.");
                    }
                    Effect::Changed => self
                        .shell
                        .notice("Saved. The forecast has been recalculated."),
                }
                if !view.forecasts.contains_key(&self.code) {
                    self.code = view.forecasts.keys().next().cloned().unwrap_or_default();
                }
                self.view = Some(view);
            }
        }
    }

    fn change(
        &mut self,
        effect: Effect,
        edit: impl FnOnce(&mut Book) -> Result<()> + Send + 'static,
    ) {
        let Some(prior) = self.view.clone() else {
            return;
        };
        let file = self.file();
        self.worker
            .start("Updating forecast and saving locally…", move || {
                let mut book = prior.book.clone();
                edit(&mut book)?;
                let next = Snapshot::build(book, prior.from)?;
                local::save(&file, &next.book)?;
                Ok(Output::View(Arc::new(next), effect))
            });
    }

    fn recalculate(&mut self, from: Date, auto: bool) {
        let Some(prior) = self.view.clone() else {
            return;
        };
        self.worker.start("Projecting renewals…", move || {
            Ok(Output::View(
                Arc::new(Snapshot::build(prior.book.clone(), from)?),
                Effect::Date(auto),
            ))
        });
    }

    fn import_action(&mut self, action: Action) {
        let Some(prior) = self.view.clone() else {
            return;
        };
        self.page = IMPORT;
        match action {
            Action::Open(path) => self.worker.start("Reading statement…", move || {
                local::local_path(&path)?;
                Ok(Output::Sheet(Sheet::open(&path)?))
            }),
            Action::Check(sheet, map) => {
                self.worker.start("Checking rows and duplicates…", move || {
                    Ok(Output::Preview(Arc::new(
                        prior.book.statements.preview(&sheet, &map)?,
                    )))
                })
            }
            Action::Commit(preview) => self
                .change(Effect::Added(preview.rows.len()), move |book| {
                    book.statements.import(&preview)
                }),
        }
    }

    fn export(&mut self, plans: bool) {
        let Some(view) = self.view.clone() else {
            return;
        };
        let name = if plans {
            "subscriptions.csv"
        } else {
            "renewals.csv"
        };
        let Some(path) = local::export_path(name) else {
            return;
        };
        self.worker.start("Exporting to a new CSV…", move || {
            local::export(&path, |out| {
                if plans {
                    view.write_plans(out)
                } else {
                    view.write_events(out)
                }
            })?;
            Ok(Output::Export)
        });
    }

    fn rule(&mut self, key: PlanKey, include: Option<bool>) {
        self.change(Effect::Changed, move |book| {
            book.set_rule(key, include);
            Ok(())
        });
    }

    fn toggle(&mut self, id: u64) {
        self.change(Effect::Changed, move |book| {
            ensure!(
                book.statements.get(id).is_some_and(|entry| entry.units < 0),
                "Select a debit to change its exclusion"
            );
            if !book.ignored.remove(&id) {
                book.ignored.insert(id);
            }
            Ok(())
        });
    }

    fn show_plan(&mut self, key: PlanKey) {
        self.selected_plan = Some(key);
        self.plan_filter = 0;
        self.plan_search.clear();
        self.page = PLANS;
    }

    fn forecast(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot) {
        p::header(ui, "Forecast", |ui| {
            if p::primary(ui, t, "Import CSV").clicked() {
                self.page = IMPORT;
            }
            if !view.forecasts.is_empty() && ui.button("Export renewals…").clicked() {
                self.export(false);
            }
        });
        if view.book.statements.rows.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e9d2}",
                "Which costs will repeat?",
                "Drop a statement CSV here. Ledger looks for at least three regularly spaced debits at the same price, then projects a year of renewals.",
            );
            p::panel(ui, t, |ui| {
                ui.label(p::section("Start with a local file"));
                ui.label("1. Choose a UTF-8 CSV with dates, merchants and amounts.");
                ui.label("2. Check direction and currency before importing.");
                ui.label("3. Exclude one-off costs or review missed renewals.");
                ui.label(p::small(
                    t,
                    "No account connection. Data stays in your Windows profile.",
                ));
                if p::primary(ui, t, "Choose statement…").clicked()
                    && let Some(path) = import::pick()
                {
                    self.import_action(Action::Open(path));
                }
            });
            return;
        }
        ScrollArea::vertical().id_salt("forecast").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Forecast from");
                let field = ui.add(TextEdit::singleline(&mut self.start).hint_text("YYYY-MM-DD").desired_width(112.));
                if ui.button("Apply").clicked() || (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                    match date(&self.start, Order::Ymd) {
                        Ok(d) => self.recalculate(d, false),
                        Err(e) => self.worker.error = Some(format!("Forecast date: {e}")),
                    }
                }
                if ui.button("Today").clicked() {
                    self.recalculate(Local::now().date_naive(), true);
                }
                ui.label(p::small(t, format!("{} → {}  ·  end excluded", view.from, view.months[12])));
            });
            if view.forecasts.is_empty() {
                let (title, note) = if view.plans.is_empty() {
                    (
                        "No regular payments yet",
                        "Import more history. Detection needs three distinct dates with consistent gaps for the same merchant, price and currency. Only debits through the forecast date count.",
                    )
                } else {
                    (
                        "No active subscriptions",
                        "Missed or excluded renewals are not counted. Review the detected patterns, or move the forecast date back to the end of your statement.",
                    )
                };
                p::empty(ui, t, "\u{e823}", title, note);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Review subscriptions").clicked() {
                        self.page = PLANS;
                    }
                    if ui.button("View statements").clicked() {
                        self.page = STATEMENTS;
                    }
                    if ui.button("Edit overrides").clicked() {
                        self.page = RULES;
                    }
                });
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(p::small(t, "Currency"));
                for code in view.forecasts.keys() {
                    ui.selectable_value(&mut self.code, code.clone(), code);
                }
                let skipped = view.plans.iter().filter(|p| !p.status.active()).count();
                if ui.button(format!("Review patterns · {skipped} omitted")).clicked() {
                    self.page = PLANS;
                }
            });
            let code = &self.code;
            let Some(f) = view.forecasts.get(code) else { return };
            ui.columns(3, |cols| {
                for (col, (label, value)) in cols.iter_mut().zip([
                    ("Next rolling month", money(f.totals[0], code)),
                    ("Next 12 months", money(f.annual(), code)),
                    ("Active subscriptions", f.plans.to_string()),
                ]) {
                    p::panel(col, t, |ui| {
                        ui.label(p::small(t, label));
                        ui.add(Label::new(RichText::new(&value).font(p::bold(20.)).color(t.accent)).truncate()).on_hover_text(value);
                    });
                }
            });
            ui.label(p::small(t, "Projected charges, not averages. Rolling months start on the chosen day. Export includes each currency separately."));
            let height = (ui.ctx().content_rect().height() - 350.).max(270.);
            ui.columns(2, |cols| {
                p::panel(&mut cols[0], t, |ui| {
                    ui.label(p::section("Upcoming renewals"));
                    ScrollArea::vertical()
                        .id_salt(("calendar", &self.code))
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show_rows(ui, 62., f.events.len(), |ui, range| {
                            for event in &f.events[range] {
                                let plan = &view.plans[event.plan];
                                let title = format!("{}  ·  {}", decimal(plan.key.units, &self.code), plan.name);
                                let detail = format!("{}  ·  {}", event.day, plan.cycle.label());
                                if p::item(ui, t, &title, &detail, false).on_hover_text(title).clicked() {
                                    self.show_plan(plan.key.clone());
                                }
                            }
                        });
                });
                p::panel(&mut cols[1], t, |ui| {
                    ui.label(p::section("Monthly outflow"));
                    let peak = f.totals.iter().copied().max().unwrap_or(0).max(1);
                    ScrollArea::vertical().id_salt("months").max_height(height).auto_shrink([false, false]).show(ui, |ui| {
                        for (n, &total) in f.totals.iter().enumerate() {
                            let begin = view.months[n];
                            let end = view.months[n + 1].pred_opt().unwrap();
                            ui.horizontal(|ui| {
                                ui.label(format!("{} – {}", begin.format("%b %d"), end.format("%b %d")));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let label = decimal(total, &self.code);
                                    ui.add(Label::new(label.as_str()).truncate()).on_hover_text(label);
                                });
                            });
                            p::meter(ui, t, total as f32 / peak as f32, t.series[n % 2]);
                            ui.add_space(7.);
                        }
                    });
                });
            });
        });
    }

    fn subscriptions(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot) {
        p::header(ui, "Subscriptions", |ui| {
            if !view.plans.is_empty() && ui.button("Export all…").clicked() {
                self.export(true);
            }
        });
        if view.plans.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8ee}",
                "No patterns to review",
                "A subscription needs three regularly spaced debits through the forecast date. Try importing more statement history or restoring an excluded debit.",
            );
            return;
        }
        p::filter_bar(
            ui,
            t,
            &mut self.plan_search,
            "Filter merchant or currency…",
            &format!("{} patterns", view.plans.len()),
        );
        ui.horizontal_wrapped(|ui| {
            for (i, label) in ["All", "Active", "Missed", "Excluded"].iter().enumerate() {
                ui.selectable_value(&mut self.plan_filter, i, *label);
            }
            ui.label(p::small(t, format!("As of {}", view.from)));
        });
        let mut filter = p::TextFilter::new(self.plan_search.trim());
        let selected: Vec<_> = view
            .plans
            .iter()
            .filter(|p| {
                let matches = match self.plan_filter {
                    1 => p.status.active(),
                    2 => p.status == Status::Missed,
                    3 => p.status == Status::Excluded,
                    _ => true,
                };
                matches && (filter.matches(&p.name) || filter.matches(&p.key.currency))
            })
            .collect();
        let Some(plan) = selected
            .iter()
            .find(|p| Some(&p.key) == self.selected_plan.as_ref())
            .or(selected.first())
        else {
            ui.label("No patterns match this filter.");
            return;
        };
        ScrollArea::vertical()
            .id_salt("review")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.plan_card(ui, t, plan);
                p::row(
                    ui,
                    t,
                    &[
                        ("Merchant", 0.28, Align::Min),
                        ("Price", 0.21, Align::Max),
                        ("Cadence", 0.2, Align::Min),
                        ("Next", 0.17, Align::Min),
                        ("Status", 0.14, Align::Min),
                    ],
                    true,
                    false,
                );
                let h = (ui.ctx().content_rect().height() - 430.).max(200.);
                ScrollArea::vertical()
                    .id_salt("plans list")
                    .max_height(h)
                    .auto_shrink([false, false])
                    .show_rows(ui, p::ROW, selected.len(), |ui, range| {
                        for p in &selected[range] {
                            let next = if p.status.active() {
                                p.next.to_string()
                            } else {
                                "—".into()
                            };
                            if p::row(
                                ui,
                                t,
                                &[
                                    (&p.name, 0.28, Align::Min),
                                    (&money(p.key.units, &p.key.currency), 0.21, Align::Max),
                                    (p.cycle.label(), 0.2, Align::Min),
                                    (&next, 0.17, Align::Min),
                                    (p.status.label(), 0.14, Align::Min),
                                ],
                                false,
                                p.key == plan.key,
                            )
                            .on_hover_text(&p.name)
                            .clicked()
                            {
                                self.selected_plan = Some(p.key.clone());
                            }
                        }
                    });
            });
    }

    fn plan_card(&mut self, ui: &mut Ui, t: Palette, plan: &Plan) {
        p::panel(ui, t, |ui| {
            ui.add(Label::new(p::section(&plan.name)).truncate())
                .on_hover_text(&plan.name);
            ui.horizontal_wrapped(|ui| {
                p::badge(ui, t, plan.status.label());
                ui.label(format!(
                    "{}  ·  {}  ·  {} charges",
                    money(plan.key.units, &plan.key.currency),
                    plan.cycle.label(),
                    plan.dates.len()
                ));
                if plan.status.active() {
                    ui.label(format!("Next {}", plan.next));
                }
            });
            let dates = plan
                .dates
                .iter()
                .rev()
                .take(6)
                .map(Date::to_string)
                .collect::<Vec<_>>()
                .join("  ·  ");
            ui.add(Label::new(p::small(t, format!("Latest evidence: {dates}"))).truncate())
                .on_hover_text(dates);
            match plan.status {
                Status::Missed => {
                    ui.colored_label(
                        t.warning,
                        format!(
                            "Expected {} but not seen. Omitted unless included below.",
                            plan.expected
                        ),
                    );
                }
                Status::Excluded => {
                    ui.label("Not in totals. Choose Automatic to restore detection.");
                }
                _ => {
                    ui.label(format!(
                        "Projected year: {}  ·  next month: {}",
                        money(plan.year, &plan.key.currency),
                        money(plan.month, &plan.key.currency)
                    ));
                }
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Rule");
                let choice = match plan.status {
                    Status::Included => Some(true),
                    Status::Excluded => Some(false),
                    _ => None,
                };
                for (value, label) in [
                    (None, "Automatic"),
                    (Some(true), "Include missed"),
                    (Some(false), "Exclude"),
                ] {
                    if ui.selectable_label(choice == value, label).clicked() && choice != value {
                        self.rule(plan.key.clone(), value);
                    }
                }
            });
        });
    }

    fn statements(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot) {
        p::header(ui, "Statements", |ui| {
            if p::primary(ui, t, "Import CSV").clicked() {
                self.page = IMPORT;
            }
        });
        let rows = &view.book.statements.rows;
        if rows.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8a5}",
                "No transactions",
                "Drop a CSV here or choose Import CSV to review a local statement.",
            );
            return;
        }
        p::filter_bar(
            ui,
            t,
            &mut self.tx_search,
            "Filter merchant, date or currency…",
            &format!("{} entries", rows.len()),
        );
        ui.horizontal_wrapped(|ui| {
            for (i, s) in ["All", "Debits", "Credits", "Ignored"].iter().enumerate() {
                ui.selectable_value(&mut self.tx_filter, i, *s);
            }
        });
        let mut text = p::TextFilter::new(self.tx_search.trim());
        let entries: Vec<_> = view
            .order
            .iter()
            .map(|&i| &rows[i])
            .filter(|row| {
                let keep = match self.tx_filter {
                    1 => row.units < 0,
                    2 => row.units > 0,
                    3 => view.book.ignored.contains(&row.id),
                    _ => true,
                };
                keep && (text.matches(&row.merchant)
                    || text.matches(&row.currency)
                    || text.matches(&row.date.to_string()))
            })
            .collect();
        let Some(entry) = entries
            .iter()
            .find(|r| Some(r.id) == self.selected_id)
            .or(entries.first())
        else {
            ui.label("No matching transactions.");
            return;
        };
        p::panel(ui, t, |ui| {
            ui.add(Label::new(p::section(&entry.merchant)).truncate())
                .on_hover_text(&entry.merchant);
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{}  ·  {}  ·  import #{}",
                    entry.date,
                    money(entry.units, &entry.currency),
                    entry.batch
                ));
                if entry.units < 0 {
                    let label = if view.book.ignored.contains(&entry.id) {
                        "Restore debit"
                    } else {
                        "Ignore debit"
                    };
                    if ui.button(label).clicked() {
                        self.toggle(entry.id);
                    }
                } else {
                    ui.label(p::small(t, "Credits never count as renewals."));
                }
                if ui.button("Remove import…").clicked() {
                    self.remove = Some((
                        entry.batch,
                        rows.iter().filter(|r| r.batch == entry.batch).count(),
                    ));
                }
            });
        });
        p::row(
            ui,
            t,
            &[
                ("Date", 0.18, Align::Min),
                ("Merchant", 0.39, Align::Min),
                ("Amount", 0.25, Align::Max),
                ("Use", 0.18, Align::Min),
            ],
            true,
            false,
        );
        ScrollArea::vertical().id_salt("entries").show_rows(
            ui,
            p::ROW,
            entries.len(),
            |ui, range| {
                for row in &entries[range] {
                    let kind = if view.book.ignored.contains(&row.id) {
                        "Ignored"
                    } else if row.units > 0 {
                        "Credit"
                    } else if row.date > view.from {
                        "Later"
                    } else {
                        "Debit"
                    };
                    if p::row(
                        ui,
                        t,
                        &[
                            (&row.date.to_string(), 0.18, Align::Min),
                            (&row.merchant, 0.39, Align::Min),
                            (&money(row.units, &row.currency), 0.25, Align::Max),
                            (kind, 0.18, Align::Min),
                        ],
                        false,
                        entry.id == row.id,
                    )
                    .on_hover_text(&row.merchant)
                    .clicked()
                    {
                        self.selected_id = Some(row.id);
                    }
                }
            },
        );
    }

    fn rules(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot) {
        p::header(ui, "Overrides", |ui| {
            if ui.button("Review subscriptions").clicked() {
                self.page = PLANS;
            }
        });
        let rules = &view.book.rules;
        let ignored = &view.book.ignored;
        if rules.is_empty() && ignored.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e71c}",
                "Using automatic detection",
                "Exclude a pattern in Subscriptions or ignore a debit in Statements. You can undo both here.",
            );
            return;
        }
        ScrollArea::vertical().id_salt("overrides").show(ui, |ui| {
            p::panel(ui, t, |ui| {
                ui.label(p::section(format!("Subscription rules · {}", rules.len())));
                ui.label(p::small(t, "Rules follow this merchant, price and currency. Including a missed pattern still requires three regular charges."));
                ScrollArea::vertical().id_salt("plan rules").max_height(252.).show_rows(ui, 62., rules.len(), |ui, range| {
                    for rule in &rules[range] {
                        ui.horizontal(|ui| {
                            if ui.button("Reset").clicked() {
                                self.rule(rule.key.clone(), None);
                            }
                            let status = if rule.include { "Include missed" } else { "Exclude" };
                            let detail = format!("{} · {status}", money(rule.key.units, &rule.key.currency));
                            if p::item(ui, t, &rule.key.merchant, &detail, false).clicked() {
                                if view.plans.iter().any(|p| p.key == rule.key) {
                                    self.show_plan(rule.key.clone());
                                } else {
                                    self.shell.notice("Not enough matching charges for a pattern at the forecast date.");
                                }
                            }
                        });
                    }
                });
            });
            p::panel(ui, t, |ui| {
                ui.label(p::section(format!("Ignored debits · {}", ignored.len())));
                let ids: Vec<_> = ignored.iter().copied().collect();
                ScrollArea::vertical().id_salt("ignored rows").max_height(252.).show_rows(ui, 62., ids.len(), |ui, range| {
                    for &id in &ids[range] {
                        if let Some(entry) = view.book.statements.get(id) {
                            ui.horizontal(|ui| {
                                if ui.button("Restore").clicked() {
                                    self.toggle(id);
                                }
                                let detail = format!("{} · {}", entry.date, money(entry.units, &entry.currency));
                                if p::item(ui, t, &entry.merchant, &detail, false).clicked() {
                                    self.page = STATEMENTS;
                                    self.tx_search.clear();
                                    self.tx_filter = 0;
                                    self.selected_id = Some(id);
                                }
                            });
                        }
                    }
                });
            });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.receive();
        let today = Local::now().date_naive();
        if let Some(view) = &self.view
            && !self.worker.busy()
            && self.remove.is_none()
        {
            let dropped = p::dropped(ctx);
            if !dropped.is_empty() {
                if dropped.len() == 1 {
                    self.import_action(Action::Open(dropped[0].clone()));
                } else {
                    self.worker.error = Some("Drop one CSV statement at a time.".into());
                }
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::O)) {
                if let Some(path) = import::pick() {
                    self.import_action(Action::Open(path));
                }
            } else if self.follow_today && today != view.from {
                self.recalculate(today, true);
            }
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            NAV,
            "Ctrl+O   Open CSV\nCtrl+F   Filter\nCtrl+B   Sidebar",
        );
        let t = self.shell.t;
        p::body(t).show(ctx, |ui| {
            self.worker.banner(ui, t);
            let Some(view) = self.view.clone() else {
                if !self.worker.busy() {
                    p::empty(
                        ui,
                        t,
                        "\u{e7ba}",
                        "Cannot load Ledger",
                        "No changes will be made. Check ledger.json in the data folder, or restore a backup before trying again.",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Retry").clicked() {
                            self.load();
                        }
                        if ui.button("Show data folder").clicked() && p::native::reveal(&self.shell.dir).is_err() {
                            self.shell.notice("Cannot open the local folder.");
                        }
                    });
                }
                return;
            };
            match self.page {
                FORECAST => self.forecast(ui, t, &view),
                PLANS => self.subscriptions(ui, t, &view),
                STATEMENTS => self.statements(ui, t, &view),
                RULES => self.rules(ui, t, &view),
                _ => {
                    if let Some(action) = import::show(ui, t, &mut self.import) {
                        self.import_action(action);
                    }
                }
            }
        });
        if let Some((batch, count)) = self.remove
            && p::dialog(ctx, t, "Remove this statement import?", |ui| {
                ui.label(format!(
                    "Remove all {count} transactions from import #{batch}, including their exclusions and any rules with no remaining charges? You can import the original CSV again."
                ));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        return true;
                    }
                    if ui
                        .button(RichText::new("Remove import").color(t.danger))
                        .clicked()
                    {
                        self.change(Effect::Removed, move |book| book.remove_batch(batch));
                        return true;
                    }
                    false
                })
                .inner
            })
        {
            self.remove = None;
        }
        ctx.request_repaint_after(if self.worker.busy() {
            Duration::from_millis(80)
        } else {
            Duration::from_secs(60)
        });
        self.shell.finish(ctx);
    }
}
