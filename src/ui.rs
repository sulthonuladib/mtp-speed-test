//! Ratatui rendering.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Gauge, Padding, Paragraph, Row, Sparkline, Table, Wrap,
};

use crate::app::{App, LastRun, Level};
use crate::fmt;
use crate::transfer::{Backend, Dir};

const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::DarkGray;
const OK: Color = Color::Green;
const WARN: Color = Color::Yellow;
const BAD: Color = Color::Red;

fn pane<'a>(title: &'a str, active: bool) -> Block<'a> {
    let color = if active { ACCENT } else { MUTED };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Span::styled(
            format!(" {title} "),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
}

fn key(k: &'static str, desc: &'static str) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            format!(" {k} "),
            Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {desc}  "), Style::new().fg(MUTED)),
    ]
}

fn label(text: &'static str) -> Span<'static> {
    Span::styled(text, Style::new().fg(MUTED))
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let chunks = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(9),
        Constraint::Min(7),
        Constraint::Length(2),
    ])
    .split(area);

    draw_device(f, app, chunks[0]);
    draw_test(f, app, chunks[1]);
    draw_results(f, app, chunks[2]);
    draw_footer(f, app, chunks[3]);

    if app.show_help {
        draw_help(f, area);
    }
}

fn draw_device(f: &mut Frame, app: &App, area: Rect) {
    let title = format!("{} device", app.backend.title());
    let block = pane(&title, app.device_summary().is_some());
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    match app.backend {
        Backend::Mtp => match app.mtp_device() {
            Some(dev) => {
                lines.push(Line::from(vec![
                    label("Device  "),
                    Span::styled(dev.summary(), Style::new().add_modifier(Modifier::BOLD)),
                ]));
                lines.push(Line::from(vec![
                    label("Space   "),
                    Span::styled(
                        dev.space_text(),
                        if matches!(dev.free, Some(free) if free < 512 * 1024 * 1024) {
                            Style::new().fg(BAD)
                        } else {
                            Style::new()
                        },
                    ),
                    label("   folder "),
                    Span::styled(app.folder_label(), Style::new().fg(ACCENT)),
                    label(keep_hint(app.keep)),
                ]));
                lines.push(Line::from(vec![
                    label("Path    "),
                    Span::styled(
                        fmt::middle_ellipsis(
                            &dev.storage.display().to_string(),
                            inner.width.saturating_sub(10) as usize,
                        ),
                        Style::new().fg(MUTED),
                    ),
                ]));
            }
            None => {
                lines.push(Line::from(Span::styled(
                    "No MTP device detected",
                    Style::new().fg(BAD).add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(Span::styled(
                    "Unlock the phone and pick \"File transfer / MTP\" in its USB notification,",
                    Style::new().fg(WARN),
                )));
                lines.push(Line::from(Span::styled(
                    "then press r. Press a to switch to an adb device instead.",
                    Style::new().fg(MUTED),
                )));
            }
        },
        Backend::Adb => match app.adb_device() {
            Some(dev) if dev.usable() => {
                lines.push(Line::from(vec![
                    label("Device  "),
                    Span::styled(dev.summary(), Style::new().add_modifier(Modifier::BOLD)),
                ]));
                lines.push(Line::from(vec![
                    label("Serial  "),
                    Span::styled(dev.serial.clone(), Style::new().fg(ACCENT)),
                    label("   space "),
                    Span::styled(
                        dev.space_text(),
                        if matches!(dev.free, Some(free) if free < 512 * 1024 * 1024) {
                            Style::new().fg(BAD)
                        } else {
                            Style::new()
                        },
                    ),
                    label(keep_hint(app.keep)),
                ]));
                lines.push(Line::from(vec![
                    label("Path    "),
                    Span::styled(
                        fmt::middle_ellipsis(
                            &app.path_text().unwrap_or_default(),
                            inner.width.saturating_sub(10) as usize,
                        ),
                        Style::new().fg(MUTED),
                    ),
                ]));
            }
            Some(dev) => {
                lines.push(Line::from(Span::styled(
                    format!("adb device {} is {}", dev.serial, dev.state),
                    Style::new().fg(BAD).add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(Span::styled(
                    "Unlock the phone and accept the \"Allow USB debugging\" prompt,",
                    Style::new().fg(WARN),
                )));
                lines.push(Line::from(Span::styled(
                    "then press r. Press a to use MTP instead.",
                    Style::new().fg(MUTED),
                )));
            }
            None => {
                lines.push(Line::from(Span::styled(
                    "No adb device detected",
                    Style::new().fg(BAD).add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(Span::styled(
                    app.adb_note.clone().unwrap_or_else(|| {
                        "Enable USB debugging and connect the phone, then press r.".to_string()
                    }),
                    Style::new().fg(WARN),
                )));
                lines.push(Line::from(Span::styled(
                    "Press a to switch back to the MTP backend.",
                    Style::new().fg(MUTED),
                )));
            }
        },
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn keep_hint(keep: bool) -> &'static str {
    if keep {
        "   keep on device"
    } else {
        "   delete after test"
    }
}

fn draw_test(f: &mut Frame, app: &App, area: Rect) {
    let block = pane("Test", app.is_running());
    let inner = block.inner(area);
    f.render_widget(block, area);

    let rows = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
    ])
    .split(inner);

    let (status, status_color) = match (&app.phase, app.is_running()) {
        (Some((i, t, label)), true) => (format!("phase {i}/{t}: {label}"), ACCENT),
        (_, true) => ("starting ...".to_string(), ACCENT),
        (_, false) => ("idle - press u, d or b to start".to_string(), MUTED),
    };
    let params = Line::from(vec![
        label("Params  "),
        Span::styled(
            fmt::bytes(app.size()),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        label("  ·  via "),
        Span::styled(app.backend.label(), Style::new().fg(ACCENT)),
        label("  ·  folder "),
        Span::styled(app.folder_label(), Style::new().fg(ACCENT)),
        label(if app.keep {
            "  ·  files kept on device"
        } else {
            "  ·  files deleted after test"
        }),
    ]);
    let status = Line::from(vec![
        label("Status  "),
        Span::styled(status, Style::new().fg(status_color)),
    ]);
    f.render_widget(Paragraph::new(vec![params, status]), rows[0]);

    // Bar, then the numbers underneath.
    let p = &app.progress;
    let ratio = p.ratio();
    let gauge = Gauge::default()
        .ratio(ratio)
        .label("")
        .style(Style::new().bg(Color::DarkGray))
        .gauge_style(Style::new().fg(OK));
    f.render_widget(gauge, rows[1]);

    let detail = if app.is_running() {
        let eta = p.eta_secs();
        Line::from(vec![
            Span::styled(
                format!("{:>5.1}%", ratio * 100.0),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::styled("   ", Style::new()),
            Span::styled(
                format!("{} / {}", fmt::bytes(p.done), fmt::bytes(p.total)),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            label("   avg "),
            Span::styled(fmt::rate(p.avg_bps()), Style::new().fg(OK)),
            label("   now "),
            Span::styled(fmt::rate(p.instant_bps), Style::new().fg(ACCENT)),
            label("   ETA "),
            Span::styled(
                if eta < 0.0 {
                    "--:--".to_string()
                } else {
                    fmt::eta(eta)
                },
                Style::new().fg(ACCENT),
            ),
        ])
    } else {
        let list = crate::app::SIZES
            .iter()
            .map(|s| {
                if *s == app.size() {
                    format!("[{}]", fmt::size_short(*s))
                } else {
                    fmt::size_short(*s)
                }
            })
            .collect::<Vec<_>>()
            .join("  ");
        Line::from(vec![
            label("s cycles size  "),
            Span::styled(list, Style::new().fg(MUTED)),
        ])
    };
    f.render_widget(Paragraph::new(detail), rows[2]);

    // Throughput sparkline.
    let spark_block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::new().fg(MUTED))
        .title(Span::styled(
            format!(" throughput  peak {} ", fmt::rate(app.peak_bps)),
            Style::new().fg(MUTED),
        ));
    let spark_inner = spark_block.inner(rows[3]);
    f.render_widget(spark_block, rows[3]);
    if app.speeds.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                "samples appear here while a transfer is running",
                Style::new().fg(MUTED),
            )),
            spark_inner,
        );
    } else {
        let spark = Sparkline::default()
            .data(app.speeds.clone())
            .style(Style::new().fg(ACCENT));
        f.render_widget(spark, spark_inner);
    }
}

fn draw_results(f: &mut Frame, app: &App, area: Rect) {
    let block = pane("Results", false);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let last_lines = last_run_lines(app.last.as_ref());
    let rows = Layout::vertical([
        Constraint::Length(last_lines.len() as u16 + 1),
        Constraint::Min(3),
    ])
    .split(inner);

    let mut lines = vec![Line::from(Span::styled(
        "last run",
        Style::new().fg(MUTED).add_modifier(Modifier::BOLD),
    ))];
    lines.extend(last_lines);
    f.render_widget(Paragraph::new(lines), rows[0]);

    let header = Row::new(vec![
        Cell::from("#"),
        Cell::from("direction"),
        Cell::from("via"),
        Cell::from("size"),
        Cell::from("time"),
        Cell::from("MiB/s"),
        Cell::from("MB/s"),
    ])
    .style(Style::new().fg(MUTED).add_modifier(Modifier::BOLD));

    let total = app.history.len();
    let rows_data: Vec<Row> = app
        .history
        .iter()
        .enumerate()
        .rev()
        .take(6)
        .map(|(i, r)| {
            Row::new(vec![
                Cell::from(format!("{}", i + 1)),
                Cell::from(r.dir.label()).style(Style::new().fg(direction_color(r.dir))),
                Cell::from(r.backend.label()).style(Style::new().fg(backend_color(r.backend))),
                Cell::from(fmt::bytes(r.bytes)),
                Cell::from(fmt::duration(r.secs)),
                Cell::from(format!("{:.1}", r.bps() / (1024.0 * 1024.0))),
                Cell::from(format!("{:.1}", r.bps() / 1_000_000.0)),
            ])
        })
        .collect();

    if rows_data.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                "no completed transfers yet",
                Style::new().fg(MUTED),
            )),
            rows[1],
        );
        return;
    }

    let table = Table::new(
        rows_data,
        [
            Constraint::Length(4),
            Constraint::Length(10),
            Constraint::Length(5),
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Length(8),
            Constraint::Length(8),
        ],
    )
    .header(header)
    .column_spacing(1);
    f.render_widget(table, rows[1]);

    if total > 6 {
        let hint = format!(" (+{} older runs in this session)", total - 6);
        if rows[1].height > 6 {
            let y = rows[1].y + rows[1].height - 1;
            let rect = Rect {
                x: rows[1].x,
                y,
                width: rows[1].width,
                height: 1,
            };
            f.render_widget(
                Paragraph::new(Span::styled(hint, Style::new().fg(MUTED))),
                rect,
            );
        }
    }
}

fn direction_color(dir: Dir) -> Color {
    match dir {
        Dir::Upload => Color::LightGreen,
        Dir::Download => Color::LightBlue,
        Dir::Both => Color::LightMagenta,
    }
}

fn backend_color(backend: Backend) -> Color {
    match backend {
        Backend::Mtp => Color::LightYellow,
        Backend::Adb => Color::LightCyan,
    }
}

fn last_run_lines(last: Option<&LastRun>) -> Vec<Line<'static>> {
    let Some(last) = last else {
        return vec![Line::from(Span::styled(
            "not started yet",
            Style::new().fg(MUTED),
        ))];
    };
    if let Some(err) = &last.error {
        return vec![Line::from(Span::styled(
            format!("error: {err}"),
            Style::new().fg(BAD),
        ))];
    }
    if last.reports.is_empty() {
        return vec![Line::from(Span::styled(
            if last.cancelled {
                "cancelled before any data moved"
            } else {
                "no data moved"
            },
            Style::new().fg(WARN),
        ))];
    }
    last.reports
        .iter()
        .map(|r| {
            Line::from(vec![
                Span::styled(
                    format!("{:<9}", r.dir.label()),
                    Style::new().fg(direction_color(r.dir)),
                ),
                Span::styled(
                    format!("{:<5}", r.backend.label()),
                    Style::new().fg(backend_color(r.backend)),
                ),
                Span::styled(
                    format!("{:<10}", fmt::bytes(r.bytes)),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("in {:<10}", fmt::duration(r.secs)),
                    Style::new().fg(MUTED),
                ),
                Span::styled(fmt::speed_pair(r.bps()), Style::new().fg(OK)),
            ])
        })
        .collect()
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(area);

    let mut keys = Vec::new();
    keys.extend(key("u", "up"));
    keys.extend(key("d", "down"));
    keys.extend(key("b", "both"));
    keys.extend(key("s", "size"));
    keys.extend(key("k", "keep"));
    keys.extend(key("a", "backend"));
    keys.extend(key("r", "rescan"));
    keys.extend(key("?", "help"));
    if app.is_running() {
        keys.extend(key("esc", "cancel"));
    } else {
        keys.extend(key("q", "quit"));
    }
    f.render_widget(Paragraph::new(Line::from(keys)), rows[0]);

    let color = match app.level {
        Level::Info => MUTED,
        Level::Warn => WARN,
        Level::Error => BAD,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            app.message().to_string(),
            Style::new().fg(color),
        ))
        .wrap(Wrap { trim: true }),
        rows[1],
    );
}

fn draw_help(f: &mut Frame, area: Rect) {
    let width = area.width.min(78);
    let height = area.height.min(22);
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    f.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(
            " MTP / ADB speed test ",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let lines = vec![
        Line::from(Span::styled(
            "Measures real transfer speed through gvfs/libmtp (MTP) or adb.",
            Style::new().fg(MUTED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("u / d / b", Style::new().fg(ACCENT)),
            Span::styled(
                "   start upload, download or both (sequential)",
                Style::new(),
            ),
        ]),
        Line::from(vec![
            Span::styled("a", Style::new().fg(ACCENT)),
            Span::styled(
                "           switch backend: MTP (gvfs) <-> adb",
                Style::new(),
            ),
        ]),
        Line::from(vec![
            Span::styled("s", Style::new().fg(ACCENT)),
            Span::styled("           cycle test size (16 MiB .. 1 GiB)", Style::new()),
        ]),
        Line::from(vec![
            Span::styled("k", Style::new().fg(ACCENT)),
            Span::styled(
                "           keep the test file on the device after a run",
                Style::new(),
            ),
        ]),
        Line::from(vec![
            Span::styled("r", Style::new().fg(ACCENT)),
            Span::styled("           rescan / auto-mount the device", Style::new()),
        ]),
        Line::from(vec![
            Span::styled("esc", Style::new().fg(ACCENT)),
            Span::styled("         cancel the running transfer", Style::new()),
        ]),
        Line::from(vec![
            Span::styled("q", Style::new().fg(ACCENT)),
            Span::styled("           quit", Style::new()),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "MTP: phone unlocked with \"File transfer / MTP\" (gvfs + libmtp).",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "ADB: USB debugging enabled and authorised, adb in PATH.",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "MiB/s = 1024*1024 bytes/s. MB/s = 10^6 bytes/s.",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "Cancel closes and removes a partial file on the device.",
            Style::new().fg(MUTED),
        )),
    ];
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::draw;
    use crate::app::{App, LastRun, Progress};
    use crate::transfer::{Backend, Dir, Report};

    fn render(app: &App, width: u16, height: u16) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
    }

    fn report(backend: Backend, dir: Dir, secs: f64) -> Report {
        Report {
            backend,
            dir,
            bytes: 256 * 1024 * 1024,
            secs,
        }
    }

    #[test]
    fn renders_every_state_at_several_sizes() {
        let mut app = App::for_test();
        for (w, h) in [(120, 40), (100, 30), (80, 24), (60, 18), (40, 12)] {
            render(&app, w, h);
        }

        // Running, with history and a last run.
        app.progress = Progress {
            done: 109 * 1024 * 1024,
            total: 256 * 1024 * 1024,
            instant_bps: 26.0 * 1024.0 * 1024.0,
            elapsed: 4.4,
        };
        app.phase = Some((2, 2, "download device -> host".to_string()));
        app.speeds = (0..40).map(|i| 20 + i % 12).collect();
        app.peak_bps = 31.2 * 1024.0 * 1024.0;
        app.history = (0..9)
            .map(|i| {
                report(
                    if i % 2 == 0 {
                        Backend::Mtp
                    } else {
                        Backend::Adb
                    },
                    if i % 2 == 0 {
                        Dir::Upload
                    } else {
                        Dir::Download
                    },
                    10.0 + i as f64,
                )
            })
            .collect();
        app.last = Some(LastRun {
            reports: vec![
                report(Backend::Mtp, Dir::Upload, 9.8),
                report(Backend::Adb, Dir::Download, 11.2),
            ],
            cancelled: false,
            error: None,
            secs: 21.0,
        });
        for (w, h) in [(120, 40), (80, 24), (40, 12)] {
            render(&app, w, h);
        }

        // adb backend, including the unauthorised and missing cases.
        app.backend = Backend::Adb;
        render(&app, 100, 30);
        app.adb_devices[0].state = "unauthorized".to_string();
        render(&app, 100, 30);
        app.adb_devices.clear();
        app.adb_note = Some("cannot run adb: No such file or directory".to_string());
        render(&app, 100, 30);

        app.show_help = true;
        render(&app, 100, 30);
        app.show_help = false;

        // MTP backend without a device.
        app.backend = Backend::Mtp;
        app.mtp_devices.clear();
        app.level = crate::app::Level::Error;
        app.push_log("no MTP device found", crate::app::Level::Error);
        render(&app, 80, 24);
    }
}
