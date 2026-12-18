use {
    crate::dbus,
    egui_file_dialog::{DialogState, FileDialog, FileFilter, Filter, SaveExtension},
    egui_sf2g::{
        SfEgui, egui,
        sf2g::{
            cpp::FBox,
            graphics::{Color, FloatRect, RenderTarget as _, RenderWindow, View},
            window::{ContextSettings, Event, Style},
        },
    },
    sf2g_xt::graphics::RenderWindowExt as _,
    std::{
        collections::HashMap,
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        process::Command,
        sync::Arc,
        time::{Duration, SystemTime},
    },
};

pub struct FileChooserWin {
    dialog: FileDialog,
    win: FBox<RenderWindow>,
    sf_egui: SfEgui,
    app_unique_id: Option<String>,
    pub sender: tokio::sync::mpsc::Sender<(u32, HashMap<String, zbus::Variant<'static>>)>,
    meta_info: Option<MetaInfo>,
    paths_string: String,
    paths_error_label: String,
}

struct MetaInfo {
    /// If different than file dialog highlighted, we update the meta
    for_path: PathBuf,
    meta: std::io::Result<std::fs::Metadata>,
    mime_string: String,
}

fn apply_froggy_style(ctx: &egui::Context) {
    const fn rgb(r: u8, g: u8, b: u8) -> egui::Color32 {
        egui::Color32::from_rgb(r, g, b)
    }
    ctx.global_style_mut(|style| {
        let vis = &mut style.visuals;
        vis.panel_fill = rgb(112, 190, 48);
        vis.window_fill = rgb(98, 169, 44);
        vis.window_stroke.color = rgb(155, 215, 92);
        // Things like...
        // Text edit bg
        vis.extreme_bg_color = rgb(71, 124, 41);
        // Check box bg
        vis.widgets.inactive.bg_fill = rgb(112, 171, 57);

        // Button fill
        vis.widgets.inactive.weak_bg_fill = rgb(140, 203, 67);

        // Button text
        //vis.widgets.inactive.fg_stroke.color = rgb(245, 255, 232);
        vis.widgets.inactive.fg_stroke.color = rgb(238, 255, 142);

        // Hovered selectable label bg
        vis.widgets.hovered.weak_bg_fill = rgb(163, 220, 85);

        // Hovered selectable label stroke
        vis.widgets.hovered.bg_stroke.color = rgb(198, 237, 142);

        // Separator
        vis.widgets.noninteractive.bg_stroke.color = rgb(65, 125, 35);

        // Noninteractive label text
        //vis.widgets.noninteractive.fg_stroke.color = rgb(242, 250, 222);
        vis.widgets.noninteractive.fg_stroke.color = rgb(240, 255, 102);
        // Clicked selecable label bg
        vis.widgets.active.weak_bg_fill = rgb(179, 230, 106);

        // Selected label
        vis.selection.bg_fill = rgb(197, 237, 121);
        vis.selection.stroke.color = rgb(255, 255, 245);
    });
}

// Naive conversion from a glob pattern to a save extension
fn conv_patterns_to_save_ext(pats: &[glob::Pattern]) -> String {
    let mut out = String::new();
    if let Some(pat) = pats.first() {
        let s = pat.as_str();
        for &b in s.as_bytes() {
            if b.is_ascii_lowercase() || b.is_ascii_digit() {
                out.push(b as char);
            }
        }
    }
    if out.is_empty() {
        out = "unknown".into();
    }
    out
}

pub fn spawn_window(
    mut req: dbus::Req,
    windows: &mut Vec<FileChooserWin>,
    frog_cfg: &crate::Config,
    font_provider: Arc<dyn egui::FontProvider>,
) {
    let mut win = RenderWindow::new(
        (800, 412),
        &req.title,
        Style::DEFAULT,
        &ContextSettings::default(),
    )
    .unwrap();
    win.set_vertical_sync_enabled(true);
    win.center();
    let mut dialog = FileDialog::new().default_size(egui::vec2(800.0, 412.0));
    if let Some(id) = &req.app_unique_id
        && let Some(storage) = frog_cfg.per_app_file_dia_storage.get(id)
    {
        *dialog.storage_mut() = storage.clone();
    }
    let cfg = dialog.config_mut();
    cfg.title_bar = false;
    cfg.resizable = false;
    cfg.fixed_pos = Some(egui::pos2(0., 0.));
    cfg.as_modal = false;
    cfg.default_folder_icon = "📁".into();
    cfg.labels.open_button = "📂 Open".into();
    cfg.default_file_icon = "📄".into();
    cfg.device_icon = "💽".into();
    cfg.forward_icon = "➡️".into();
    cfg.back_icon = "⬅️".into();
    cfg.new_folder_icon = "✨".into();
    cfg.parent_directory_icon = "⬆️".into();
    for filt in req.filters.drain(..) {
        match req.mode {
            dbus::Mode::Open => {
                let filter = Filter::new(move |path: &std::path::Path| {
                    if path.is_dir() {
                        return true;
                    }
                    for pat in &filt.patterns {
                        if pat.matches_path(path) {
                            return true;
                        }
                    }
                    false
                });
                let file_filt = FileFilter {
                    id: egui::Id::unique(&filt.name),
                    name: filt.name,
                    filter,
                };
                cfg.file_filters.push(file_filt);
            }
            dbus::Mode::Save => {
                let save_ext = SaveExtension {
                    id: egui::Id::unique(&filt.name),
                    name: filt.name.clone(),
                    file_extension: conv_patterns_to_save_ext(&filt.patterns),
                };
                cfg.save_extensions.push(save_ext);
                cfg.default_save_extension = Some(filt.name);
            }
        }
    }
    // Set the first filter as the default filter.
    // TODO: Handle `org.freedesktop.portal.FileChooser`'s `current_filter`.
    if let Some(fst) = cfg.file_filters.first() {
        cfg.default_file_filter = Some(fst.name.clone());
    }
    match req.mode {
        dbus::Mode::Open => {
            if req.multiple {
                dialog.pick_multiple();
            } else if req.dir {
                dialog.pick_directory();
            } else {
                dialog.pick_file();
            }
        }
        dbus::Mode::Save => {
            if !req.suggested_save_name.is_empty() {
                cfg.default_file_name = req.suggested_save_name;
            }
            dialog.save_file();
        }
    }

    let sf_egui = SfEgui::default();
    sf_egui.context().add_font_provider(font_provider);
    // Ensure certain glyph fallbacks are resolved first
    sf_egui.context().fonts_mut(|fonts| {
        fonts.layout_no_wrap(
            "aA1❤️".into(),
            egui::FontId::proportional(1.0),
            egui::Color32::WHITE,
        );
        fonts.layout_no_wrap(
            "aA1❤️".into(),
            egui::FontId::monospace(1.0),
            egui::Color32::WHITE,
        );
    });
    apply_froggy_style(sf_egui.context());
    windows.push(FileChooserWin {
        dialog,
        win,
        sf_egui,
        app_unique_id: req.app_unique_id,
        sender: req.sender,
        meta_info: None,
        paths_string: String::new(),
        paths_error_label: String::new(),
    });
}

pub fn update_windows(windows: &mut Vec<FileChooserWin>, cfg: &mut crate::Config) {
    let mut any = false;
    windows.retain_mut(|win| {
        let mut retain = true;
        any = true;
        while let Some(ev) = win.win.poll_event() {
            if let Event::Resized { width, height } = ev {
                win.win.set_view(
                    &View::from_rect(FloatRect::new(0., 0., width as f32, height as f32)).unwrap(),
                );
            }
            if ev == Event::Closed {
                retain = false;
            }
            win.sf_egui.add_event(&ev);
        }
        let di = win
            .sf_egui
            .run(&mut win.win, |rw, ui| {
                let win_size = rw.size();
                win.dialog.config_mut().min_size = egui::vec2(win_size.x as f32, win_size.y as f32);
                win.dialog.update_with_right_panel_ui(ui, &mut |ui, dia| {
                    ui.set_min_width(200.0);
                    if let Some(en) = dia.selected_entry() {
                        match &mut win.meta_info {
                            Some(info) => 'block: {
                                if info.for_path != en.as_path() {
                                    win.meta_info = Some(MetaInfo {
                                        for_path: en.to_path_buf(),
                                        meta: std::fs::metadata(en.as_path()),
                                        mime_string: mime_of_path(en.as_path()),
                                    });
                                    break 'block;
                                }
                                match &info.meta {
                                    Ok(meta) => {
                                        if let Some(parent) = info.for_path.parent() {
                                            ui.small(parent.to_string_lossy());
                                        }
                                        if let Some(file_name) = info.for_path.file_name() {
                                            ui.strong(file_name.to_string_lossy());
                                        }
                                        if meta.is_file() {
                                            ui.horizontal(|ui| {
                                                ui.label(&info.mime_string);
                                                if ui.button("Open").clicked() {
                                                    open(&info.for_path);
                                                }
                                            });
                                            ui.label(human_bytes::human_bytes(meta.size() as f64));
                                        }
                                        if meta.is_dir() {
                                            ui.label("Directory");
                                        }
                                        if let Ok(systime) = meta.created() {
                                            human_time_label(ui, systime, "Create");
                                        }
                                        if let Ok(systime) = meta.accessed() {
                                            human_time_label(ui, systime, "Access");
                                        }
                                        if let Ok(systime) = meta.modified() {
                                            human_time_label(ui, systime, "Modify");
                                        }
                                    }
                                    Err(e) => {
                                        ui.colored_label(egui::Color32::DARK_RED, e.to_string());
                                    }
                                }
                            }
                            None => {
                                win.meta_info = Some(MetaInfo {
                                    for_path: en.to_path_buf(),
                                    meta: std::fs::metadata(en.as_path()),
                                    mime_string: mime_of_path(en.as_path()),
                                });
                            }
                        }
                        ui.separator();
                        if ui.button("Open directory in terminal").clicked() {
                            let dir_path = if en.is_dir() {
                                Some(en.as_path())
                            } else {
                                en.as_path().parent()
                            };
                            if let Some(path) = dir_path {
                                open_dir_in_term(path);
                            }
                        }
                    }
                    ui.text_edit_multiline(&mut win.paths_string);
                    if ui.button("Open absolute paths").clicked() {
                        let mut files = Vec::new();
                        win.paths_error_label.clear();
                        for token in win.paths_string.split_whitespace() {
                            let path = PathBuf::from(token);
                            if path.exists() {
                                files.push(path);
                            } else {
                                win.paths_error_label = format!("{} doesn't exist", path.display());
                            }
                        }
                        if win.paths_error_label.is_empty() {
                            win.sender
                                .blocking_send(dbus::RePayload::PickedFiles(files).into_zvariant())
                                .unwrap();
                            retain = false;
                        }
                    }
                    if !win.paths_error_label.is_empty() {
                        ui.colored_label(egui::Color32::DARK_RED, &win.paths_error_label);
                    }
                });
                if *win.dialog.state() == DialogState::Cancelled {
                    win.sender
                        .blocking_send(dbus::RePayload::UserCancel.into_zvariant())
                        .unwrap();
                    retain = false;
                }
                // For some reason `picked_multiple` only works if dialog is in multi mode
                if let Some(picked) = win.dialog.take_picked_multiple() {
                    win.sender
                        .blocking_send(dbus::RePayload::PickedFiles(picked).into_zvariant())
                        .unwrap();
                    retain = false;
                } else if let Some(picked) = win.dialog.take_picked() {
                    win.sender
                        .blocking_send(dbus::RePayload::PickedFiles(vec![picked]).into_zvariant())
                        .unwrap();
                    retain = false;
                }
            })
            .unwrap();
        win.win.clear(Color::BLACK);
        win.sf_egui.draw(di, &mut win.win, None);
        win.win.display();
        if !retain {
            if let Some(id) = &win.app_unique_id {
                cfg.per_app_file_dia_storage
                    .insert(id.clone(), win.dialog.storage_mut().clone());
            }
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
            }
        }
        retain
    });
    if !any {
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn human_time_label(ui: &mut egui::Ui, systime: SystemTime, prefix: &str) {
    let result = try {
        let date_time = jiff::ZonedDateTime::try_from(systime)?;
        ui.small(format!(
            "{prefix}: {}",
            jiff::fmt::strtime::format("%a, %b %d, %Y at %-I:%M%P", &date_time)?
        ));
    };
    if let Err(e) = result {
        ui.colored_label(egui::Color32::DARK_RED, e.to_string());
    }
}

fn mime_of_path(path: &Path) -> String {
    let mut cmd = Command::new("xdg-mime");
    cmd.args(["query", "filetype"]).arg(path);
    match cmd.output() {
        Ok(out) => {
            // Remove trailing newlines
            let mut stdout = out.stdout;
            while stdout.last() == Some(&b'\n') {
                stdout.pop();
            }
            String::from_utf8_lossy_owned(stdout)
        }
        Err(e) => format!("Error: {e}"),
    }
}

fn open(path: &Path) {
    let _ = Command::new("xdg-open").arg(path).status();
}

fn open_dir_in_term(path: &Path) {
    if let Some(term) = std::env::var_os("TERMINAL") {
        let result = Command::new(term).current_dir(path).spawn();
        if let Err(e) = result {
            eprintln!("Failed to spawn terminal: {e}");
        }
    } else {
        eprintln!("TERMINAL not set");
    }
}
