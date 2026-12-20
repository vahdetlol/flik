use super::i18n::{tr, turkish};
use super::{components::*, navigation::Page, theme::*};
use crate::model::{
    Sample,
    processes::{
        Process, ProcessId, ProcessSignal, ProcessSort, ProcessTreeRow, ProcessUsage, Processes,
        UserProcessAction,
    },
};
use crate::{config::Preferences, sampling::Sampler};
use egui::{Align, Button, Rect, RichText, ScrollArea, Stroke, TextEdit, Ui, pos2, vec2};
use std::{collections::HashSet, io, sync::Arc};

#[derive(Default)]
pub struct View {
    query: String,
    pub focus_search: bool,
    filter: Filter,
    // Snapshot-local indices, invalidated whenever a new update arrives.
    rows: Vec<ListRow>,
    matches: usize,
    expanded: HashSet<ProcessId>,
    collapsed_matches: HashSet<ProcessId>,
    rows_valid: bool,
    action: Option<Action>,
    selected: Option<ProcessId>,
    pub summary: Option<[usize; SUMMARY_LIMIT]>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Filter {
    #[default]
    All,
    Running,
    Sleeping,
    Stopped,
    Zombie,
}

impl Filter {
    fn matches(self, p: &Process) -> bool {
        match self {
            Self::All => true,
            Self::Running => p.state == 'R',
            Self::Sleeping => matches!(p.state, 'S' | 'D' | 'I'),
            Self::Stopped => matches!(p.state, 'T' | 't'),
            Self::Zombie => p.state == 'Z',
        }
    }
}

struct Action {
    id: ProcessId,
    name: Arc<str>,
    signal: ProcessSignal,
    request: Option<UserProcessAction>,
    result: Option<io::Result<()>>,
}

const SIGNALS: [(ProcessSignal, &str); 4] = [
    (ProcessSignal::Terminate, "Terminate"),
    (ProcessSignal::Stop, "Suspend"),
    (ProcessSignal::Continue, "Resume"),
    (ProcessSignal::Kill, "Force quit"),
];

impl Action {
    fn new(p: &Process, signal: ProcessSignal) -> Self {
        Self {
            id: p.id,
            name: p.name.clone(),
            signal,
            request: Some(p.user_action(signal)),
            result: None,
        }
    }
}

struct Order {
    sort: ProcessSort,
    descending: bool,
}

enum ListRow {
    Section(&'static str, usize),
    Item {
        index: usize,
        depth: usize,
        usage: ProcessUsage,
        open: Option<bool>,
    },
}

struct Node {
    usage: ProcessUsage,
    visible: bool,
    children: Vec<usize>,
}

fn current_uid() -> Option<u32> {
    #[cfg(target_os = "linux")]
    return Some(rustix::process::getuid().as_raw());
    #[cfg(not(target_os = "linux"))]
    None
}

impl View {
    fn filtering(&self) -> bool {
        self.filter != Filter::All || !self.query.trim().is_empty()
    }

    fn rebuild(&mut self, processes: &Processes, tree: bool, order: &Order) {
        let entries = &processes.entries;
        let uid = current_uid();
        let group = |i: usize| usize::from(uid.is_none() || entries[i].uid != uid);
        let mut roots = [Vec::new(), Vec::new()];
        let mut counts = [0usize; 2];
        let mut nodes: Vec<_> = entries
            .iter()
            .map(|p| Node {
                usage: ProcessUsage::from_process(p),
                visible: false,
                children: Vec::new(),
            })
            .collect();
        for (i, p) in processes.search(&self.query) {
            if self.filter.matches(p) {
                nodes[i].visible = true;
                counts[group(i)] += 1;
                if !tree {
                    roots[group(i)].push(i);
                }
            }
        }
        if tree {
            let mut path: Vec<usize> = Vec::new();
            let traversal = processes.tree();
            for &ProcessTreeRow { index, depth } in &traversal {
                path.truncate(depth);
                if let Some(&parent) = path.last() {
                    nodes[parent].children.push(index);
                } else {
                    roots[group(index)].push(index);
                }
                path.push(index);
            }
            // Fold each subtree once. Keep ancestors of search hits for context.
            for row in traversal.iter().rev() {
                let node = &nodes[row.index];
                let mut usage = node.usage;
                let mut visible = node.visible;
                for &child in &node.children {
                    usage.include(nodes[child].usage);
                    visible |= nodes[child].visible;
                }
                nodes[row.index].usage = usage;
                nodes[row.index].visible = visible;
            }
        }
        if !self.expanded.is_empty() || !self.collapsed_matches.is_empty() {
            let live: HashSet<_> = entries.iter().map(|p| p.id).collect();
            self.expanded.retain(|id| live.contains(id));
            self.collapsed_matches.retain(|id| live.contains(id));
        }
        let filtering = self.filtering();
        let mut stack = Vec::new();
        let push_level = |indices: &[usize], depth: usize, stack: &mut Vec<(usize, usize)>| {
            let start = stack.len();
            stack.extend(
                indices
                    .iter()
                    .copied()
                    .filter(|&i| nodes[i].visible)
                    .map(|i| (i, depth)),
            );
            // Reverse the order for the LIFO stack.
            stack[start..].sort_unstable_by(|&(a, _), &(b, _)| {
                order.sort.compare_usage(
                    (&entries[b], nodes[b].usage),
                    (&entries[a], nodes[a].usage),
                    order.descending,
                )
            });
        };
        self.rows.clear();
        self.matches = counts.iter().sum();
        for (g, label) in ["My applications", "System applications"]
            .into_iter()
            .enumerate()
        {
            if counts[g] == 0 {
                continue;
            }
            self.rows.push(ListRow::Section(label, counts[g]));
            push_level(&roots[g], 0, &mut stack);
            while let Some((index, depth)) = stack.pop() {
                let node = &nodes[index];
                let id = entries[index].id;
                let open = node.children.iter().any(|&i| nodes[i].visible).then(|| {
                    if filtering {
                        !self.collapsed_matches.contains(&id)
                    } else {
                        self.expanded.contains(&id)
                    }
                });
                self.rows.push(ListRow::Item {
                    index,
                    depth,
                    usage: node.usage,
                    open,
                });
                if open == Some(true) {
                    push_level(&node.children, depth + 1, &mut stack);
                }
            }
        }
        self.rows_valid = true;
    }

    pub fn invalidate(&mut self) {
        self.rows.clear();
        self.rows_valid = false;
        self.summary = None;
    }

    pub fn dialog(&mut self, ctx: &egui::Context, sampler: &Sampler) {
        let Some(action) = &mut self.action else {
            return;
        };
        if action.request.is_none() && action.result.is_none() {
            action.result = sampler.action_result();
        }
        let response = egui::Modal::new(egui::Id::unique("process-confirm")).show(ctx, |ui| {
            ui.set_max_width(390.0);
            let label = tr(SIGNALS.iter().find(|(s, _)| *s == action.signal).unwrap().1);
            ui.heading(format!("{label} · PID {}", action.id.pid));
            ui.label(action.name.as_ref());
            if let Some(result) = &action.result {
                match result {
                    Ok(()) => {
                        ui.colored_label(palette().accent, tr("Signal sent."));
                    }
                    Err(error) => {
                        let reason = match error.kind() {
                            io::ErrorKind::PermissionDenied => tr("Permission denied"),
                            io::ErrorKind::NotFound => tr("Process exited or changed"),
                            io::ErrorKind::Unsupported => tr("Unsupported on this system"),
                            _ => tr("Process action failed"),
                        };
                        ui.colored_label(palette().error, format!("{reason} · {error}"));
                    }
                }
                if ui.button(tr("Close")).clicked() {
                    ui.close();
                }
            } else if action.request.is_some() {
                if matches!(
                    action.signal,
                    ProcessSignal::Terminate | ProcessSignal::Kill
                ) {
                    ui.colored_label(palette().warning, tr("Unsaved work may be lost."));
                }
                ui.label(tr("Send this signal to the selected process?"));
                ui.horizontal(|ui| {
                    if ui.button(tr("Cancel")).clicked() {
                        ui.close();
                    }
                    if ui
                        .button(if turkish() {
                            format!("{label} · Onayla")
                        } else {
                            format!("Confirm {label}")
                        })
                        .clicked()
                        && let Some(request) = action.request.take()
                        && let Err(error) = sampler.submit(request)
                    {
                        action.result = Some(Err(error));
                    }
                });
            } else {
                loading(ui, tr("Sending signal…"));
            }
        });
        if response.should_close() && (action.request.is_some() || action.result.is_some()) {
            self.action = None;
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        reading: Option<&Sample<Processes>>,
        prefs: &mut Preferences,
    ) {
        if self.focus_search
            || (self.selected.is_some()
                && self.action.is_none()
                && !egui::Popup::is_any_open(ui.ctx())
                && ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
        {
            self.selected = None;
        }
        if let Some(id) = self.selected {
            if ui.available_width() < 800.0 {
                self.details(ui, reading, id, prefs);
                return;
            }
            egui::Panel::right("process-details")
                .exact_size((ui.available_width() * 0.34).clamp(310.0, 420.0))
                .frame(egui::Frame::new().fill(palette().bar).inner_margin(10))
                .show(ui, |ui| self.details(ui, reading, id, prefs));
        }
        heading(ui, Page::Processes, tr("100% CPU = one logical CPU"), "");
        let filter_changed = ui
            .horizontal(|ui| {
                let width = (ui.available_width() - 150.0).clamp(120.0, 380.0);
                let search = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .id_salt("process-filter")
                        .hint_text(tr("Filter by name, PID, user or command"))
                        .desired_width(width),
                );
                if std::mem::take(&mut self.focus_search) {
                    search.request_focus();
                }
                if ui
                    .add_enabled(!self.query.is_empty(), Button::new(tr("Clear")))
                    .clicked()
                {
                    self.query.clear();
                    search.request_focus();
                    return true;
                }
                ui.menu_button(tr("Columns"), |ui| {
                    ui.small(tr("Name is always visible"));
                    ui.small(tr("Narrow windows hide extra columns."));
                    for (enabled, col) in prefs.process_columns.iter_mut().zip(&COLUMNS[1..]) {
                        ui.checkbox(enabled, tr(col.title));
                    }
                    if ui.button(tr("Show all")).clicked() {
                        prefs.process_columns.fill(true);
                    }
                });
                search.changed()
            })
            .inner;
        let Some(processes) = sample(ui, reading) else {
            return;
        };
        let previous = (self.filter, prefs.process_tree);
        let narrow = ui.available_width() < 560.0;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut prefs.process_tree, tr("Process tree"));
            let states = [
                (Filter::All, tr("All")),
                (Filter::Running, tr("Running")),
                (Filter::Sleeping, tr("Sleeping")),
                (Filter::Stopped, tr("Stopped")),
                (Filter::Zombie, tr("Zombie")),
            ];
            let selected = states
                .iter()
                .find(|(state, _)| *state == self.filter)
                .unwrap()
                .1;
            let mut filters = |ui: &mut Ui| {
                for (state, label) in states {
                    ui.selectable_value(&mut self.filter, state, label);
                }
            };
            if narrow {
                egui::ComboBox::from_id_salt("process-state")
                    .selected_text(selected)
                    .show_ui(ui, filters);
            } else {
                filters(ui);
            }
            reading_errors(
                ui,
                processes.errors.len(),
                processes.errors.iter().any(|e| denied(&e.error)),
                || {
                    processes
                        .errors
                        .iter()
                        .take(8)
                        .map(|e| format!("{} ({}): {}", e.source, e.count, e.error))
                        .collect::<Vec<_>>()
                        .join("\n")
                },
            );
        });
        let previous_sort = prefs.process_sort_column;
        if previous_sort > 0 && !prefs.process_columns[previous_sort - 1] {
            prefs.process_sort_column = 0;
            prefs.descending = false;
        }
        let columns = columns(
            ui.available_width(),
            prefs.process_columns,
            prefs.process_sort_column,
        );
        let mut order = Order {
            sort: COLUMNS[prefs.process_sort_column].key,
            descending: prefs.descending,
        };
        let changed = previous_sort != prefs.process_sort_column
            || previous != (self.filter, prefs.process_tree)
            || filter_changed;
        if changed {
            self.invalidate();
        }
        if filter_changed || previous.0 != self.filter {
            self.collapsed_matches.clear();
        }
        if !self.rows_valid {
            self.rebuild(processes, prefs.process_tree, &order);
        }
        ui.small(format!(
            "{} / {} {} · {}",
            self.matches,
            processes.entries.len(),
            tr("Processes"),
            match (prefs.process_tree, turkish()) {
                (true, true) => "Üst satırlar alt işlemlerin kullanımını da içerir.",
                (true, false) => "Parent rows include subprocess usage.",
                (false, true) => "Ayrıntılar için bir ad seçin.",
                (false, false) => "Select a name for details.",
            }
        ));
        let sorted = header(ui, columns, Some(&mut order));
        if sorted {
            prefs.process_sort_column = COLUMNS
                .iter()
                .position(|c| c.key == order.sort)
                .unwrap_or(2);
            prefs.descending = order.descending;
            self.rebuild(processes, prefs.process_tree, &order);
        }
        let rows = &self.rows;
        if rows.is_empty() {
            empty(
                ui,
                if processes.entries.is_empty() {
                    tr("No processes reported.")
                } else {
                    tr("No matching processes.")
                },
            );
            return;
        }
        let mut list = ScrollArea::vertical()
            .id_salt("process-list")
            .auto_shrink([false, false]);
        if changed || sorted {
            list = list.vertical_scroll_offset(0.0);
        }
        let height = ui.spacing().interact_size.y;
        let mut toggle = None;
        list.show_rows(ui, height, rows.len(), |ui, range| {
            for item in &rows[range] {
                match *item {
                    ListRow::Section(label, count) => {
                        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
                        ui.painter().rect_filled(rect, 2, palette().bar);
                        let rects = cells(rect, columns);
                        column_rules(ui, &rects);
                        let title = format!("{} · {count}", tr(label));
                        cell(
                            ui,
                            rects[0].shrink2(vec2(5.0, 0.0)),
                            RichText::new(title).strong().color(palette().accent),
                            Align::LEFT,
                        );
                    }
                    ListRow::Item {
                        index,
                        depth,
                        usage,
                        open,
                    } => {
                        let process = &processes.entries[index];
                        if row(
                            ui,
                            columns,
                            process,
                            depth,
                            usage,
                            open,
                            prefs,
                            Some(&mut self.selected),
                        ) {
                            toggle = Some(process.id);
                        }
                    }
                }
            }
        });
        if let Some(id) = toggle {
            let overrides = if self.filtering() {
                &mut self.collapsed_matches
            } else {
                &mut self.expanded
            };
            if !overrides.remove(&id) {
                overrides.insert(id);
            }
            self.rows_valid = false;
            ui.ctx().request_repaint();
        }
    }

    fn details(
        &mut self,
        ui: &mut Ui,
        reading: Option<&Sample<Processes>>,
        id: ProcessId,
        prefs: &Preferences,
    ) {
        ui.horizontal(|ui| {
            if ui.button(tr("Close")).on_hover_text("Esc").clicked() {
                self.selected = None;
                ui.ctx().request_repaint();
            }
            ui.heading(format!(
                "{} · PID {}",
                if turkish() { "Süreç" } else { "Process" },
                id.pid
            ));
        });
        let Some(data) = sample(ui, reading) else {
            return;
        };
        let Some(p) = data.entries.iter().find(|p| p.id == id) else {
            empty(ui, tr("Process exited or is no longer visible."));
            return;
        };
        ScrollArea::vertical()
            .id_salt(("detail", id))
            .show(ui, |ui| {
                ui.strong(p.name.as_ref());
                ui.horizontal_wrapped(|ui| {
                    for (signal, label) in SIGNALS {
                        if ui.button(tr(label)).clicked() {
                            self.action = Some(Action::new(p, signal));
                        }
                    }
                });
                section(ui, tr("Identity"));
                metric(ui, tr("Parent PID"), p.ppid.to_string());
                metric(ui, tr("User"), username(p));
                metric(
                    ui,
                    tr("State"),
                    match p.state {
                        'R' => tr("Running").into(),
                        'S' => tr("Sleeping").into(),
                        'D' => tr("Uninterruptible sleep").into(),
                        'I' => tr("Idle").into(),
                        'T' => tr("Stopped").into(),
                        't' => tr("Tracing stop").into(),
                        'Z' => tr("Zombie").into(),
                        other => other.to_string(),
                    },
                );
                metric(
                    ui,
                    tr("Uptime"),
                    optional(p.uptime, |d| {
                        let s = d.as_secs();
                        format!("{}h {:02}m {:02}s", s / 3600, s / 60 % 60, s % 60)
                    }),
                );
                section(ui, tr("Resources"));
                metrics(
                    ui,
                    [
                        ("CPU", percent(p.cpu_percent)),
                        ("GPU", percent(p.gpu_percent)),
                        (tr("CPU average"), percent(p.cpu_average_percent)),
                        (tr("System share"), percent(p.cpu_total_percent)),
                        (tr("Threads"), p.threads.to_string()),
                        (tr("Priority"), p.priority.to_string()),
                        ("Nice", p.nice.to_string()),
                        (tr("Resident"), optional(p.rss_bytes, bytes)),
                        (tr("RAM share"), percent(p.ram_percent)),
                        (tr("Virtual"), bytes(p.virtual_memory_bytes)),
                    ],
                );
                section(ui, tr("Storage I/O"));
                if let Some(io) = &p.io {
                    metric(
                        ui,
                        tr("Read"),
                        rate(io.read_bytes_per_second, prefs.rates_in_bits),
                    );
                    metric(
                        ui,
                        tr("Write"),
                        rate(io.write_bytes_per_second, prefs.rates_in_bits),
                    );
                    metric(ui, tr("Total read"), bytes(io.read_bytes));
                    metric(ui, tr("Total written"), bytes(io.write_bytes));
                } else {
                    empty(ui, tr("No I/O counters available."));
                }
                section(ui, tr("Command line"));
                if let Some(cmd) = p.command_line.as_deref().filter(|cmd| !cmd.is_empty()) {
                    ui.add(
                        egui::Label::new(RichText::new(cmd).monospace())
                            .wrap()
                            .selectable(true),
                    );
                    if p.command_line_truncated {
                        note(ui, tr("Command line truncated."));
                    }
                } else {
                    empty(ui, tr("No command line available."));
                }
            });
    }
}

fn username(p: &Process) -> String {
    p.user
        .as_deref()
        .map(str::to_owned)
        .unwrap_or_else(|| optional(p.uid, |uid| uid.to_string()))
}

pub(super) const SUMMARY_LIMIT: usize = 16;

pub fn summary(
    ui: &mut Ui,
    reading: &Sample<Processes>,
    bottom: f32,
    prefs: &Preferences,
    cache: &mut Option<[usize; SUMMARY_LIMIT]>,
) {
    let data = reading.as_ref().ok();
    let total = data.map(|p| {
        format!(
            "{} {}",
            p.entries.len(),
            if turkish() {
                "süreç · CPU sırasına göre"
            } else {
                "total · sorted by CPU"
            }
        )
    });
    heading(ui, Page::Processes, total.as_deref().unwrap_or(""), "");
    let Some(processes) = sample(ui, Some(reading)) else {
        return;
    };
    if processes.entries.is_empty() {
        empty(ui, tr("No processes reported."));
        return;
    }
    // Keep the dashboard summary focused on CPU and memory.
    let mut enabled = [true; 8];
    enabled[2] = false;
    let columns = columns(ui.available_width(), enabled, 2);
    header(ui, columns, None);
    let step = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let count = ((bottom - ui.next_widget_position().y) / step)
        .floor()
        .clamp(4.0, SUMMARY_LIMIT as f32) as usize;
    let count = count.min(processes.entries.len());
    let extent = vec2(ui.available_width(), step * count as f32);
    if !ui.is_rect_visible(Rect::from_min_size(ui.next_widget_position(), extent)) {
        ui.allocate_space(vec2(extent.x, extent.y - ui.spacing().item_spacing.y));
        return;
    }
    let rows = cache.get_or_insert_with(|| {
        // Maintain a sorted prefix of at most 16 indices. Most candidates only
        // need a comparison with the last displayed process.
        let entries = &processes.entries;
        let mut top = [0; SUMMARY_LIMIT];
        let len = entries.len().min(SUMMARY_LIMIT);
        let compare = |a: usize, b: usize| ProcessSort::Cpu.compare(&entries[a], &entries[b], true);
        for (i, slot) in top[..len].iter_mut().enumerate() {
            *slot = i;
        }
        top[..len].sort_unstable_by(|&a, &b| compare(a, b));
        for i in len..entries.len() {
            if compare(i, top[len - 1]).is_lt() {
                let at = top[..len].partition_point(|&j| compare(j, i).is_lt());
                top.copy_within(at..len - 1, at + 1);
                top[at] = i;
            }
        }
        top
    });
    for &i in &rows[..count] {
        let p = &processes.entries[i];
        row(
            ui,
            columns,
            p,
            0,
            ProcessUsage::from_process(p),
            None,
            prefs,
            None,
        );
    }
}

#[derive(Clone, Copy)]
struct Column {
    title: &'static str,
    key: ProcessSort,
    width: f32,
}

const COLUMNS: [Column; 9] = [
    Column {
        title: "Name",
        key: ProcessSort::Name,
        width: 2.2,
    },
    Column {
        title: "PID",
        key: ProcessSort::Pid,
        width: 0.85,
    },
    Column {
        title: "CPU",
        key: ProcessSort::Cpu,
        width: 0.9,
    },
    Column {
        title: "GPU",
        key: ProcessSort::Gpu,
        width: 0.9,
    },
    Column {
        title: "Memory",
        key: ProcessSort::Rss,
        width: 1.15,
    },
    Column {
        title: "User",
        key: ProcessSort::User,
        width: 1.25,
    },
    Column {
        title: "Threads",
        key: ProcessSort::Threads,
        width: 0.9,
    },
    Column {
        title: "Read",
        key: ProcessSort::ReadRate,
        width: 1.25,
    },
    Column {
        title: "Write",
        key: ProcessSort::WriteRate,
        width: 1.25,
    },
];

// Keep column indices stable when intermediate fields are hidden.
// Reserve space for the sort key first, then fit enabled fields in table order.
fn columns(width: f32, enabled: [bool; 8], sort: usize) -> [f32; 9] {
    let mut weights = [0.0; 9];
    weights[0] = COLUMNS[0].width;
    let mut remaining = width - 155.0;
    for i in std::iter::once(sort).chain(1..COLUMNS.len()) {
        if i == 0 || !enabled[i - 1] || weights[i] > 0.0 {
            continue;
        }
        let cost = COLUMNS[i].width * 86.0 + GAP;
        if remaining >= cost || i == sort {
            weights[i] = COLUMNS[i].width;
            remaining -= cost;
        }
    }
    weights
}

fn layout(ui: &mut Ui, columns: [f32; 9], height: f32) -> [Rect; 9] {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    cells(rect, columns)
}

fn column_rules(ui: &Ui, rects: &[Rect; 9]) {
    let half_gap = ui.spacing().item_spacing.y * 0.5;
    for rect in rects.iter().skip(1).filter(|rect| rect.width() > 0.0) {
        ui.painter().vline(
            rect.left() - GAP * 0.5,
            rect.top() - half_gap..=rect.bottom() + half_gap,
            Stroke::new(1.0, palette().rule),
        );
    }
}

fn header(ui: &mut Ui, columns: [f32; 9], mut order: Option<&mut Order>) -> bool {
    let rects = layout(ui, columns, 24.0);
    if order.is_some() {
        column_rules(ui, &rects);
    }
    let mut changed = false;
    for (col, rect) in COLUMNS.iter().zip(rects) {
        if rect.width() <= 0.0 {
            continue;
        }
        let Some(order) = order.as_deref_mut() else {
            let align = if col.key == ProcessSort::Name {
                Align::LEFT
            } else {
                Align::RIGHT
            };
            cell(
                ui,
                rect,
                RichText::new(tr(col.title))
                    .size(SMALL)
                    .color(palette().muted),
                align,
            );
            continue;
        };
        let selected = col.key == order.sort;
        let label = RichText::new(tr(col.title)).size(SMALL).color(if selected {
            palette().accent
        } else {
            palette().label
        });
        let button = Button::selectable(selected, label).truncate();
        let response = ui.place(rect, button);
        if selected {
            let x = rect.right() - 7.0;
            let y = rect.center().y;
            let dy = if order.descending { 1.5 } else { -1.5 };
            ui.painter().line(
                vec![
                    pos2(x - 3.0, y - dy),
                    pos2(x, y + dy),
                    pos2(x + 3.0, y - dy),
                ],
                Stroke::new(1.3, palette().accent),
            );
        }
        if response
            .on_hover_ui(|ui| {
                ui.label(if turkish() {
                    format!("{} ile sırala", tr(col.title))
                } else {
                    format!("Sort by {}", col.title)
                });
                if col.key == ProcessSort::Gpu {
                    ui.label(if turkish() {
                        "GPU kullanımı kartlar arasında toplanır. Ağaç görünümünde alt süreçler de toplama dahildir. Toplam %100’ü aşabilir. — ölçüm yok demektir."
                    } else {
                        "GPU usage is summed across devices and includes child processes in tree view. Totals can exceed 100%. A dash means no reading."
                    });
                }
            })
            .clicked()
        {
            order.descending = if selected {
                !order.descending
            } else {
                !matches!(
                    col.key,
                    ProcessSort::Name | ProcessSort::Pid | ProcessSort::User
                )
            };
            order.sort = col.key;
            changed = true;
        }
    }
    changed
}

fn row(
    ui: &mut Ui,
    columns: [f32; 9],
    p: &Process,
    depth: usize,
    usage: ProcessUsage,
    open: Option<bool>,
    prefs: &Preferences,
    selection: Option<&mut Option<ProcessId>>,
) -> bool {
    let height = ui.spacing().interact_size.y;
    let rects = layout(ui, columns, height);
    let row = rects[0].union(*rects.iter().rfind(|r| r.width() > 0.0).unwrap_or(&rects[0]));
    if !ui.is_rect_visible(row) {
        return false;
    }
    if selection.as_deref() == Some(&Some(p.id)) {
        ui.painter()
            .rect_filled(row.expand2(vec2(3.0, 1.0)), 2, palette().selected);
    } else if ui.rect_contains_pointer(row) {
        ui.painter()
            .rect_filled(row.expand2(vec2(3.0, 1.0)), 2, palette().track);
    }
    let [name, pid, cpu, gpu, rss, user, threads, read, write] = rects;
    let mut name = name;
    if depth > 0 {
        name.min.x += (depth as f32 * 12.0).min(name.width() * 0.55);
        ui.painter().hline(
            name.left() - 8.0..=name.left() - 2.0,
            name.center().y,
            Stroke::new(1.0, palette().muted),
        );
    }
    let mut toggle = false;
    if selection.is_some() {
        column_rules(ui, &rects);
        ui.painter().hline(
            row.left()..=row.right(),
            row.bottom() + ui.spacing().item_spacing.y * 0.5,
            Stroke::new(1.0, palette().rule),
        );
        if prefs.process_tree {
            let arrow = Rect::from_min_size(name.min, vec2(20.0, height));
            name.min.x = arrow.right();
            if let Some(expanded) = open {
                let response = ui
                    .interact(
                        arrow,
                        ui.make_persistent_id(("branch", p.id)),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tr(if expanded { "Collapse" } else { "Expand" }));
                toggle = response.clicked();
                let center = arrow.center();
                let points = if expanded {
                    [vec2(-4.0, -2.0), vec2(0.0, 2.0), vec2(4.0, -2.0)]
                } else {
                    [vec2(-2.0, -4.0), vec2(2.0, 0.0), vec2(-2.0, 4.0)]
                };
                let color = if response.hovered() {
                    palette().accent
                } else {
                    palette().label
                };
                ui.painter().line(
                    points.map(|offset| center + offset).to_vec(),
                    Stroke::new(1.6, color),
                );
            }
        }
    }
    let display_name = p
        .command_line
        .as_deref()
        .filter(|s| prefs.process_commands && !s.is_empty())
        .unwrap_or(p.name.as_ref());
    let title = if let Some(selected) = selection {
        let id = ui.make_persistent_id(("process", p.id));
        let title = ui
            .interact(name, id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if title.clicked() {
            *selected = Some(p.id);
            ui.ctx().request_repaint();
        }
        let mut area = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(name)
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        area.shrink_clip_rect(name);
        area.add(
            egui::Label::new(display_name)
                .truncate()
                .sense(egui::Sense::hover())
                .selectable(false),
        );
        title
    } else {
        cell(ui, name, RichText::new(display_name), Align::LEFT)
    };
    title.on_hover_ui(|ui| {
        ui.label(format!("{} · PID {} · {}", p.name, p.id.pid, p.state));
        if open.is_some() {
            ui.small(tr("Includes all subprocesses"));
        }
        if let Some(cmd) = p.command_line.as_deref().filter(|s| !s.is_empty()) {
            ui.label(cmd);
        }
    });
    if pid.width() > 0.0 {
        number(ui, pid, p.id.pid.to_string());
    }
    if cpu.width() > 0.0 {
        number(ui, cpu, percent(usage.cpu));
    }
    if gpu.width() > 0.0 {
        number(ui, gpu, percent(usage.gpu));
    }
    if rss.width() > 0.0 {
        number(ui, rss, optional(usage.rss, bytes));
    }
    if user.width() > 0.0 {
        cell(
            ui,
            user,
            RichText::new(username(p)).color(palette().label),
            Align::RIGHT,
        );
    }
    if threads.width() > 0.0 {
        number(ui, threads, usage.threads.to_string());
    }
    if read.width() > 0.0 {
        number(ui, read, rate(usage.read, prefs.rates_in_bits));
    }
    if write.width() > 0.0 {
        number(ui, write, rate(usage.write, prefs.rates_in_bits));
    }
    toggle
}
