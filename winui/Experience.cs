using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private string forecastCurrency = "";
    private bool saving;
    private int? planMode;
    private (int index, ulong revision)? planTarget;
    private (int index, ulong revision)? statementTarget;
    private bool followToday = true;
    private DateOnly displayedDay = DateOnly.FromDateTime(DateTime.Today);
    private Microsoft.UI.Dispatching.DispatcherQueueTimer? dayCheck;
    private readonly Dictionary<int, TextBox> searches = [];

    private async Task WriteAsync(object request)
    {
        if (saving) throw new InvalidOperationException("A save is already in progress.");
        saving = true;
        try { await CallAsync(request); }
        finally { saving = false; }
    }

    private void BuildPages()
    {
        CanClosePreviewAsync = async () => !Busy && (!hasPendingStatement ||
            await ConfirmAsync("Discard this import?", "The column mapping and uncommitted rows will be lost.", "Discard"));
        ReceivePathsAsync = ReviewStatement;
        EnableStatementDrop();
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => { if (!Busy) await GuardAsync(ChooseStatement); });
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            if (!Busy && searches.TryGetValue(hostIndex, out var box))
            {
                box.Focus(FocusState.Keyboard);
                box.SelectAll();
                box.StartBringIntoView();
            }
        });
        AddLedgerPage("Forecast", "\uE9D2", "forecast", "Select a renewal to inspect its evidence. Totals use scheduled charges, not monthly averages.");
        AddLedgerPage("Subscriptions", "\uE8EF", "plans", "Select a recurring pattern to inspect its evidence or change its projection. Missed charges are not projected automatically.");
        AddLedgerPage("Statements", "\uE8A5", "statements", "Select a debit to exclude or restore it. Select any entry to review and remove its import.");
        AddLedgerPage("Overrides", "\uE713", "overrides", "Manual rules and ignored debits, even when a pattern is no longer detected.");
        AddStatementImport();
        dayCheck = Root.DispatcherQueue.CreateTimer();
        dayCheck.Interval = TimeSpan.FromMinutes(1);
        dayCheck.Tick += (_, _) =>
        {
            if (!followToday || hostIndex is < 0 or > 3 || hostClosing || hostDialog || hostCheckingClose || Busy ||
                Microsoft.UI.Xaml.Input.FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox or ComboBox) return;
            if (displayedDay != DateOnly.FromDateTime(DateTime.Today)) GoTo(hostIndex);
        };
        dayCheck.Start();
    }

    partial void OnPreviewClosed() => dayCheck?.Stop();

    private void ShowPlan(int index, ulong revision)
    {
        planMode = 0;
        planTarget = (index, revision);
        GoTo(1);
    }

    private void AfterImport(int count)
    {
        forecastCurrency = "";
        GoTo(0);
        Notify($"Imported {count} transactions. For an older statement, choose Latest row.", InfoBarSeverity.Success);
    }

    private async Task ExportLedger(string title, string kind, ulong revision)
    {
        if (Busy) return;
        saving = true;
        try
        {
            if (await OpenFolderAsync() is not string folder) return;
            var name = new TextBox { Header = "New CSV filename", Text = $"Ledger {title} {DateTime.Now:yyyyMMdd-HHmmss}", MaxLength = 180 };
            var dialog = new ContentDialog
            {
                XamlRoot = Root.XamlRoot, Title = "Export all currencies",
                Content = Stack(name, Hint(kind == "plans"
                    ? "Includes missed and excluded patterns, evidence dates and totals. Filters do not limit this report."
                    : "Includes every projected renewal. The selected currency and filters do not limit this report.")),
                PrimaryButtonText = "Export", CloseButtonText = "Cancel"
            };
            if (await ShowDraft(dialog) != ContentDialogResult.Primary) return;
            string file = name.Text.Trim();
            if (file.Length == 0 || file.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                throw new InvalidDataException("Enter a new CSV filename.");
            if (!file.EndsWith(".csv", StringComparison.OrdinalIgnoreCase)) file += ".csv";
            await CallAsync(new { op = "export", kind, path = Path.Combine(folder, file), revision });
            Notify($"Exported all currencies to {file}.", InfoBarSeverity.Success);
        }
        finally { saving = false; }
    }

    private static async Task ShowLedgerFolder()
    {
        string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Rusty", "Ledger.WinUI");
        var folder = await Windows.Storage.StorageFolder.GetFolderFromPathAsync(path);
        if (!await Launcher.LaunchFolderAsync(folder)) throw new IOException("Could not show the Ledger data folder.");
    }

    private void AddLedgerPage(string title, string glyph, string kind, string description)
    {
        var panel = Stack(Caption("Reading the local profile…"));
        panel.Spacing = 12;
        var import = ActionButton("Import CSV", () =>
        {
            GoTo(4);
            return hasPendingStatement ? Task.CompletedTask : ChooseStatement();
        }, true);
        var commands = RustyUi.Toolbar();
        ulong revision = 0;
        string filter = "";
        int page = hostPages.Count, mode = 0;
        string[] categories = kind switch
        {
            "forecast" => ["Next 12 months", "Next month", "Next 3 months"],
            "plans" => ["All patterns", "Projected", "Missed", "Excluded", "Included", "All omitted"],
            "statements" => ["All transactions", "Eligible debits", "Credits", "Ignored", "Future debits", "All debits"],
            _ => ["All overrides", "Projection rules", "Ignored debits"]
        };
        int generation = 0;
        if (kind is "forecast" or "plans")
            commands.Children.Add(ActionButton(kind == "forecast" ? "Export renewals" : "Export all",
                () => ExportLedger(title, kind, revision)));
        commands.Children.Add(import);
        async Task Load(int offset)
        {
            int request = ++generation;
            var target = kind == "plans" ? planTarget : kind == "statements" ? statementTarget : null;
            if (kind == "plans" && planMode is int desired)
            {
                planTarget = null;
                planMode = null;
                mode = desired;
                filter = "";
            }
            if (target is { } requested)
            {
                if (kind == "statements") statementTarget = null;
                mode = 0;
                filter = "";
                offset = requested.index / 100 * 100;
            }
            var data = await CallAsync(new { op = "view", kind, filter, mode, offset, currency = forecastCurrency });
            if (request != generation) return;
            if (offset > 0 && data.GetProperty("rows").GetArrayLength() == 0) { await Load(0); return; }
            revision = data.GetProperty("revision").GetUInt64();
            followToday = data.GetProperty("live").GetBoolean();
            displayedDay = DateOnly.ParseExact(data.GetProperty("date").ToString(), "yyyy-MM-dd", System.Globalization.CultureInfo.InvariantCulture);
            panel.Children.Clear();
            int entries = data.GetProperty("entries").GetInt32();
            Border? chart = null;
            if (kind == "forecast")
            {
                var start = new TextBox { Header = "Forecast from", Text = data.GetProperty("date").ToString(),
                    PlaceholderText = "YYYY-MM-DD", MaxLength = 10 };
                AutomationProperties.SetHelpText(start, "Start date in YYYY-MM-DD format");
                var currencies = data.GetProperty("currencies").EnumerateArray().Select(x => x.ToString()).ToArray();
                forecastCurrency = data.GetProperty("currency").ToString();
                var currency = Choice("Currency", currencies, Array.IndexOf(currencies, forecastCurrency));
                currency.IsEnabled = currencies.Length != 0;
                async Task Apply(string? day)
                {
                    if (day != data.GetProperty("date").ToString() ||
                        (followToday && currency.SelectedItem?.ToString() == forecastCurrency))
                        await CallAsync(new { op = "date", date = day });
                    forecastCurrency = currency.SelectedItem?.ToString() ?? "";
                    await Load(0);
                }
                var controls = RustyUi.Toolbar(ActionButton("Apply", () => Apply(start.Text), true),
                    ActionButton("Today", () => Apply(null)));
                OnEnter(start, () => Apply(start.Text));
                if (data.GetProperty("latest").ValueKind == JsonValueKind.String)
                    controls.Children.Add(ActionButton("Latest row", () => Apply(data.GetProperty("latest").ToString())));
                controls.VerticalAlignment = VerticalAlignment.Bottom;
                panel.Children.Add(Card(Stack(RustyUi.Pair(RustyUi.Cells((start, 1.25), (currency, 1)), controls, 580),
                    RustyUi.Toolbar(RustyUi.Badge(followToday ? "Following today" : "Custom start"),
                    Caption($"{data.GetProperty("date")} to {data.GetProperty("end")} (end excluded)")))));
                if (data.TryGetProperty("summary", out var summary)) chart = ShowForecast(panel, summary);
                else if (entries > 0)
                    panel.Children.Add(RustyUi.Empty("\uE9D2", "No active renewals", currencies.Length == 0
                        ? "Detection needs three charge dates at the same merchant, price and currency. For an older statement, try Latest row."
                        : "Missed and excluded charges are omitted. Review the patterns or choose another currency or forecast date."));
                if (data.GetProperty("omitted").GetInt32() > 0)
                    panel.Children.Add(RustyUi.Toolbar(ActionButton("Review omitted patterns", () =>
                    {
                        planMode = 5;
                        GoTo(1);
                        return Task.CompletedTask;
                    }), Caption($"{data.GetProperty("omitted")} omitted   ·   {data.GetProperty("missed")} missed across currencies")));
                if (entries > 0 && chart == null)
                {
                    searches.Remove(page);
                    return;
                }
            }
            if (entries == 0)
            {
                searches.Remove(page);
                panel.Children.Add(RustyUi.Empty("\uE896", "Start with a statement",
                    "Drop a CSV or TSV file, or choose Import CSV to paste rows. Check the columns and preview the transactions before saving."));
                return;
            }
            var register = Stack();
            if (kind == "forecast") register.Children.Add(Heading("Scheduled renewals"));
            else register.Children.Add(RustyUi.Toolbar(RustyUi.Badge($"As of {data.GetProperty("date")}"), Caption($"{entries:N0} stored transactions")));
            register.Children.Add(Hint(description));
            var search = searches[page] = new TextBox { Header = "Search  ·  Ctrl+F", Text = filter,
                PlaceholderText = kind == "plans" ? "Merchant or currency" : "Merchant, currency or date" };
            var category = Choice(kind == "forecast" ? "Renewal list" : "Show", categories, mode);
            async Task Filter()
            {
                filter = search.Text.Trim();
                mode = category.SelectedIndex;
                await Load(0);
            }
            OnEnter(search, Filter);
            var searchButton = ActionButton("Filter", Filter);
            searchButton.VerticalAlignment = VerticalAlignment.Bottom;
            var reset = IconButton("\uE711", "Clear search and reset filter");
            reset.Click += async (_, _) => await GuardAsync(async () =>
            {
                filter = "";
                mode = 0;
                await Load(0);
            });
            bool filtered = filter.Length > 0 || mode != 0;
            reset.Visibility = ShowIf(filtered);
            var actions = RustyUi.Toolbar(searchButton, reset);
            actions.VerticalAlignment = VerticalAlignment.Bottom;
            register.Children.Add(RustyUi.Pair(category, Row(new Grid(), search, actions), 430, .61));
            if (kind == "forecast" && filtered)
                register.Children.Add(Hint("Filters narrow the list, not the forecast totals or export."));
            var card = Card(register);
            panel.Children.Add(chart == null ? card : RustyUi.Pair(chart, card, 885, .69));
            var rows = data.GetProperty("rows");
            if (rows.GetArrayLength() == 0)
            {
                register.Children.Add(filtered
                    ? RustyUi.Empty("\uE721", "No matches", "Clear the filter or try a different search.")
                    : kind == "overrides"
                        ? RustyUi.Empty(glyph, "No overrides", "Rules set in Subscriptions and debits ignored in Statements will appear here.")
                        : RustyUi.Empty(glyph, "No patterns yet", "Check for three matching charge dates, or adjust the forecast start date."));
                return;
            }
            bool plans = kind == "plans";
            var list = RegisterList(kind == "forecast" ? "Dated renewals, choose to see charge evidence" : title,
                kind switch { "forecast" => "Date and cadence", "plans" => "Pattern", "overrides" => "Override", _ => "Transaction" }, plans);
            list.IsItemClickEnabled = true;
            int i = 0;
            foreach (var row in rows.EnumerateArray())
            {
                var line = RegisterRow(row.GetProperty("name").ToString(), row.GetProperty("detail").ToString(),
                    row.GetProperty("amount").ToString(), plans ? row.GetProperty("annual").ToString() : null);
                line.Tag = i++;
                list.Items.Add(line);
            }
            list.ItemClick += async (_, args) => await GuardAsync(async () =>
            {
                var row = rows[(int)((FrameworkElement)args.ClickedItem).Tag];
                if (kind == "forecast") { ShowPlan(row.GetProperty("id").GetInt32(), data.GetProperty("revision").GetUInt64()); return; }
                if (kind == "overrides" && row.GetProperty("kind").ToString() == "entry")
                {
                    statementTarget = (row.GetProperty("position").GetInt32(), data.GetProperty("revision").GetUInt64());
                    GoTo(2);
                    return;
                }
                if (await Inspect(row, data.GetProperty("revision").GetUInt64()))
                {
                    await Load(offset);
                    Notify(hasPendingStatement ? "Saved. Check the pending statement again before importing." : "Saved to the local profile.", InfoBarSeverity.Success);
                }
            });
            register.Children.Add(list);
            register.Children.Add(Pager(data, Load));
            if (target is { } selected && hostIndex == page && !Busy && !hostDialog)
            {
                int index = selected.index - offset;
                if (selected.revision != revision || index < 0 || index >= rows.GetArrayLength())
                {
                    Notify("The register changed. Select the entry again.");
                    return;
                }
                list.ScrollIntoView(list.Items[index]);
                if (await Inspect(rows[index], revision)) await Load(offset);
            }
        }
        async Task Open()
        {
            try { await Load(0); }
            catch (PreviewException)
            {
                panel.Children.Clear();
                panel.Children.Add(Card(Stack(Heading("Cannot load Ledger"), Hint("Check access to the local profile. Unreadable data will not be replaced."),
                    RustyUi.Toolbar(ActionButton("Retry", Open), ActionButton("Show data folder", ShowLedgerFolder)))));
                throw;
            }
        }
        AddPage(title, glyph, new ScrollViewer { Content = panel }, Open, commands);
    }

    private static ListView RegisterList(string name, string detail, bool plans = false)
    {
        var header = RustyUi.Inset(RegisterRow("Merchant", detail, "Amount", plans ? "12 months" : null, true));
        header.Padding = new Thickness(12, 6, 14, 6);
        var list = new ListView
        {
            Header = header, SelectionMode = ListViewSelectionMode.None, ItemContainerStyle = StyleFor("ResultItem"), MaxHeight = 510
        };
        AutomationProperties.SetName(list, name);
        return list;
    }

    private static Grid RegisterRow(string merchant, string detail, string amount, string? annual = null, bool header = false)
    {
        TextBlock Field(string text, bool numeric = false)
        {
            var field = RustyUi.Cell(text, numeric, header);
            field.TextWrapping = TextWrapping.Wrap;
            if (!numeric && !header) field.MaxLines = 3;
            return field;
        }
        var row = annual == null
            ? RustyUi.Cells((Field(merchant), 2.1), (Field(detail), 2.4), (Field(amount, true), 1.5))
            : RustyUi.Cells((Field(merchant), 2), (Field(detail), 2.8), (Field(amount, true), 1.4), (Field(annual, true), 1.4));
        if (!header)
        {
            string description = $"{merchant} · {detail} · {amount}" + (annual == null ? "" : $" · 12 months: {annual}");
            AutomationProperties.SetName(row, description);
            ToolTipService.SetToolTip(row, description);
        }
        return row;
    }

    private static Border ShowForecast(StackPanel panel, JsonElement summary)
    {
        panel.Children.Add(RustyUi.Tiles(new[] {
            RustyUi.Metric("Active plans", summary.GetProperty("plans").ToString()),
            RustyUi.Metric("Rolling month", summary.GetProperty("month").ToString()),
            RustyUi.Metric("Next 12 months", summary.GetProperty("annual").ToString())
        }, 192, 3));
        var halves = new[] { Stack(), Stack() };
        int index = 0;
        foreach (var month in summary.GetProperty("months").EnumerateArray())
        {
            string text = $"{month.GetProperty("date")} through {month.GetProperty("last")}   ·   {month.GetProperty("cost")}";
            var bar = new ProgressBar { Maximum = 100, Value = month.GetProperty("percent").GetInt32(),
                VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Stretch };
            AutomationProperties.SetName(bar, text);
            var cost = RustyUi.Cell(month.GetProperty("cost").ToString(), numeric: true);
            cost.TextWrapping = TextWrapping.Wrap;
            var label = RustyUi.Cell(month.GetProperty("date").ToString(), muted: true);
            var row = Row(label, RustyUi.Cells((bar, 1), (cost, 1.6)), new Grid());
            ToolTipService.SetToolTip(row, text);
            halves[index++ / 6].Children.Add(row);
        }
        var chart = Card(Stack(Heading("Renewal cost by month"), RustyUi.Tiles(halves, 315, 2),
            Hint("Months start on the dates shown. Each bar compares that month with the highest cost in this currency.")));
        chart.VerticalAlignment = VerticalAlignment.Top;
        return chart;
    }

    private async Task<bool> Inspect(JsonElement row, ulong revision)
    {
        var id = row.GetProperty("id").GetUInt64();
        string name = row.GetProperty("name").ToString();
        string detail = $"{row.GetProperty("amount")}   ·   {row.GetProperty("detail")}";
        if (row.GetProperty("kind").ToString() == "rule")
        {
            var plan = row.GetProperty("plan");
            var rule = new ContentDialog
            {
                XamlRoot = Root.XamlRoot, Title = name, PrimaryButtonText = "Reset to automatic", CloseButtonText = "Cancel",
                SecondaryButtonText = plan.ValueKind == JsonValueKind.Number ? "Review pattern" : "",
                Content = Hint($"{detail}\n\nReset removes this rule, not the underlying transactions." +
                    (plan.ValueKind == JsonValueKind.Number ? "" : "\n\nThere are not enough matching dates for a current pattern."))
            };
            var answer = await ShowDraft(rule);
            if (answer == ContentDialogResult.Secondary) { ShowPlan(plan.GetInt32(), revision); return false; }
            if (answer != ContentDialogResult.Primary) return false;
            await WriteAsync(new { op = "reset_rule", revision, id });
            return true;
        }
        var panel = Stack(Hint(detail));
        var dialog = new ContentDialog { XamlRoot = Root.XamlRoot, Title = name, Content = new ScrollViewer { Content = panel }, CloseButtonText = "Cancel" };
        if (row.GetProperty("kind").ToString() == "plan")
        {
            string status = row.GetProperty("status").ToString();
            var dates = string.Join(", ", row.GetProperty("dates").EnumerateArray().Select(d => d.ToString()));
            var rule = Choice("Projection rule", ["Automatic", "Include even if missed", "Exclude"],
                status switch { "Included" => 1, "Excluded" => 2, _ => 0 });
            if (status == "Missed") panel.Children.Add(Hint("The expected payment did not appear. Include missed to resume the schedule without adding past transactions."));
            if (status == "Excluded") panel.Children.Add(Hint("This pattern is not in totals. Automatic restores detection."));
            Grid Reading(string label, string value)
            {
                var field = RustyUi.Cell(value, numeric: true);
                field.TextWrapping = TextWrapping.Wrap;
                return RustyUi.Cells((Hint(label), 1), (field, 1.1));
            }
            panel.Children.Add(RustyUi.Inset(Stack(
                Reading("Expected after last", row.GetProperty("expected").ToString()),
                Reading("Next projected", row.GetProperty("next").GetString() ?? "Not projected"),
                Reading("Rolling month", row.GetProperty("month").ToString()),
                Reading("Next 12 months", row.GetProperty("annual").ToString()))));
            panel.Children.Add(Hint($"{row.GetProperty("observed")} observed dates, latest first (up to ten):\n{dates}"));
            panel.Children.Add(rule);
            panel.Children.Add(Hint("This only changes estimates for this merchant, price and currency. It does not cancel or make payments."));
            dialog.PrimaryButtonText = "Apply rule";
            if (await ShowDraft(dialog) != ContentDialogResult.Primary) return false;
            string mode = rule.SelectedIndex switch { 1 => "include", 2 => "exclude", _ => "auto" };
            await WriteAsync(new { op = "rule", revision, id, mode });
        }
        else
        {
            bool ignored = row.GetProperty("ignored").GetBoolean();
            var batch = row.GetProperty("batch").GetUInt64();
            int count = row.GetProperty("count").GetInt32();
            panel.Children.Add(Hint($"Import #{batch} contains {count} transactions. Credits, ignored debits and charges after the forecast date do not influence detection."));
            if (row.GetProperty("debit").GetBoolean()) dialog.PrimaryButtonText = ignored ? "Restore debit" : "Ignore debit";
            dialog.SecondaryButtonText = "Remove import";
            var action = await ShowDraft(dialog);
            if (action == ContentDialogResult.Primary) await WriteAsync(new { op = "ignore", revision, id, ignore = !ignored });
            else if (action == ContentDialogResult.Secondary && await ConfirmAsync($"Remove import #{batch}?",
                $"Remove all {count} transactions and any orphaned rules? This also clears any pending statement preview. Your source file will not be changed.", "Remove import"))
            {
                await WriteAsync(new { op = "remove", revision, id = batch, count, confirmed = true });
                EmptyImport();
            }
            else return false;
        }
        return true;
    }
}
