use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use rustdroid_apk::{ApkMetadata, extract_icon_bytes, inspect_apk};
use rustdroid_core::{AppConfig, GpuBackend, HypervisorPreference, RustDroidPaths};
use rustdroid_runtime::{ImageProfile, RuntimeStatus};
use rustdroid_win::hardware::{HostHardware, detect_host_hardware};
use rustdroid_win::hypervisor::{HypervisorReport, detect_hypervisor};
use rustdroid_win::icon::png_to_ico;
use rustdroid_win::shell::{create_app_shortcut, register_apk_association};

use crate::APP_ICON_PNG;
use crate::library::{
    AppLaunchPrefs, AppLibrary, LibraryApp, decode_png_to_color_image, pretty_package_name,
};
use crate::spawn_ipc_listener;
use crate::theme::{
    self, BG_CARD, BG_SIDEBAR, BORDER_SUBTLE, RUST_BRIGHT, RUST_PRIMARY, RUST_SOFT_BG, STATUS_ERR,
    STATUS_OK, STATUS_WARN, TEXT_MUTED, TEXT_PRIMARY, accent_card_frame, card_frame,
    primary_button, secondary_button, status_badge,
};
use crate::worker::{
    ExternalCommand, LaunchRequest, WorkerEvent, is_any_vm_running, spawn_install_aehd,
    spawn_launch_session, spawn_setup, spawn_stop_vm, spawn_sync_apps,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Library,
    RunApk,
    Setup,
    Settings,
}

#[derive(Debug, Clone)]
pub enum StartupAction {
    None,
    RunApk(PathBuf),
    LaunchPackage(String),
}

struct SelectedApk {
    path: PathBuf,
    meta: ApkMetadata,
    icon_texture: Option<TextureHandle>,
}

struct Toast {
    ok: bool,
    message: String,
    created_at: Instant,
    duration: Duration,
}

pub struct RustDroidApp {
    paths: RustDroidPaths,
    config: AppConfig,
    runtime: RuntimeStatus,
    hypervisor: HypervisorReport,
    hardware: HostHardware,
    vm_running: bool,

    brand_icon: Option<TextureHandle>,
    sidebar_collapsed: bool,
    active_tab: NavTab,
    library: AppLibrary,
    icon_cache: HashMap<String, TextureHandle>,
    search_query: String,
    editing_app_prefs: Option<(String, String, AppLaunchPrefs)>,

    selected_apk: Option<SelectedApk>,
    launch_width: u32,
    launch_height: u32,
    launch_fullscreen: bool,
    launch_no_shutdown: bool,
    launch_software_cpu: bool,
    launch_show_fps: bool,

    setup_profile: ImageProfile,
    setup_force: bool,

    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    busy: bool,
    status_text: String,
    toast: Option<Toast>,
    logs: Vec<String>,
    show_logs: bool,

    pending_startup: StartupAction,
}

impl RustDroidApp {
    pub fn new(cc: &eframe::CreationContext<'_>, startup: StartupAction) -> Self {
        theme::apply_rust_dark_theme(&cc.egui_ctx);

        let brand_icon = decode_png_to_color_image(APP_ICON_PNG).map(|img| {
            cc.egui_ctx
                .load_texture("rustdroid_brand_icon", img, TextureOptions::LINEAR)
        });

        let paths = RustDroidPaths::discover().expect("failed to discover RustDroid data directory");
        let _ = paths.ensure_layout();
        let config = AppConfig::load_or_default(&paths.config_file).unwrap_or_default();
        let runtime = RuntimeStatus::discover(&paths);
        let hypervisor = detect_hypervisor();
        let hardware = detect_host_hardware(&paths.root);
        let vm_running = is_any_vm_running(&runtime, &config);
        let library = AppLibrary::load(&paths);

        let (tx, rx) = mpsc::channel();
        spawn_ipc_listener(tx.clone(), cc.egui_ctx.clone());
        let initial_tab = if runtime.is_ready_to_run() {
            NavTab::Library
        } else {
            NavTab::Setup
        };

        let mut app = Self {
            launch_width: config.display.width,
            launch_height: config.display.height,
            paths,
            config,
            runtime,
            hypervisor,
            hardware,
            vm_running,
            brand_icon,
            sidebar_collapsed: false,
            active_tab: initial_tab,
            library,
            icon_cache: HashMap::new(),
            search_query: String::new(),
            editing_app_prefs: None,
            selected_apk: None,
            launch_fullscreen: false,
            launch_no_shutdown: false,
            launch_software_cpu: false,
            launch_show_fps: false,
            setup_profile: ImageProfile::Game,
            setup_force: false,
            tx,
            rx,
            busy: false,
            status_text: "Ready".into(),
            toast: None,
            logs: vec!["RustDroid initialized.".into()],
            show_logs: false,
            pending_startup: startup,
        };

        app.preload_library_icons(&cc.egui_ctx);
        app
    }

    fn show_toast(&mut self, ok: bool, message: impl Into<String>) {
        self.toast = Some(Toast {
            ok,
            message: message.into(),
            created_at: Instant::now(),
            duration: if ok {
                Duration::from_millis(3200)
            } else {
                Duration::from_millis(5500)
            },
        });
    }

    fn refresh_env(&mut self) {
        self.runtime = RuntimeStatus::discover(&self.paths);
        self.hypervisor = detect_hypervisor();
        self.hardware = detect_host_hardware(&self.paths.root);
        self.vm_running = is_any_vm_running(&self.runtime, &self.config);
    }

    fn preload_library_icons(&mut self, ctx: &egui::Context) {
        for app in &self.library.apps {
            if self.icon_cache.contains_key(&app.package_name) {
                continue;
            }
            if let Some(png_path) = &app.icon_png_path
                && let Ok(bytes) = fs::read(png_path)
                && let Some(img) = decode_png_to_color_image(&bytes)
            {
                let tex = ctx.load_texture(
                    format!("icon_{}", app.package_name),
                    img,
                    TextureOptions::LINEAR,
                );
                self.icon_cache.insert(app.package_name.clone(), tex);
            }
        }
    }

    fn select_apk_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        match inspect_apk(&path) {
            Ok(meta) => {
                let icon_texture = extract_icon_bytes(&path)
                    .ok()
                    .flatten()
                    .and_then(|bytes| decode_png_to_color_image(&bytes))
                    .map(|img| {
                        ctx.load_texture(
                            format!("preview_{}", meta.package_name),
                            img,
                            TextureOptions::LINEAR,
                        )
                    });
                let _ = self.library.upsert_from_apk(&self.paths, &path, &meta);
                self.preload_library_icons(ctx);
                self.logs
                    .push(format!("Inspected APK: {} ({})", meta.package_name, path.display()));
                self.selected_apk = Some(SelectedApk {
                    path,
                    meta,
                    icon_texture,
                });
                self.active_tab = NavTab::RunApk;
            }
            Err(err) => {
                self.show_toast(false, format!("Failed to read APK: {err}"));
            }
        }
    }

    fn start_apk_launch(&mut self, ctx: &egui::Context, apk_path: PathBuf, meta: &ApkMetadata) {
        if self.busy {
            return;
        }
        let _ = self.library.upsert_from_apk(&self.paths, &apk_path, meta);
        self.preload_library_icons(ctx);

        let title = meta
            .app_label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| pretty_package_name(&meta.package_name));

        let req = LaunchRequest {
            apk_path: Some(apk_path),
            version_code: meta.version_code,
            package_name: meta.package_name.clone(),
            launchable_activity: meta.launchable_activity.clone(),
            window_title: title,
            width_override: Some(self.launch_width),
            height_override: Some(self.launch_height),
            fullscreen: self.launch_fullscreen,
            no_shutdown: self.launch_no_shutdown,
            software_cpu: self.launch_software_cpu,
            show_fps: self.launch_show_fps,
            orientation: None,
            use_stream: true,
        };
        self.busy = true;
        self.status_text = format!("Launching {}...", req.window_title);
        spawn_launch_session(self.paths.clone(), req, self.tx.clone(), ctx.clone());
    }

    fn start_library_app(&mut self, ctx: &egui::Context, app: &LibraryApp) {
        if self.busy {
            return;
        }
        let _ = self.library.touch(&self.paths, &app.package_name);
        let apk_path = app.apk_path.clone().filter(|p| p.is_file());
        let req = LaunchRequest {
            apk_path,
            version_code: app.version_code,
            package_name: app.package_name.clone(),
            launchable_activity: app.launchable_activity.clone(),
            window_title: app.display_name.clone(),
            width_override: app.prefs.width,
            height_override: app.prefs.height,
            fullscreen: app.prefs.fullscreen,
            no_shutdown: app.prefs.no_shutdown,
            software_cpu: app.prefs.software_cpu,
            show_fps: app.prefs.show_fps,
            orientation: app.prefs.orientation.clone(),
            use_stream: true,
        };
        self.busy = true;
        self.status_text = format!("Launching {}...", app.display_name);
        spawn_launch_session(self.paths.clone(), req, self.tx.clone(), ctx.clone());
    }

    fn create_desktop_shortcut(&mut self, package_name: &str, display_name: &str, apk: Option<&Path>) {
        let icon_ico = if let Some(apk_path) = apk {
            extract_icon_bytes(apk_path)
                .ok()
                .flatten()
                .and_then(|png| png_to_ico(&png).ok())
                .and_then(|ico| {
                    let out = self.paths.icons_dir.join(format!("{package_name}.ico"));
                    fs::write(&out, ico).ok().map(|_| out)
                })
        } else {
            let cached_png = self.paths.icons_dir.join(format!("{package_name}.png"));
            fs::read(&cached_png)
                .ok()
                .and_then(|png| png_to_ico(&png).ok())
                .and_then(|ico| {
                    let out = self.paths.icons_dir.join(format!("{package_name}.ico"));
                    fs::write(&out, ico).ok().map(|_| out)
                })
        };

        let Some(profile) = std::env::var_os("USERPROFILE") else {
            self.show_toast(false, "USERPROFILE environment variable is not set.");
            return;
        };
        let safe_name: String = display_name
            .chars()
            .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        let lnk_path = PathBuf::from(profile)
            .join("Desktop")
            .join(format!("{safe_name}.lnk"));

        match std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| {
                create_app_shortcut(&lnk_path, &exe, package_name, icon_ico.as_deref())
                    .map_err(anyhow::Error::from)
            }) {
            Ok(()) => {
                self.show_toast(
                    true,
                    format!("Desktop shortcut created: {}", lnk_path.display()),
                );
            }
            Err(err) => {
                self.show_toast(false, format!("Failed to create shortcut: {err}"));
            }
        }
    }

    fn drain_worker_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::Status(s) => self.status_text = s,
                WorkerEvent::Log(line) => {
                    self.logs.push(line);
                    if self.logs.len() > 200 {
                        self.logs.drain(0..50);
                    }
                }
                WorkerEvent::AppsSynced(pkgs) => {
                    let _ = self.library.merge_vm_packages(&self.paths, &pkgs);
                    self.preload_library_icons(ctx);
                }
                WorkerEvent::RefreshEnvironment => self.refresh_env(),
                WorkerEvent::ExternalCommand(cmd) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    match cmd {
                        ExternalCommand::Focus => {}
                        ExternalCommand::RunApk(path) => {
                            self.pending_startup = StartupAction::RunApk(path);
                        }
                        ExternalCommand::LaunchPackage(pkg) => {
                            self.pending_startup = StartupAction::LaunchPackage(pkg);
                        }
                    }
                }
                WorkerEvent::Finished { ok, summary } => {
                    self.busy = false;
                    self.status_text = if ok { "Ready".into() } else { "Error".into() };
                    self.logs.push(summary.clone());
                    self.show_toast(ok, summary);
                }
            }
        }
    }

    fn handle_startup_action(&mut self, ctx: &egui::Context) {
        let action = std::mem::replace(&mut self.pending_startup, StartupAction::None);
        match action {
            StartupAction::None => {}
            StartupAction::RunApk(path) => {
                self.select_apk_file(ctx, path.clone());
                if let Some(sel) = &self.selected_apk {
                    let meta = sel.meta.clone();
                    self.start_apk_launch(ctx, path, &meta);
                }
            }
            StartupAction::LaunchPackage(pkg) => {
                if self.busy {
                    self.show_toast(
                        false,
                        "Another session is already running. Wait for it to finish first.",
                    );
                    return;
                }
                let lib_entry = self
                    .library
                    .apps
                    .iter()
                    .find(|a| a.package_name == pkg)
                    .cloned();
                let display = lib_entry
                    .as_ref()
                    .map(|a| a.display_name.clone())
                    .unwrap_or_else(|| pretty_package_name(&pkg));
                let apk_path = lib_entry
                    .as_ref()
                    .and_then(|a| a.apk_path.clone())
                    .filter(|p| p.is_file());
                let version_code = lib_entry.as_ref().and_then(|a| a.version_code);
                let launchable_activity = lib_entry
                    .as_ref()
                    .and_then(|a| a.launchable_activity.clone());
                let prefs = lib_entry
                    .as_ref()
                    .map(|a| a.prefs.clone())
                    .unwrap_or_default();
                let _ = self.library.touch(&self.paths, &pkg);

                let req = LaunchRequest {
                    apk_path,
                    version_code,
                    package_name: pkg,
                    launchable_activity,
                    window_title: display.clone(),
                    width_override: prefs.width,
                    height_override: prefs.height,
                    fullscreen: prefs.fullscreen,
                    no_shutdown: prefs.no_shutdown,
                    software_cpu: prefs.software_cpu,
                    show_fps: prefs.show_fps,
                    orientation: prefs.orientation,
                    use_stream: true,
                };
                self.busy = true;
                self.status_text = format!("Launching {display}...");
                spawn_launch_session(self.paths.clone(), req, self.tx.clone(), ctx.clone());
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("apk"))
                })
                .collect()
        });

        if let Some(first_apk) = dropped.into_iter().next() {
            self.select_apk_file(ctx, first_apk);
        }

        let hovering_apk = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_apk {
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("apk_drop_overlay"),
            ));
            painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(16, 15, 17, 210));
            let inner = screen.shrink(36.0);
            painter.rect_stroke(
                inner,
                CornerRadius::same(16),
                Stroke::new(2.5_f32, RUST_PRIMARY),
                StrokeKind::Inside,
            );
            painter.text(
                screen.center(),
                Align2::CENTER_CENTER,
                "Drop .apk file here to inspect & run",
                egui::FontId::proportional(24.0),
                RUST_BRIGHT,
            );
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let raw_t = ctx.animate_bool_with_time(
            egui::Id::new("rustdroid_sidebar_collapse_anim"),
            self.sidebar_collapsed,
            0.22,
        );
        // Smoothstep easing for buttery glide
        let eased_t = raw_t * raw_t * (3.0 - 2.0 * raw_t);
        let sidebar_width = egui::lerp(224.0_f32..=68.0_f32, eased_t).round();
        // Smooth text fade-out during the first half of collapse so text never clips harshly
        let label_alpha = (1.0 - eased_t * 1.9).clamp(0.0, 1.0);
        let is_collapsed_visual = eased_t > 0.85;

        egui::SidePanel::left("rustdroid_sidebar")
            .resizable(false)
            .exact_width(sidebar_width)
            .frame(
                Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin {
                        left: 12,
                        right: 12,
                        top: 14,
                        bottom: 0,
                    }),
            )
            .show(ctx, |ui| {
                // Docked VM status card flush with the bottom edge (fixed geometry, zero jitter)
                egui::TopBottomPanel::bottom("sidebar_vm_footer")
                    .show_separator_line(false)
                    .frame(
                        Frame::new()
                            .fill(BG_CARD)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius {
                                nw: 10,
                                ne: 10,
                                sw: 0,
                                se: 0,
                            })
                            .inner_margin(Margin::symmetric(10, 10))
                            .outer_margin(Margin {
                                left: 0,
                                right: 0,
                                top: 8,
                                bottom: -1,
                            }),
                    )
                    .show_inside(ui, |ui| {
                        let avail_w = ui.available_width();
                        let (dot_color, text_color, label) = if self.vm_running {
                            (STATUS_OK, STATUS_OK, "VM RUNNING")
                        } else {
                            (
                                Color32::from_rgb(160, 152, 146),
                                Color32::from_rgb(216, 210, 204),
                                "VM STOPPED",
                            )
                        };

                        let tooltip = format!(
                            "{label}\nAccel: {}\nVM: {} vCPU • {} MB",
                            self.hypervisor.best_accelerator().to_uppercase(),
                            self.config.vm.cpu_cores,
                            self.config.vm.memory_mb
                        );

                        // Row 1: Status dot (always anchored at same X) + fading status text
                        let (row_rect, row_resp) =
                            ui.allocate_exact_size(Vec2::new(avail_w, 18.0), Sense::hover());
                        let painter = ui.painter_at(row_rect);
                        let dot_x = row_rect.left() + 12.0;
                        painter.circle_filled(
                            egui::pos2(dot_x, row_rect.center().y),
                            4.8,
                            dot_color,
                        );
                        if label_alpha > 0.02 {
                            painter.text(
                                egui::pos2(row_rect.left() + 24.0, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                label,
                                egui::FontId::proportional(12.5),
                                fade_color(text_color, label_alpha),
                            );
                        }
                        if is_collapsed_visual {
                            row_resp.on_hover_text(&tooltip);
                        }

                        // Detail lines only visible when expanded (smoothly scaled height)
                        let detail_h = (1.0 - eased_t) * 38.0;
                        if detail_h > 1.0 {
                            let (det_rect, _) =
                                ui.allocate_exact_size(Vec2::new(avail_w, detail_h), Sense::hover());
                            let dp = ui.painter_at(det_rect);
                            if label_alpha > 0.02 {
                                let muted = fade_color(
                                    Color32::from_rgb(180, 172, 166),
                                    label_alpha,
                                );
                                let bright = fade_color(TEXT_PRIMARY, label_alpha);
                                dp.text(
                                    egui::pos2(det_rect.left() + 2.0, det_rect.top() + 10.0),
                                    Align2::LEFT_CENTER,
                                    format!(
                                        "Accel: {}",
                                        self.hypervisor.best_accelerator().to_uppercase()
                                    ),
                                    egui::FontId::proportional(11.5),
                                    bright,
                                );
                                dp.text(
                                    egui::pos2(det_rect.left() + 2.0, det_rect.top() + 28.0),
                                    Align2::LEFT_CENTER,
                                    format!(
                                        "VM: {} vCPU • {} MB",
                                        self.config.vm.cpu_cores, self.config.vm.memory_mb
                                    ),
                                    egui::FontId::proportional(11.5),
                                    muted,
                                );
                            }
                        }

                        if self.vm_running {
                            ui.add_space(6.0);
                            let stop_text = if is_collapsed_visual { "X" } else { "Stop VM" };
                            if ui
                                .add_enabled(
                                    !self.busy,
                                    egui::Button::new(
                                        RichText::new(stop_text)
                                            .size(12.0)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(STATUS_ERR)
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(avail_w, 26.0)),
                                )
                                .on_hover_text("Stop background VM")
                                .clicked()
                            {
                                self.busy = true;
                                self.status_text = "Stopping VM...".into();
                                spawn_stop_vm(self.paths.clone(), self.tx.clone(), ctx.clone());
                            }
                        }
                    });

                let avail_w = ui.available_width();

                // Brand header row (fixed 40px height — icon pinned at left, title fades cleanly)
                let (hdr_rect, _) =
                    ui.allocate_exact_size(Vec2::new(avail_w, 40.0), Sense::hover());
                let hdr_painter = ui.painter_at(hdr_rect);
                let icon_rect = egui::Rect::from_min_size(
                    egui::pos2(hdr_rect.left() + 4.0, hdr_rect.top() + 2.0),
                    Vec2::splat(36.0),
                );
                if let Some(tex) = &self.brand_icon {
                    hdr_painter.image(
                        tex.id(),
                        icon_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                if label_alpha > 0.02 {
                    hdr_painter.text(
                        egui::pos2(hdr_rect.left() + 48.0, hdr_rect.top() + 12.0),
                        Align2::LEFT_CENTER,
                        "RustDroid",
                        egui::FontId::proportional(17.5),
                        fade_color(TEXT_PRIMARY, label_alpha),
                    );
                    hdr_painter.text(
                        egui::pos2(hdr_rect.left() + 48.0, hdr_rect.top() + 29.0),
                        Align2::LEFT_CENTER,
                        "Single-Window Runner",
                        egui::FontId::proportional(11.0),
                        fade_color(TEXT_MUTED, label_alpha),
                    );
                }

                ui.add_space(10.0);

                // Fixed-height collapse/expand toggle row (zero vertical jump!)
                let (tog_rect, tog_resp) =
                    ui.allocate_exact_size(Vec2::new(avail_w, 26.0), Sense::click());
                let tog_bg = if tog_resp.hovered() {
                    Color32::from_rgb(44, 38, 48)
                } else {
                    Color32::from_rgb(28, 25, 31)
                };
                let tog_stroke = if tog_resp.hovered() {
                    Stroke::new(1.0_f32, RUST_PRIMARY)
                } else {
                    Stroke::new(1.0_f32, BORDER_SUBTLE)
                };
                let tp = ui.painter_at(tog_rect);
                tp.rect_filled(tog_rect, CornerRadius::same(6), tog_bg);
                tp.rect_stroke(tog_rect, CornerRadius::same(6), tog_stroke, StrokeKind::Inside);
                let chevron_center = egui::pos2(tog_rect.left() + 22.0, tog_rect.center().y);
                let chevron_color = if tog_resp.hovered() {
                    RUST_BRIGHT
                } else {
                    TEXT_MUTED
                };
                draw_chevron_icon(&tp, chevron_center, !self.sidebar_collapsed, chevron_color);
                if label_alpha > 0.02 {
                    tp.text(
                        egui::pos2(tog_rect.left() + 42.0, tog_rect.center().y),
                        Align2::LEFT_CENTER,
                        "Collapse",
                        egui::FontId::proportional(12.0),
                        fade_color(TEXT_MUTED, label_alpha),
                    );
                }
                if tog_resp
                    .on_hover_text(if self.sidebar_collapsed {
                        "Expand sidebar"
                    } else {
                        "Collapse sidebar"
                    })
                    .clicked()
                {
                    self.sidebar_collapsed = !self.sidebar_collapsed;
                }

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                // Navigation buttons with crisp vector icons pinned at fixed X
                self.nav_button(ui, NavTab::Library, "Library", label_alpha, is_collapsed_visual);
                self.nav_button(ui, NavTab::RunApk, "Run APK", label_alpha, is_collapsed_visual);
                self.nav_button(
                    ui,
                    NavTab::Setup,
                    "System & Setup",
                    label_alpha,
                    is_collapsed_visual,
                );
                self.nav_button(
                    ui,
                    NavTab::Settings,
                    "Settings",
                    label_alpha,
                    is_collapsed_visual,
                );

                ui.add_space(12.0);

                // Primary "+ Open APK" button with fixed vector plus icon
                let (open_rect, open_resp) = ui.allocate_exact_size(
                    Vec2::new(avail_w, 38.0),
                    if self.busy { Sense::hover() } else { Sense::click() },
                );
                let open_bg = if self.busy {
                    Color32::from_rgb(90, 42, 34)
                } else if open_resp.hovered() {
                    theme::RUST_HOVER
                } else {
                    RUST_PRIMARY
                };
                let op = ui.painter_at(open_rect);
                op.rect_filled(open_rect, CornerRadius::same(8), open_bg);
                draw_plus_icon(
                    &op,
                    egui::pos2(open_rect.left() + 22.0, open_rect.center().y),
                    Color32::WHITE,
                );
                if label_alpha > 0.02 {
                    op.text(
                        egui::pos2(open_rect.left() + 44.0, open_rect.center().y),
                        Align2::LEFT_CENTER,
                        "Open APK",
                        egui::FontId::proportional(14.0),
                        fade_color(Color32::WHITE, label_alpha),
                    );
                }
                let open_resp = if is_collapsed_visual {
                    open_resp.on_hover_text("Open APK")
                } else {
                    open_resp
                };
                if !self.busy
                    && open_resp.clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Android APK", &["apk"])
                        .pick_file()
                {
                    self.select_apk_file(ctx, path);
                }
            });
    }

    fn nav_button(
        &mut self,
        ui: &mut egui::Ui,
        tab: NavTab,
        label: &str,
        label_alpha: f32,
        is_collapsed: bool,
    ) {
        let selected = self.active_tab == tab;
        let avail_w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 38.0), Sense::click());

        let fill = if selected {
            RUST_SOFT_BG
        } else if resp.hovered() {
            Color32::from_rgb(34, 30, 37)
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if selected {
            Stroke::new(1.0_f32, RUST_PRIMARY)
        } else if resp.hovered() {
            Stroke::new(1.0_f32, BORDER_SUBTLE)
        } else {
            Stroke::NONE
        };
        let fg = if selected {
            RUST_BRIGHT
        } else if resp.hovered() {
            Color32::WHITE
        } else {
            TEXT_PRIMARY
        };

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(7), fill);
        if stroke != Stroke::NONE {
            painter.rect_stroke(rect, CornerRadius::same(7), stroke, StrokeKind::Inside);
        }

        // Fixed X anchor keeps icon rock-solid during collapse/expand animation
        let icon_center = egui::pos2(rect.left() + 22.0, rect.center().y);
        draw_nav_icon(&painter, tab, icon_center, fg);

        if label_alpha > 0.02 {
            painter.text(
                egui::pos2(rect.left() + 44.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(14.0),
                fade_color(fg, label_alpha),
            );
        }

        let resp = if is_collapsed {
            resp.on_hover_text(label)
        } else {
            resp
        };
        if resp.clicked() {
            self.active_tab = tab;
        }
    }

    fn render_bottom_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("rustdroid_bottom_bar")
            .frame(
                Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.busy {
                        ui.spinner();
                    }
                    ui.label(
                        RichText::new(&self.status_text)
                            .small()
                            .color(if self.busy { RUST_BRIGHT } else { TEXT_MUTED }),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let toggle_label = if self.show_logs {
                            "Hide Logs"
                        } else {
                            "Show Logs"
                        };
                        if ui.small_button(toggle_label).clicked() {
                            self.show_logs = !self.show_logs;
                        }
                        if ui.small_button("Refresh").clicked() {
                            self.refresh_env();
                        }
                    });
                });

                if self.show_logs {
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(theme::BG_INPUT)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ScrollArea::vertical()
                                .max_height(130.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for line in &self.logs {
                                        ui.label(
                                            RichText::new(line)
                                                .monospace()
                                                .small()
                                                .color(TEXT_MUTED),
                                        );
                                    }
                                });
                        });
                }
            });
    }

    fn render_library_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("App Library").strong().size(22.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(!self.busy, |ui: &mut egui::Ui| {
                        secondary_button(ui, "Sync from VM")
                    })
                    .clicked()
                {
                    self.busy = true;
                    self.status_text = "Reading installed apps from VM...".into();
                    spawn_sync_apps(self.paths.clone(), self.tx.clone(), ctx.clone());
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text("Search apps...")
                        .margin(Margin::symmetric(12, 7))
                        .desired_width(240.0),
                );
            });
        });
        ui.add_space(10.0);

        if !self.runtime.is_ready_to_run() {
            accent_card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Runtime setup is incomplete")
                                .strong()
                                .color(RUST_BRIGHT),
                        );
                        ui.label(
                            RichText::new(
                                "Open the System & Setup tab to download all required components with one click.",
                            )
                            .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, "Go to Setup").clicked() {
                            self.active_tab = NavTab::Setup;
                        }
                    });
                });
            });
            ui.add_space(10.0);
        }

        let query = self.search_query.trim().to_ascii_lowercase();
        let apps: Vec<LibraryApp> = self
            .library
            .apps
            .iter()
            .filter(|a| {
                query.is_empty()
                    || a.display_name.to_ascii_lowercase().contains(&query)
                    || a.package_name.to_ascii_lowercase().contains(&query)
            })
            .cloned()
            .collect();

        if apps.is_empty() {
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    if let Some(tex) = &self.brand_icon {
                        ui.add(
                            egui::Image::new(tex)
                                .fit_to_exact_size(Vec2::splat(64.0))
                                .corner_radius(CornerRadius::same(14)),
                        );
                        ui.add_space(12.0);
                    }
                    ui.label(
                        RichText::new("Your library is empty")
                            .size(18.0)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Drag and drop any .apk file into this window, or click Open APK to get started.",
                        )
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(16.0);
                    if primary_button(ui, "Select Your First APK").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("Android APK", &["apk"])
                            .pick_file()
                    {
                        self.select_apk_file(ctx, path);
                    }
                    ui.add_space(28.0);
                });
            });
            return;
        }

        let mut action_play: Option<LibraryApp> = None;
        let mut action_options: Option<LibraryApp> = None;
        let mut action_shortcut: Option<LibraryApp> = None;
        let mut action_remove: Option<String> = None;

        ScrollArea::vertical().show(ui, |ui| {
            let avail_w = ui.available_width();
            let cols = if avail_w >= 960.0 {
                3
            } else if avail_w >= 620.0 {
                2
            } else {
                1
            };

            for row_chunk in apps.chunks(cols) {
                ui.columns(cols, |columns| {
                    for (col_idx, app) in row_chunk.iter().enumerate() {
                        let col_ui = &mut columns[col_idx];
                        Frame::new()
                            .fill(BG_CARD)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(14))
                            .show(col_ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.vertical(|ui| {
                                    // Top row: App icon + truncated title/package/badges
                                    ui.horizontal(|ui| {
                                        if let Some(tex) = self.icon_cache.get(&app.package_name) {
                                            ui.add(
                                                egui::Image::new(tex)
                                                    .fit_to_exact_size(Vec2::splat(52.0))
                                                    .corner_radius(CornerRadius::same(11)),
                                            );
                                        } else {
                                            Frame::new()
                                                .fill(RUST_SOFT_BG)
                                                .stroke(Stroke::new(1.0_f32, RUST_PRIMARY))
                                                .corner_radius(CornerRadius::same(11))
                                                .show(ui, |ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::splat(52.0),
                                                        Layout::centered_and_justified(
                                                            egui::Direction::LeftToRight,
                                                        ),
                                                        |ui| {
                                                            let ch = app
                                                                .display_name
                                                                .chars()
                                                                .next()
                                                                .unwrap_or('A')
                                                                .to_uppercase()
                                                                .to_string();
                                                            ui.label(
                                                                RichText::new(ch)
                                                                    .size(21.0)
                                                                    .strong()
                                                                    .color(RUST_BRIGHT),
                                                            );
                                                        },
                                                    );
                                                });
                                        }

                                        ui.add_space(4.0);
                                        ui.vertical(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&app.display_name)
                                                        .strong()
                                                        .size(15.5)
                                                        .color(TEXT_PRIMARY),
                                                )
                                                .truncate(),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&app.package_name)
                                                        .small()
                                                        .color(TEXT_MUTED),
                                                )
                                                .truncate(),
                                            );
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                if let Some(ver) = &app.version_name {
                                                    status_badge(
                                                        ui,
                                                        &format!("v{ver}"),
                                                        TEXT_MUTED,
                                                    );
                                                }
                                                if app.requires_arm_translation {
                                                    status_badge(ui, "ARM", RUST_BRIGHT);
                                                }
                                                if let (Some(w), Some(h)) =
                                                    (app.prefs.width, app.prefs.height)
                                                {
                                                    status_badge(
                                                        ui,
                                                        &format!("{w}×{h}"),
                                                        STATUS_OK,
                                                    );
                                                }
                                            });
                                        });
                                    });

                                    ui.add_space(10.0);
                                    ui.separator();
                                    ui.add_space(8.0);

                                    // Bottom action bar: Play | Options | Shortcut | X
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled(!self.busy, |ui: &mut egui::Ui| {
                                                primary_button(ui, "Play")
                                            })
                                            .clicked()
                                        {
                                            action_play = Some(app.clone());
                                        }
                                        if secondary_button(ui, "Options").clicked() {
                                            action_options = Some(app.clone());
                                        }
                                        if secondary_button(ui, "Shortcut").clicked() {
                                            action_shortcut = Some(app.clone());
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("X")
                                                                .strong()
                                                                .color(TEXT_MUTED),
                                                        )
                                                        .fill(Color32::from_rgb(38, 34, 41))
                                                        .stroke(Stroke::new(
                                                            1.0_f32,
                                                            BORDER_SUBTLE,
                                                        ))
                                                        .corner_radius(CornerRadius::same(7))
                                                        .min_size(Vec2::new(30.0, 30.0)),
                                                    )
                                                    .on_hover_text("Remove from library")
                                                    .clicked()
                                                {
                                                    action_remove =
                                                        Some(app.package_name.clone());
                                                }
                                            },
                                        );
                                    });
                                });
                            });
                    }
                });
                ui.add_space(10.0);
            }
        });

        if let Some(app) = action_play {
            self.start_library_app(ctx, &app);
        }
        if let Some(app) = action_options {
            self.editing_app_prefs = Some((app.package_name, app.display_name, app.prefs));
        }
        if let Some(app) = action_shortcut {
            self.create_desktop_shortcut(
                &app.package_name,
                &app.display_name,
                app.apk_path.as_deref(),
            );
        }
        if let Some(pkg) = action_remove {
            let _ = self.library.remove(&self.paths, &pkg);
        }
    }

    fn render_run_apk_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading(RichText::new("Inspect & Run APK").strong().size(22.0));
        ui.add_space(10.0);

        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if primary_button(ui, "Browse APK...").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Android APK", &["apk"])
                        .pick_file()
                {
                    self.select_apk_file(ctx, path);
                }
                ui.label(
                    RichText::new("or drag and drop any .apk file anywhere onto this window.")
                        .color(TEXT_MUTED),
                );
            });
        });

        ui.add_space(12.0);

        let Some(sel) = &self.selected_apk else {
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.label(
                        RichText::new("No APK selected")
                            .size(16.0)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(28.0);
                });
            });
            return;
        };

        let sel_path = sel.path.clone();
        let sel_meta = sel.meta.clone();
        let sel_icon = sel.icon_texture.clone();
        let display_title = sel_meta
            .app_label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| pretty_package_name(&sel_meta.package_name));

        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(tex) = &sel_icon {
                    ui.add(
                        egui::Image::new(tex)
                            .fit_to_exact_size(Vec2::splat(64.0))
                            .corner_radius(CornerRadius::same(12)),
                    );
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(&display_title).strong().size(20.0));
                    ui.label(RichText::new(&sel_meta.package_name).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if let Some(ver) = &sel_meta.version_name {
                            status_badge(
                                ui,
                                &format!(
                                    "v{} ({})",
                                    ver,
                                    sel_meta
                                        .version_code
                                        .map(|c| c.to_string())
                                        .unwrap_or_else(|| "?".into())
                                ),
                                TEXT_MUTED,
                            );
                        }
                        if sel_meta.requires_arm_translation {
                            status_badge(ui, "ARM Translation", RUST_BRIGHT);
                        } else {
                            status_badge(ui, "Native / Pure DEX", STATUS_OK);
                        }
                    });
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            egui::Grid::new("apk_meta_grid")
                .num_columns(2)
                .spacing(Vec2::new(16.0, 6.0))
                .show(ui, |ui| {
                    ui.label(RichText::new("File Path:").color(TEXT_MUTED));
                    ui.label(sel_path.display().to_string());
                    ui.end_row();

                    ui.label(RichText::new("Native ABIs:").color(TEXT_MUTED));
                    ui.label(if sel_meta.native_abis.is_empty() {
                        "None (Pure Java/Kotlin)".to_string()
                    } else {
                        sel_meta.native_abis.join(", ")
                    });
                    ui.end_row();

                    ui.label(RichText::new("SDK:").color(TEXT_MUTED));
                    ui.label(format!(
                        "min {} / target {}",
                        sel_meta
                            .min_sdk
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into()),
                        sel_meta
                            .target_sdk
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into())
                    ));
                    ui.end_row();
                });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);

            ui.label(RichText::new("Window & Launch Options").strong());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Resolution:");
                for (label, w, h) in [
                    ("1280×720", 1280, 720),
                    ("1600×900", 1600, 900),
                    ("1920×1080", 1920, 1080),
                    ("Portrait 720×1280", 720, 1280),
                ] {
                    let selected = self.launch_width == w && self.launch_height == h;
                    if preset_toggle_button(ui, label, selected).clicked() {
                        self.launch_width = w;
                        self.launch_height = h;
                    }
                }
            });

            ui.horizontal(|ui| {
                ui.checkbox(&mut self.launch_fullscreen, "Fullscreen");
                ui.checkbox(&mut self.launch_show_fps, "Show FPS");
                ui.checkbox(&mut self.launch_no_shutdown, "Keep VM running on close");
                ui.checkbox(&mut self.launch_software_cpu, "Software CPU (TCG)");
            });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.busy, |ui: &mut egui::Ui| {
                        primary_button(ui, "Launch in Single Window")
                    })
                    .clicked()
                {
                    self.start_apk_launch(ctx, sel_path.clone(), &sel_meta);
                }
                if secondary_button(ui, "Create Desktop Shortcut").clicked() {
                    self.create_desktop_shortcut(
                        &sel_meta.package_name,
                        &display_title,
                        Some(&sel_path),
                    );
                }
            });
        });
    }

    fn render_setup_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading(RichText::new("System Status & Setup").strong().size(22.0));
        ui.add_space(10.0);

        ScrollArea::vertical().show(ui, |ui| {
            // Hypervisor card
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Windows Hardware Acceleration").strong().size(16.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let accel = self.hypervisor.best_accelerator();
                        let color = if accel == "tcg" { STATUS_WARN } else { STATUS_OK };
                        status_badge(ui, &accel.to_uppercase(), color);
                    });
                });
                ui.add_space(8.0);
                status_row(
                    ui,
                    "Windows Hypervisor Platform (WHPX)",
                    self.hypervisor.whpx_hypervisor_present,
                );
                if self.hypervisor.aehd_driver_present {
                    status_row(ui, "Google AEHD Driver", true);
                } else if self.hypervisor.whpx_hypervisor_present {
                    ui.horizontal(|ui| {
                        ui.label("Google AEHD Driver");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            status_badge(ui, "OPTIONAL (WHPX ACTIVE)", TEXT_MUTED);
                        });
                    });
                } else {
                    status_row(ui, "Google AEHD Driver", false);
                }

                if !self.hypervisor.whpx_hypervisor_present && !self.hypervisor.aehd_driver_present
                {
                    ui.add_space(8.0);
                    if ui
                        .add_enabled(!self.busy, |ui: &mut egui::Ui| {
                            primary_button(ui, "Install AEHD Driver (No Reboot Required)")
                        })
                        .clicked()
                    {
                        self.busy = true;
                        self.status_text = "Installing AEHD...".into();
                        spawn_install_aehd(self.paths.clone(), self.tx.clone(), ctx.clone());
                    }
                }
            });

            ui.add_space(12.0);

            // Runtime components card
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Runtime Components").strong().size(16.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.runtime.is_ready_to_run() {
                            status_badge(ui, "READY", STATUS_OK);
                        } else {
                            status_badge(ui, "INCOMPLETE", STATUS_WARN);
                        }
                    });
                });
                ui.add_space(8.0);
                status_row(ui, "Android QEMU2 Engine", self.runtime.emulator_bin.is_some());
                status_row(ui, "ADB (Platform Tools)", self.runtime.adb_bin.is_some());
                status_row(ui, "scrcpy Single-Window Stream", self.runtime.scrcpy_bin.is_some());
                status_row(ui, "Android x86_64 System Image", self.runtime.image_ready);

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Image Profile:");
                    ui.selectable_value(
                        &mut self.setup_profile,
                        ImageProfile::Game,
                        "Game Profile (API 30 + ARM Translation)",
                    );
                    ui.selectable_value(
                        &mut self.setup_profile,
                        ImageProfile::AospMinimal,
                        "Minimal AOSP (API 34 x86_64)",
                    );
                });
                ui.checkbox(
                    &mut self.setup_force,
                    "Force re-download existing files (recommended when switching images)",
                );

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.busy, |ui: &mut egui::Ui| {
                            primary_button(ui, "Run Automatic Setup")
                        })
                        .clicked()
                    {
                        self.busy = true;
                        self.status_text = "Downloading runtime components...".into();
                        spawn_setup(
                            self.paths.clone(),
                            self.setup_profile,
                            self.setup_force,
                            self.tx.clone(),
                            ctx.clone(),
                        );
                    }

                    if secondary_button(ui, "Register .apk File Association").clicked() {
                        match std::env::current_exe()
                            .map_err(anyhow::Error::from)
                            .and_then(|exe| {
                                register_apk_association(&exe).map_err(anyhow::Error::from)
                            }) {
                            Ok(()) => {
                                self.show_toast(
                                    true,
                                    ".apk double-click association registered for RustDroid!",
                                );
                            }
                            Err(err) => {
                                self.show_toast(false, format!("Association error: {err}"));
                            }
                        }
                    }
                });
            });
        });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Settings").strong().size(22.0));
        ui.add_space(10.0);

        ScrollArea::vertical().show(ui, |ui| {
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Virtual Machine (VM)").strong().size(16.0));
                ui.add_space(8.0);

                let max_cores = self.hardware.max_vm_cores();
                let max_mem_mb = self.hardware.max_vm_memory_mb();
                let max_disk_gb = self.hardware.max_vm_disk_gb().max(self.config.vm.userdata_gb);
                self.config.vm.cpu_cores = self.config.vm.cpu_cores.clamp(1, max_cores);
                self.config.vm.memory_mb = self.config.vm.memory_mb.clamp(1024, max_mem_mb);

                egui::Grid::new("settings_vm_grid")
                    .num_columns(3)
                    .min_col_width(190.0)
                    .spacing(Vec2::new(16.0, 12.0))
                    .show(ui, |ui| {
                        ui.label("CPU Cores:");
                        ui.add(egui::Slider::new(&mut self.config.vm.cpu_cores, 1..=max_cores));
                        ui.label(
                            RichText::new(format!("Host: {} logical cores", self.hardware.cpu_cores))
                                .small()
                                .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        ui.label("Memory (MB):");
                        ui.add(
                            egui::Slider::new(&mut self.config.vm.memory_mb, 1024..=max_mem_mb)
                                .step_by(512.0),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Host: {:.1} GB (max safe {} MB)",
                                self.hardware.total_memory_mb as f32 / 1024.0,
                                max_mem_mb
                            ))
                            .small()
                            .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        ui.label("Persistent Disk Size (GB):");
                        ui.add(egui::Slider::new(
                            &mut self.config.vm.userdata_gb,
                            4..=max_disk_gb,
                        ));
                        ui.label(
                            RichText::new(format!("Free on drive: {} GB", self.hardware.free_disk_gb))
                                .small()
                                .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        ui.label("GPU Backend:");
                        egui::ComboBox::from_id_salt("gpu_backend_combo")
                            .selected_text(format!("{:?}", self.config.vm.gpu))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.config.vm.gpu,
                                    GpuBackend::Auto,
                                    "Auto (Host Vulkan/GLES)",
                                );
                                ui.selectable_value(
                                    &mut self.config.vm.gpu,
                                    GpuBackend::Gfxstream,
                                    "Gfxstream (Host)",
                                );
                                ui.selectable_value(
                                    &mut self.config.vm.gpu,
                                    GpuBackend::Angle,
                                    "ANGLE (DirectX)",
                                );
                                ui.selectable_value(
                                    &mut self.config.vm.gpu,
                                    GpuBackend::Software,
                                    "Software (SwiftShader)",
                                );
                            });
                        ui.label("");
                        ui.end_row();

                        ui.label("Hypervisor:");
                        egui::ComboBox::from_id_salt("hypervisor_combo")
                            .selected_text(format!("{:?}", self.config.vm.hypervisor))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.config.vm.hypervisor,
                                    HypervisorPreference::Auto,
                                    "Auto",
                                );
                                ui.selectable_value(
                                    &mut self.config.vm.hypervisor,
                                    HypervisorPreference::Whpx,
                                    "WHPX",
                                );
                                ui.selectable_value(
                                    &mut self.config.vm.hypervisor,
                                    HypervisorPreference::Aehd,
                                    "AEHD",
                                );
                                ui.selectable_value(
                                    &mut self.config.vm.hypervisor,
                                    HypervisorPreference::Tcg,
                                    "TCG (Software)",
                                );
                            });
                        ui.label(
                            RichText::new(format!(
                                "Detected: {}",
                                self.hypervisor.best_accelerator().to_uppercase()
                            ))
                            .small()
                            .color(TEXT_MUTED),
                        );
                        ui.end_row();
                    });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut self.config.vm.shutdown_on_window_close,
                    "Automatically stop background VM when app window closes (saves RAM/CPU)",
                );
            });

            ui.add_space(12.0);

            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Display & Audio Stream").strong().size(16.0));
                ui.add_space(8.0);

                let max_w = self.hardware.max_display_width();
                let max_h = self.hardware.max_display_height();
                let max_fps = self.hardware.max_fps();
                self.config.display.width = self.config.display.width.clamp(480, max_w);
                self.config.display.height = self.config.display.height.clamp(480, max_h);
                self.config.display.max_fps = self.config.display.max_fps.clamp(30, max_fps);

                egui::Grid::new("settings_display_grid")
                    .num_columns(3)
                    .min_col_width(190.0)
                    .spacing(Vec2::new(16.0, 12.0))
                    .show(ui, |ui| {
                        ui.label("Default Width:");
                        ui.add(
                            egui::Slider::new(&mut self.config.display.width, 480..=max_w)
                                .step_by(16.0),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Monitor: {}×{}",
                                self.hardware.screen_width, self.hardware.screen_height
                            ))
                            .small()
                            .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        ui.label("Default Height:");
                        ui.add(
                            egui::Slider::new(&mut self.config.display.height, 480..=max_h)
                                .step_by(16.0),
                        );
                        ui.label("");
                        ui.end_row();

                        ui.label("DPI:");
                        ui.add(
                            egui::Slider::new(&mut self.config.display.dpi, 120..=480)
                                .step_by(20.0),
                        );
                        ui.label("");
                        ui.end_row();

                        ui.label("Max FPS:");
                        ui.add(egui::Slider::new(
                            &mut self.config.display.max_fps,
                            30..=max_fps,
                        ));
                        ui.label(
                            RichText::new(format!("Monitor: {} Hz", self.hardware.screen_refresh_hz))
                                .small()
                                .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        ui.label("Video Bitrate (Mbps):");
                        let mut mbps = (self.config.display.video_bit_rate / 1_000_000).max(4);
                        if ui.add(egui::Slider::new(&mut mbps, 4..=40)).changed() {
                            self.config.display.video_bit_rate = mbps * 1_000_000;
                        }
                        ui.label("");
                        ui.end_row();
                    });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut self.config.display.audio_enabled,
                    "Forward Android app audio to Windows",
                );
            });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Save Settings").clicked() {
                    self.launch_width = self.config.display.width;
                    self.launch_height = self.config.display.height;
                    match self.config.save(&self.paths.config_file) {
                        Ok(()) => {
                            self.show_toast(true, "Settings saved.");
                        }
                        Err(err) => {
                            self.show_toast(false, format!("Failed to save: {err}"));
                        }
                    }
                }
                if secondary_button(ui, "Reset to Defaults").clicked() {
                    self.config = AppConfig::default();
                    self.launch_width = self.config.display.width;
                    self.launch_height = self.config.display.height;
                    self.show_toast(
                        true,
                        "Default values loaded (click Save Settings to apply).",
                    );
                }
            });
        });
    }
}

impl eframe::App for RustDroidApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_worker_events(ctx);
        self.handle_startup_action(ctx);

        self.render_sidebar(ctx);
        self.render_bottom_bar(ctx);

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(theme::BG_BASE)
                    .inner_margin(Margin::same(18)),
            )
            .show(ctx, |ui| {
                match self.active_tab {
                    NavTab::Library => self.render_library_tab(ui, ctx),
                    NavTab::RunApk => self.render_run_apk_tab(ui, ctx),
                    NavTab::Setup => self.render_setup_tab(ui, ctx),
                    NavTab::Settings => self.render_settings_tab(ui),
                }
            });

        self.render_app_options_modal(ctx);
        self.render_toast(ctx);
        self.handle_dropped_files(ctx);
    }
}

impl RustDroidApp {
    fn render_app_options_modal(&mut self, ctx: &egui::Context) {
        let Some((pkg, display_name, mut prefs)) = self.editing_app_prefs.take() else {
            return;
        };

        let mut keep_open = true;
        let mut save_clicked = false;
        let mut cancel_clicked = false;

        egui::Window::new(format!("{display_name} — App Options"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(470.0, 260.0))
            .open(&mut keep_open)
            .show(ctx, |ui| {
                ui.label(RichText::new(&pkg).small().color(TEXT_MUTED));
                ui.add_space(10.0);

                ui.label(RichText::new("Window Resolution").strong());
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let is_default = prefs.width.is_none() && prefs.height.is_none();
                    if preset_toggle_button(ui, "Global Default", is_default).clicked() {
                        prefs.width = None;
                        prefs.height = None;
                    }
                    for (label, w, h) in [
                        ("1280×720", 1280, 720),
                        ("1600×900", 1600, 900),
                        ("1920×1080", 1920, 1080),
                        ("Portrait 720×1280", 720, 1280),
                    ] {
                        let selected = prefs.width == Some(w) && prefs.height == Some(h);
                        if preset_toggle_button(ui, label, selected).clicked() {
                            prefs.width = Some(w);
                            prefs.height = Some(h);
                        }
                    }
                });

                ui.add_space(10.0);
                ui.label(RichText::new("Screen Rotation").strong());
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (label, val) in [
                        ("Auto", None),
                        ("90°", Some("90")),
                        ("180°", Some("180")),
                        ("270°", Some("270")),
                    ] {
                        let selected = prefs.orientation.as_deref() == val;
                        if preset_toggle_button(ui, label, selected).clicked() {
                            prefs.orientation = val.map(String::from);
                        }
                    }
                });

                ui.add_space(10.0);
                ui.label(RichText::new("Launch Behavior").strong());
                ui.add_space(4.0);
                ui.checkbox(&mut prefs.fullscreen, "Launch in fullscreen");
                ui.checkbox(&mut prefs.show_fps, "Show FPS counter");
                ui.checkbox(&mut prefs.no_shutdown, "Keep background VM running on close");
                ui.checkbox(&mut prefs.software_cpu, "Force software CPU (TCG)");

                ui.add_space(14.0);
                ui.separator();
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "Save Options").clicked() {
                        save_clicked = true;
                    }
                    if secondary_button(ui, "Cancel").clicked() {
                        cancel_clicked = true;
                    }
                });
            });

        if save_clicked {
            match self.library.update_prefs(&self.paths, &pkg, prefs) {
                Ok(()) => {
                    self.show_toast(true, format!("Saved launch options for {display_name}."));
                }
                Err(err) => {
                    self.show_toast(false, format!("Failed to save app options: {err}"));
                }
            }
        } else if keep_open && !cancel_clicked {
            self.editing_app_prefs = Some((pkg, display_name, prefs));
        }
    }

    fn render_toast(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else {
            return;
        };

        let elapsed = toast.created_at.elapsed();
        if elapsed >= toast.duration {
            self.toast = None;
            return;
        }

        // Smooth fade-in (180ms) and fade-out (450ms)
        let fade_in = (elapsed.as_secs_f32() / 0.18).clamp(0.0, 1.0);
        let remaining = (toast.duration - elapsed).as_secs_f32();
        let fade_out = (remaining / 0.45).clamp(0.0, 1.0);
        let alpha = fade_in.min(fade_out);

        ctx.request_repaint_after(Duration::from_millis(16));

        let accent = if toast.ok { STATUS_OK } else { STATUS_ERR };
        let bg = fade_color(Color32::from_rgb(28, 25, 31), alpha * 0.97);
        let border = fade_color(accent, alpha * 0.85);
        let text_col = fade_color(TEXT_PRIMARY, alpha);
        let msg = toast.message.clone();
        let bottom_offset = if self.show_logs { -192.0 } else { -48.0 };

        let mut dismissed = false;
        egui::Area::new(egui::Id::new("rustdroid_toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, bottom_offset))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.2_f32, border))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                4.5,
                                fade_color(accent, alpha),
                            );
                            ui.label(RichText::new(&msg).size(13.0).color(text_col));
                            ui.add_space(6.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("X")
                                            .small()
                                            .strong()
                                            .color(fade_color(TEXT_MUTED, alpha)),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .min_size(Vec2::new(22.0, 22.0)),
                                )
                                .clicked()
                            {
                                dismissed = true;
                            }
                        });
                    });
            });

        if dismissed {
            self.toast = None;
        }
    }
}

fn preset_toggle_button(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let (fill, stroke, text_color) = if selected {
        (RUST_SOFT_BG, Stroke::new(1.5_f32, RUST_PRIMARY), RUST_BRIGHT)
    } else {
        (
            Color32::from_rgb(38, 34, 41),
            Stroke::new(1.0_f32, BORDER_SUBTLE),
            TEXT_PRIMARY,
        )
    };
    ui.add(
        egui::Button::new(RichText::new(label).strong().color(text_color))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 30.0)),
    )
}

fn status_row(ui: &mut egui::Ui, name: &str, ok: bool) {
    ui.horizontal(|ui| {
        ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ok {
                status_badge(ui, "OK", STATUS_OK);
            } else {
                status_badge(ui, "MISSING", STATUS_ERR);
            }
        });
    });
}

fn fade_color(c: Color32, alpha: f32) -> Color32 {
    let a = (c.a() as f32 * alpha.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn draw_nav_icon(painter: &egui::Painter, tab: NavTab, c: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.6_f32, color);
    match tab {
        NavTab::Library => {
            // Crisp 2x2 rounded grid icon
            for (dx, dy) in [(-4.2_f32, -4.2_f32), (4.2, -4.2), (-4.2, 4.2), (4.2, 4.2)] {
                let r = egui::Rect::from_center_size(
                    egui::pos2(c.x + dx, c.y + dy),
                    Vec2::splat(5.6),
                );
                painter.rect_stroke(r, CornerRadius::same(1), stroke, StrokeKind::Inside);
            }
        }
        NavTab::RunApk => {
            // Clean play triangle inside a subtle rounded frame
            let pts = vec![
                egui::pos2(c.x - 4.5, c.y - 6.0),
                egui::pos2(c.x + 6.5, c.y),
                egui::pos2(c.x - 4.5, c.y + 6.0),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        NavTab::Setup => {
            // CPU / hardware chip icon (square body + pins on 4 sides)
            let body = egui::Rect::from_center_size(c, Vec2::splat(9.5));
            painter.rect_stroke(body, CornerRadius::same(2), stroke, StrokeKind::Inside);
            for offset in [-2.4_f32, 2.4] {
                // Top & bottom pins
                painter.line_segment(
                    [egui::pos2(c.x + offset, body.top() - 3.0), egui::pos2(c.x + offset, body.top())],
                    stroke,
                );
                painter.line_segment(
                    [egui::pos2(c.x + offset, body.bottom()), egui::pos2(c.x + offset, body.bottom() + 3.0)],
                    stroke,
                );
                // Left & right pins
                painter.line_segment(
                    [egui::pos2(body.left() - 3.0, c.y + offset), egui::pos2(body.left(), c.y + offset)],
                    stroke,
                );
                painter.line_segment(
                    [egui::pos2(body.right(), c.y + offset), egui::pos2(body.right() + 3.0, c.y + offset)],
                    stroke,
                );
            }
        }
        NavTab::Settings => {
            // Clean 3-slider controls icon
            for (dy, knob_x) in [(-5.0_f32, -2.5_f32), (0.0, 3.0), (5.0, -1.0)] {
                let y = c.y + dy;
                painter.line_segment(
                    [egui::pos2(c.x - 7.0, y), egui::pos2(c.x + 7.0, y)],
                    stroke,
                );
                painter.circle_filled(egui::pos2(c.x + knob_x, y), 2.3, color);
            }
        }
    }
}

fn draw_plus_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(2.0_f32, color);
    painter.line_segment([egui::pos2(c.x - 5.5, c.y), egui::pos2(c.x + 5.5, c.y)], stroke);
    painter.line_segment([egui::pos2(c.x, c.y - 5.5), egui::pos2(c.x, c.y + 5.5)], stroke);
}

fn draw_chevron_icon(painter: &egui::Painter, c: egui::Pos2, point_left: bool, color: Color32) {
    let stroke = Stroke::new(1.7_f32, color);
    let dir = if point_left { -1.0_f32 } else { 1.0_f32 };
    for shift in [-2.5_f32, 2.5] {
        let x0 = c.x + shift + dir * 2.5;
        let x1 = c.x + shift - dir * 2.0;
        painter.line_segment([egui::pos2(x0, c.y), egui::pos2(x1, c.y - 4.0)], stroke);
        painter.line_segment([egui::pos2(x0, c.y), egui::pos2(x1, c.y + 4.0)], stroke);
    }
}
