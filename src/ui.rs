//! Rendering of the TUI with ratatui. Popup scroll bounds follow the current viewport.

use crate::app::{App, GpuTab, Mode, ReviewScroll, View, format_age};
use crate::plan::render_plan;
use crate::units::format_bytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, Padding, Paragraph, Row, Table, TableState, Tabs,
    Wrap,
};

const HELP: &str = "\
↑↓, PgUp/PgDn   move by row or page
Home / End      first / last row
Enter           process details (path, command line, parent, user...)
Space           select / unselect the process
a               select / unselect everything visible
k               terminate the selection (or the process under the cursor)
p               apply a profile from the configuration
/               filter by name, command line or PID (Enter keeps it, Esc clears it)
g               switch between processes and applications
Tab / Shift+Tab next / previous GPU (several GPUs only)
r               refresh now
?               this help
q or Esc        quit

Nothing is terminated without a confirmation. Protected processes are always refused.";

fn usage_color(ratio: f64) -> Color {
    if ratio >= 0.9 {
        Color::Red
    } else if ratio >= 0.7 {
        Color::Yellow
    } else {
        Color::Green
    }
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let gpu_lines = app.inventory.gpus.len() as u16;
    let tab_line = u16::from(app.is_multi_gpu());
    let [gpus_area, tabs_area, table_area, footer_area] = Layout::vertical([
        Constraint::Length(gpu_lines),
        Constraint::Length(tab_line),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    draw_gpus(frame, app, gpus_area);
    if app.is_multi_gpu() {
        draw_tabs(frame, app, tabs_area);
    }
    match app.view {
        View::Processes => draw_processes(frame, app, table_area),
        View::Apps => draw_apps(frame, app, table_area),
    }
    draw_footer(frame, app, footer_area);

    match &app.mode {
        Mode::Confirm(plan) => draw_review(
            frame,
            ReviewDialog::Confirm(plan.actions.len()),
            &render_plan(plan),
            &mut app.review,
        ),
        Mode::Help => draw_review(frame, ReviewDialog::Info("Help"), HELP, &mut app.review),
        Mode::Results(report) => {
            draw_review(frame, ReviewDialog::Info("Result"), report, &mut app.review)
        }
        Mode::Details(text) => draw_review(
            frame,
            ReviewDialog::Info("Process details"),
            text,
            &mut app.review,
        ),
        Mode::Profiles { cursor } => draw_profiles(frame, app, *cursor),
        Mode::Normal | Mode::Filter => {}
    }
}

enum ReviewDialog {
    Confirm(usize),
    Info(&'static str),
}

fn draw_review(frame: &mut Frame, dialog: ReviewDialog, text: &str, scroll: &mut ReviewScroll) {
    let body = Paragraph::new(text).wrap(Wrap { trim: false });
    let (title, keys) = match dialog {
        ReviewDialog::Confirm(count) => {
            let title = format!(
                "Confirm | {count} {}",
                if count == 1 { "target" } else { "targets" }
            );
            let keys = if count == 0 {
                "Esc close"
            } else {
                "y confirm  Esc cancel"
            };
            (title, keys)
        }
        ReviewDialog::Info(title) => (title.into(), "Esc close"),
    };
    let Some((list, commands, lines)) = draw_modal(frame, &title, &body, keys.len()) else {
        scroll.too_small = true;
        return;
    };
    scroll.too_small = false;
    let width = list.width;
    scroll.page = list.height;
    scroll.maximum = lines.saturating_sub(list.height);
    scroll.offset = scroll.offset.min(scroll.maximum);
    frame.render_widget(body.scroll((scroll.offset, 0)), list);
    let hint = ["  Up/Down PgUp/PgDn Home/End scroll", "  ↑↓ scroll"]
        .into_iter()
        .find(|hint| scroll.maximum > 0 && keys.len() + hint.chars().count() <= usize::from(width))
        .unwrap_or("");
    frame.render_widget(Paragraph::new(format!("{keys}{hint}")).bold(), commands);
}

/// Draws the common frame and reserves a fixed command row below the wrapped body.
fn draw_modal(
    frame: &mut Frame,
    title: &str,
    body: &Paragraph<'_>,
    min_command_width: usize,
) -> Option<(Rect, Rect, u16)> {
    let screen = frame.area();
    // Keep a strip of the inventory visible. Give the space back to the text on tiny terminals.
    let margin = if screen.width >= 40 { 2 } else { 0 };
    let padding = u16::from(screen.width >= 40);
    let width = (body.line_width().clamp(48, 84) as u16 + 2 + 2 * padding)
        .min(screen.width.saturating_sub(2 * margin));
    let height = screen
        .height
        .saturating_sub(if screen.height >= 10 { 2 } else { 0 });
    let surface = Style::default()
        .bg(Color::Rgb(31, 40, 53))
        .fg(Color::Rgb(233, 238, 244));
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(padding))
        .style(surface)
        .border_style(Style::default().fg(Color::Rgb(141, 170, 199)));
    let inner_width = width.saturating_sub(2 + 2 * padding);
    let lines = u16::try_from(body.line_count(inner_width.max(1))).unwrap_or(u16::MAX);
    let popup = screen.centered(
        Constraint::Length(width),
        Constraint::Length(height.min(lines.saturating_add(3))),
    );
    frame.render_widget(Clear, popup);
    let inner = block.inner(popup);
    if inner.height < 2 || usize::from(inner.width) < min_command_width.max(title.len() + 2) {
        let message = Paragraph::new("Resize terminal or press Esc")
            .style(surface)
            .wrap(Wrap { trim: false });
        frame.render_widget(message, popup);
        return None;
    }
    frame.render_widget(block, popup);
    let [list, commands] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
    Some((list, commands, lines))
}

fn draw_gpus(frame: &mut Frame, app: &App, area: Rect) {
    let rows = Layout::vertical(vec![Constraint::Length(1); app.inventory.gpus.len()]).split(area);
    for (summary, row) in app.inventory.gpus.iter().zip(rows.iter()) {
        let total = summary.gpu.total_bytes.max(1);
        let ratio = (summary.used_bytes as f64 / total as f64).clamp(0.0, 1.0);
        let label = format!(
            "GPU {} {}  {} / {}  (unattributed {})",
            summary.gpu.index,
            summary.gpu.name,
            format_bytes(summary.used_bytes),
            format_bytes(summary.gpu.total_bytes),
            format_bytes(summary.unattributed_bytes),
        );
        frame.render_widget(
            Gauge::default()
                .ratio(ratio)
                .label(label)
                .gauge_style(Style::default().fg(usage_color(ratio)).bg(Color::DarkGray)),
            *row,
        );
    }
}

fn draw_tabs(frame: &mut Frame, app: &App, area: Rect) {
    let mut titles = vec!["All GPUs".to_string()];
    titles.extend(
        app.inventory
            .gpus
            .iter()
            .map(|g| format!("GPU {}", g.gpu.index)),
    );
    let selected = match app.tab {
        GpuTab::All => 0,
        GpuTab::Gpu(i) => i + 1,
    };
    frame.render_widget(
        Tabs::new(titles)
            .select(selected)
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        area,
    );
}

fn table_title(app: &App, what: &str, count: usize) -> String {
    let mut title = format!(" {what} ({count})");
    if !app.filter.is_empty() {
        title.push_str(&format!("  filter: {}", app.filter));
    }
    if !app.selected.is_empty() {
        title.push_str(&format!("  {} selected", app.selected.len()));
    }
    title.push(' ');
    title
}

fn draw_processes(frame: &mut Frame, app: &App, area: Rect) {
    let rows = app.rows();
    let show_gpu = app.is_multi_gpu() && app.tab == GpuTab::All;
    let mut header = vec!["", "PID", "NAME", "DEDICATED", "SHARED", "AGE", "FLAGS"];
    let mut widths = vec![
        Constraint::Length(3),
        Constraint::Length(7),
        Constraint::Min(16),
        Constraint::Length(11),
        Constraint::Length(10),
        Constraint::Length(8),
        Constraint::Length(10),
    ];
    if show_gpu {
        header.push("GPU");
        widths.push(Constraint::Length(5));
    }
    let body: Vec<Row> = rows
        .iter()
        .map(|r| {
            let mut flags = Vec::new();
            if r.protected {
                flags.push("protected");
            }
            if r.suspect {
                flags.push("?");
            }
            let mut cells = vec![
                if r.selected {
                    "[x]".to_string()
                } else {
                    "[ ]".to_string()
                },
                r.pid.to_string(),
                r.name.clone(),
                format_bytes(r.dedicated),
                format_bytes(r.shared),
                r.age_secs.map_or_else(|| "-".to_string(), format_age),
                flags.join(" "),
            ];
            if show_gpu {
                cells.push(r.gpus.clone());
            }
            let style = if r.protected {
                Style::default().fg(Color::DarkGray)
            } else {
                Style::default()
            };
            Row::new(cells).style(style)
        })
        .collect();
    let table = Table::new(body, widths)
        .header(Row::new(header).style(Style::default().add_modifier(Modifier::BOLD)))
        .block(Block::default().borders(Borders::TOP).title(table_title(
            app,
            "Processes",
            rows.len(),
        )))
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = TableState::default();
    if !rows.is_empty() {
        state.select(Some(app.cursor));
    }
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_apps(frame: &mut Frame, app: &App, area: Rect) {
    let groups = app.groups();
    let body: Vec<Row> = groups
        .iter()
        .map(|g| {
            Row::new(vec![
                g.name.clone(),
                g.process_count.to_string(),
                format_bytes(g.dedicated_bytes),
                format_bytes(g.shared_bytes),
            ])
        })
        .collect();
    let table = Table::new(
        body,
        [
            Constraint::Min(20),
            Constraint::Length(7),
            Constraint::Length(11),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(vec!["APPLICATION", "PROCS", "DEDICATED", "SHARED"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(Block::default().borders(Borders::TOP).title(table_title(
        app,
        "Applications (read-only)",
        groups.len(),
    )))
    .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = TableState::default();
    if !groups.is_empty() {
        state.select(Some(app.cursor));
    }
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_profiles(frame: &mut Frame, app: &App, cursor: usize) {
    let names = app.profile_names();
    let wrap = Wrap { trim: false };
    let items = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let line = Line::from(name.as_str());
            if index == cursor {
                line.reversed()
            } else {
                line
            }
        })
        .collect::<Vec<_>>();
    let body = Paragraph::new(Text::from(items)).wrap(wrap);
    let Some((area, commands, lines)) = draw_modal(frame, "Profile", &body, "Enter / Esc".len())
    else {
        return;
    };
    let offset = if lines > area.height {
        let width = area.width.max(1);
        let selected_end: usize = names
            .iter()
            .take(cursor.saturating_add(1))
            .map(|name| Paragraph::new(name.as_str()).wrap(wrap).line_count(width))
            .sum();
        u16::try_from(selected_end)
            .unwrap_or(u16::MAX)
            .saturating_sub(area.height)
    } else {
        0
    };
    frame.render_widget(body.scroll((offset, 0)), area);
    let keys = if commands.width >= 34 {
        "↑↓ select  Enter apply  Esc cancel"
    } else if commands.width >= 23 {
        "Enter apply  Esc cancel"
    } else {
        "Enter / Esc"
    };
    frame.render_widget(Paragraph::new(keys).bold(), commands);
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let [content, shortcuts] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(15)]).areas(area);
    let line = if app.mode == Mode::Filter {
        Line::from(vec![
            Span::styled("/", Style::default().fg(Color::Yellow)),
            Span::raw(app.filter.clone()),
            Span::raw("_"),
        ])
    } else if let Some(status) = &app.status {
        Line::from(Span::styled(
            status.clone(),
            Style::default().fg(Color::Yellow),
        ))
    } else if let Some(note) = &app.config_note {
        Line::from(Span::styled(
            note.clone(),
            Style::default().fg(Color::Yellow),
        ))
    } else {
        Line::from(
            "Space select  k terminate  p profile  / filter  g apps  Tab GPU  r refresh  ? help  q quit",
        )
    };
    frame.render_widget(Paragraph::new(line).alignment(Alignment::Left), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::inventory::{Inventory, build_inventory};
    use crate::model::{AdapterSample, GpuInfo, Luid, ProcessMeta, ProcessSample};
    use crate::protect::Protection;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::collections::HashMap;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn inventory(gpu_count: usize) -> Inventory {
        let gpus: Vec<GpuInfo> = (0..gpu_count)
            .map(|i| GpuInfo {
                index: i,
                name: format!("Test GPU {i}"),
                luid: Luid::new(0, i as u32 + 1),
                total_bytes: 24 * GIB,
            })
            .collect();
        let adapters: Vec<AdapterSample> = gpus
            .iter()
            .map(|g| AdapterSample {
                luid: g.luid,
                dedicated_used_bytes: 10 * GIB,
            })
            .collect();
        let sample = |pid, low, bytes| ProcessSample {
            pid,
            luid: Luid::new(0, low),
            dedicated_bytes: bytes,
            shared_bytes: 0,
        };
        let samples = vec![
            sample(10, 1, 6 * GIB),
            sample(11, 1, 2 * GIB),
            sample(500, 1, GIB),
            sample(12, if gpu_count > 1 { 2 } else { 1 }, GIB / 2),
        ];
        let meta = |name: &str| ProcessMeta {
            name: name.to_string(),
            cmdline: String::new(),
            parent_pid: None,
            start_time: 1000,
        };
        let metas: HashMap<u32, ProcessMeta> = HashMap::from([
            (10, meta("llama-server.exe")),
            (11, meta("python.exe")),
            (500, meta("dwm.exe")),
            (12, meta("other.exe")),
        ]);
        build_inventory(&gpus, &adapters, &samples, &metas)
    }

    fn app(gpu_count: usize) -> App {
        let config = Config::parse(
            "[[rule]]\nname = \"r\"\nplatform = \"windows\"\nmatch = { name = \"a.exe\" }\naction = \"kill\"\n[profiles]\nfree-max = [\"r\"]\n",
        )
        .unwrap();
        App::new(
            inventory(gpu_count),
            Some(config),
            None,
            Protection::new(&[], 99_999),
            4600,
        )
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn draws_the_gpu_summary_and_the_process_table() {
        let text = render(&mut app(1), 110, 20);
        assert!(text.contains("GPU 0 Test GPU 0"));
        assert!(text.contains("10.0 GiB / 24.0 GiB"));
        assert!(text.contains("llama-server.exe"));
        assert!(text.contains("6.0 GiB"));
        assert!(text.contains("1h 0m"), "age column: {text}");
        assert!(text.contains("protected"));
        assert!(text.contains("Processes (4)"));
        assert!(!text.contains("All GPUs"));
        assert!(text.contains("Space select"));
    }

    #[test]
    fn selection_filter_and_status_are_visible() {
        let mut app = app(1);
        press(&mut app, KeyCode::Char(' '));
        assert!(render(&mut app, 110, 20).contains("[x]"));
        assert!(render(&mut app, 110, 20).contains("1 selected"));
        press(&mut app, KeyCode::Char('/'));
        for c in "py".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        let text = render(&mut app, 110, 20);
        assert!(text.contains("/py_"));
        assert!(text.contains("filter: py"));
        assert!(text.contains("python.exe"));
        assert!(!text.contains("llama-server.exe"));
    }

    #[test]
    fn several_gpus_show_tabs_and_a_gpu_column() {
        let mut app = app(2);
        let text = render(&mut app, 110, 20);
        assert!(text.contains("All GPUs"));
        assert!(text.contains("GPU 1 Test GPU 1"));
        assert!(
            text.lines()
                .any(|l| l.contains("other.exe") && l.contains('1'))
        );
        press(&mut app, KeyCode::Tab);
        let text = render(&mut app, 110, 20);
        assert!(text.contains("llama-server.exe"));
        assert!(!text.contains("other.exe"));
    }

    #[test]
    fn the_apps_view_lists_groups() {
        let mut app = app(1);
        press(&mut app, KeyCode::Char('g'));
        let text = render(&mut app, 110, 20);
        assert!(text.contains("APPLICATION"));
        assert!(text.contains("Applications (read-only) (4)"));
    }

    #[test]
    fn popups_show_the_plan_the_help_the_profiles_and_the_results() {
        let mut app = app(1);
        press(&mut app, KeyCode::Char('k'));
        let text = render(&mut app, 110, 30);
        assert!(text.contains("Confirm"));
        assert!(text.contains("llama-server.exe"));
        assert!(text.contains("y confirm"));

        let mut app = app_fresh();
        press(&mut app, KeyCode::Char('?'));
        assert!(render(&mut app, 110, 30).contains("terminate the selection"));

        let mut app = app_fresh();
        press(&mut app, KeyCode::Char('p'));
        let text = render(&mut app, 110, 30);
        assert!(text.contains("free-max"));
        assert!(text.contains("Profile"));

        let mut app = app_fresh();
        app.apply_results(&[], 0, Some(GIB));
        let text = render(&mut app, 110, 30);
        assert!(text.contains("Stopped 0 of 0"));
        assert!(text.contains("VRAM freed: 1.0 GiB"));
    }

    fn app_fresh() -> App {
        app(1)
    }

    #[test]
    fn the_details_popup_is_drawn_and_wraps_long_lines() {
        let mut app = app(1);
        let long_path = format!(r"C:\{}\tool.exe", "very-long-folder-name\\".repeat(6));
        let details = crate::model::ProcessDetails {
            exe: Some(long_path),
            cmdline: "llama-server --model m.gguf".to_string(),
            cwd: None,
            parent: Some((1, "parent.exe".to_string())),
            user: Some("someone".to_string()),
            ram_bytes: GIB,
        };
        app.show_details(10, Some(details));
        let text = render(&mut app, 100, 30);
        assert!(text.contains("Process details"));
        assert!(text.contains("llama-server.exe"));
        assert!(
            text.contains("tool.exe"),
            "the end of the long path must be visible: {text}"
        );
        assert!(text.contains("parent.exe (PID 1)"));
        assert!(text.contains("VRAM on GPU 0 Test GPU 0"));
    }

    #[test]
    fn help_details_and_profiles_use_the_common_modal_layout() {
        let mut app = app(1);
        press(&mut app, KeyCode::Char('?'));
        assert_modal_layout(&mut app);
        press(&mut app, KeyCode::Esc);
        app.show_details(10, None);
        assert_modal_layout(&mut app);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('p'));
        assert_modal_layout(&mut app);
    }

    #[test]
    fn small_terminals_can_scroll_help_and_details_independently() {
        let mut app = app(1);
        press(&mut app, KeyCode::Char('?'));
        render(&mut app, 40, 12);
        press(&mut app, KeyCode::End);
        assert!(render(&mut app, 40, 12).contains("always refused."));
        press(&mut app, KeyCode::Esc);
        app.show_details(10, None);
        assert_eq!(app.review.offset, 0);
        render(&mut app, 40, 7);
        press(&mut app, KeyCode::End);
        assert!(app.review.offset > 0);
        assert!(render(&mut app, 40, 7).contains("Esc close"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn profile_selection_and_controls_stay_visible_when_the_list_overflows() {
        let mut app = app(1);
        let profiles = &mut app.config.as_mut().unwrap().profiles;
        for i in 0..20 {
            profiles.insert(format!("profile-{i:02}"), vec![]);
        }
        press(&mut app, KeyCode::Char('p'));
        for _ in 0..20 {
            press(&mut app, KeyCode::Down);
        }
        let text = render(&mut app, 40, 8);
        assert!(text.contains("profile-19"));
        assert!(text.contains("Enter apply") && text.contains("Esc cancel"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn the_footer_shows_the_config_note_when_there_is_no_status() {
        let mut app = app(1);
        app.config_note = Some("no configuration file".to_string());
        assert!(render(&mut app, 110, 20).contains("no configuration file"));
    }

    #[test]
    fn a_tiny_terminal_does_not_panic() {
        let mut app = app(2);
        let _ = render(&mut app, 20, 5);
        let _ = render(&mut app, 1, 1);
    }

    #[test]
    fn confirmation_is_centered_and_has_a_distinct_surface() {
        let mut app = app(1);
        press(&mut app, KeyCode::Char('k'));
        assert_modal_layout(&mut app);
    }

    #[test]
    fn result_is_centered_and_has_a_distinct_surface() {
        let mut app = app(1);
        app.mode = Mode::Results(format!("worker.exe: {}", "access denied ".repeat(10)));
        assert_modal_layout(&mut app);
    }

    fn assert_modal_layout(app: &mut App) {
        for width in [52, 80, 160] {
            let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
            terminal.draw(|frame| draw(frame, app)).unwrap();
            let buffer = terminal.backend().buffer();
            let (left, top) = (0..24)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .find(|&pos| buffer[pos].symbol() == "╭")
                .unwrap();
            let right = (left..width)
                .find(|&x| buffer[(x, top)].symbol() == "╮")
                .unwrap();
            assert!(left >= 2 && left.abs_diff(width - 1 - right) <= 1);
            assert!(right - left < 88);
            let inside = &buffer[(left + 1, top + 1)];
            assert_ne!(inside.bg, buffer[(left - 1, top + 1)].bg);
            assert_ne!(inside.fg, inside.bg);
            assert_ne!(buffer[(left, top)].fg, inside.fg);
        }
    }

    #[test]
    fn long_plans_can_be_reviewed_to_the_last_target_after_resize() {
        let mut app = app(1);
        let template = app.inventory.processes[0].clone();
        app.inventory.processes = (100..140)
            .map(|pid| {
                let mut p = template.clone();
                p.pid = pid;
                p.name = format!("worker-{pid}");
                p
            })
            .collect();
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Char('k'));
        let first = render(&mut app, 80, 24);
        assert!(
            first.contains("40 targets")
                && first.contains("y confirm")
                && first.contains("Esc cancel")
        );
        assert!(first.contains("worker-100") && !first.contains("worker-139"));
        press(&mut app, KeyCode::PageDown);
        assert!(app.review.offset > 0);
        render(&mut app, 52, 12);
        press(&mut app, KeyCode::End);
        let last = render(&mut app, 52, 12);
        assert!(
            last.contains("worker-139")
                && last.contains("40 targets")
                && last.contains("Esc cancel")
        );
        render(&mut app, 12, 3);
        press(&mut app, KeyCode::Char('y'));
        assert!(matches!(app.mode, Mode::Confirm(_)));
        press(&mut app, KeyCode::Home);
        assert!(render(&mut app, 80, 24).contains("worker-100"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, Mode::Normal);
    }
    #[test]
    fn every_individual_failure_is_readable_in_a_long_report() {
        let mut app = app(1);
        app.mode = Mode::Results(
            (0..40)
                .map(|n| format!("worker-{n}: denied"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let first = render(&mut app, 80, 24);
        assert!(first.contains("worker-0: denied") && !first.contains("worker-39: denied"));
        press(&mut app, KeyCode::End);
        assert!(render(&mut app, 80, 24).contains("worker-39: denied"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, Mode::Normal);
    }
}
