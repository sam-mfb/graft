use crate::folder_search::{find_folder, search_starts};
use crate::runner::{FolderOps, PatchRunner, Phase, ProgressAction, ProgressEvent, RollbackEvent};
use crate::validator::{PatchInfo, PatchValidationError, PatchValidator};
use eframe::egui;
use graft_core::patch::{PatchError, BACKUP_DIR};
use graft_core::utils::manifest::{Manifest, ManifestEntry};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

const ACCENT: egui::Color32 = egui::Color32::from_rgb(37, 99, 235);
const SUCCESS: egui::Color32 = egui::Color32::from_rgb(22, 163, 74);
const DANGER: egui::Color32 = egui::Color32::from_rgb(220, 38, 38);
const WARNING: egui::Color32 = egui::Color32::from_rgb(217, 119, 6);
const BROWSE_WIDTH: f32 = 96.0;
const WINDOW_WIDTH: f32 = 480.0;
/// Space between the window edge and the content
const MARGIN: f32 = 22.0;
const LOG_HEIGHT: f32 = 300.0;

fn format_action(action: ProgressAction) -> &'static str {
    match action {
        ProgressAction::Validating => "Validating",
        ProgressAction::CheckingNotExists => "Checking",
        ProgressAction::BackingUp => "Backing up",
        ProgressAction::Skipping => "Skipping",
        ProgressAction::Patching => "Patching",
        ProgressAction::Adding => "Adding",
        ProgressAction::Deleting => "Deleting",
        ProgressAction::Restoring => "Restoring",
        ProgressAction::Removing => "Removing",
    }
}

/// Add a log line for a file. A file in a folder gets only its name, under a line with
/// the folder, which runs of files in the same folder share, so that lines stay short
/// enough not to wrap.
fn push_file_line(log: &mut Vec<String>, index: usize, total: usize, action: ProgressAction, file: &str) {
    let counter = format!("[{}/{}] {}:", index + 1, total, format_action(action));
    let Some((folder, name)) = file.rsplit_once('/') else {
        log.push(format!("  {} {}", counter, file));
        return;
    };
    let folder_line = format!("  {}/", folder);
    if current_folder_line(log) != Some(folder_line.as_str()) {
        log.push(folder_line);
    }
    log.push(format!("    {} \u{2026}/{}", counter, name));
}

/// The line that heads the run of file lines at the end of `log`: a folder line, or a
/// file outside of folders, which no file line belongs to. A phase line heads no run.
fn current_folder_line(log: &[String]) -> Option<&str> {
    folder_line_index(log).map(|index| log[index].as_str())
}

/// The index of the line that [`current_folder_line`] returns
fn folder_line_index(log: &[String]) -> Option<usize> {
    let index = log.iter().rposition(|line| !line.starts_with("    "))?;
    log[index].starts_with("  ").then_some(index)
}

/// The folder line to pin to the top of the log when `first_visible` is the topmost line
/// the log box shows: the one its file is in, once that folder line has scrolled out
fn pinned_folder_line(log: &[String], first_visible: usize) -> Option<usize> {
    folder_line_index(log.get(..=first_visible)?).filter(|&index| index < first_visible)
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{} bytes", bytes);
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{:.1} {}", size, UNITS[unit])
}

fn phase_step(phase: Phase) -> usize {
    match phase {
        Phase::Validating => 1,
        Phase::BackingUp => 2,
        Phase::Applying => 3,
    }
}

fn phase_label(phase: Phase) -> &'static str {
    match phase {
        Phase::Validating => "Checking the files",
        Phase::BackingUp => "Backing up the originals",
        Phase::Applying => "Applying the changes",
    }
}

/// What is known about the folder the patch would be applied to
#[derive(Debug, Clone, PartialEq)]
pub enum FolderCheck {
    /// No folder selected, and none found near the patcher
    NotChosen,
    /// Looking for the folder near the patcher
    Searching,
    /// Checking the files in the folder
    Checking { progress: f32 },
    /// The folder holds the files the patch expects
    Ready,
    /// The folder can't be patched
    Invalid { reason: String },
    /// The folder has a backup from this patcher, so it was patched before
    AlreadyPatched { modified: bool },
}

/// Application state machine states
#[derive(Debug, Clone)]
pub enum AppState {
    /// Shows the patch, the folder to patch and what is known about it
    Welcome,
    /// Patch is being applied
    Applying {
        path: PathBuf,
        progress: f32,
        current_phase: Option<Phase>,
        completed_phases: usize,
        /// What happens right now, such as "Patching data/big.bin (1.2 GB)"
        current_operation: Option<String>,
        log: Vec<String>,
    },
    /// Patch applied successfully
    Success {
        path: PathBuf,
        files_patched: usize,
        log: Vec<String>,
    },
    /// Rollback in progress
    RollingBack {
        path: PathBuf,
        progress: f32,
        current_operation: Option<String>,
        log: Vec<String>,
    },
    /// Rollback needs confirmation - target files have changed
    RollbackWarning { path: PathBuf, reason: String },
    /// Rollback completed successfully
    RollbackComplete { path: PathBuf, log: Vec<String> },
    /// An error occurred
    Error {
        message: String,
        details: Option<String>,
        log: Vec<String>,
    },
}

/// Messages from the thread that finds and checks the folder
pub enum FolderEvent {
    /// The search near the patcher finished
    Found(Option<PathBuf>),
    /// Share of the folder's files checked so far
    Progress(f32),
    /// The check finished
    Checked(FolderCheck),
}

/// Application mode
pub enum Mode {
    /// Demo mode with mock data for UI development
    Demo,
    /// Real mode with embedded patch data
    Embedded {
        patch_data: Vec<u8>,
        /// Channel for receiving progress updates from worker thread (Some when applying)
        progress_rx: Option<mpsc::Receiver<ProgressEvent>>,
        /// Channel for receiving search and check results for the folder
        folder_rx: Option<mpsc::Receiver<FolderEvent>>,
        /// Channel for receiving rollback events
        rollback_rx: Option<mpsc::Receiver<RollbackEvent>>,
    },
}

/// Main application struct
pub struct GraftApp {
    state: AppState,
    patch_info: PatchInfo,
    manifest: Manifest,
    mode: Mode,
    /// The folder to patch, once found or selected
    folder: Option<PathBuf>,
    folder_check: FolderCheck,
    /// Text input for manual path entry
    path_input: String,
    /// Window title from manifest
    title: String,
    /// The patch's icon, until it becomes a texture on the first frame
    icon: Option<egui::ColorImage>,
    icon_texture: Option<egui::TextureHandle>,
    /// Height of the current screen's content, which the window's height follows
    content_height: f32,
    /// Whether the content is higher than the window may grow, so that it has to scroll
    window_capped: bool,
}

impl GraftApp {
    /// Create a new app in demo mode with mock data
    pub fn demo() -> Self {
        let patch_info = PatchInfo::mock();
        let title = patch_info
            .title
            .clone()
            .unwrap_or_else(|| "Graft Patcher".to_string());
        GraftApp {
            state: AppState::Welcome,
            patch_info,
            manifest: Manifest::new(1, "DemoPatcher".to_string(), None),
            mode: Mode::Demo,
            folder: None,
            folder_check: FolderCheck::NotChosen,
            path_input: String::new(),
            title,
            icon: None,
            icon_texture: None,
            content_height: 0.0,
            window_capped: false,
        }
    }

    /// Create a new app with patch data
    ///
    /// Reads the patch's manifest and icon for display, stores the raw data for
    /// the worker threads, and starts looking for the folder to patch.
    pub fn new(patch_data: Vec<u8>) -> Result<Self, PatchValidationError> {
        let manifest = PatchValidator::read_manifest(&patch_data)?;
        let patch_info = PatchInfo::from_manifest(&manifest);
        let title = patch_info
            .title
            .clone()
            .unwrap_or_else(|| "Graft Patcher".to_string());
        let icon = PatchValidator::read_icon(&patch_data)
            .and_then(|png| eframe::icon_data::from_png_bytes(&png).ok())
            .map(|icon| egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba));

        let mut app = GraftApp {
            state: AppState::Welcome,
            patch_info,
            manifest,
            mode: Mode::Embedded {
                patch_data,
                progress_rx: None,
                folder_rx: None,
                rollback_rx: None,
            },
            folder: None,
            folder_check: FolderCheck::NotChosen,
            path_input: String::new(),
            title,
            icon,
            icon_texture: None,
            content_height: 0.0,
            window_capped: false,
        };
        app.start_search();
        Ok(app)
    }

    /// Look for the folder to patch near the patcher, and check it if one is found
    fn start_search(&mut self) {
        let Some(tx) = self.new_folder_channel() else { return };
        self.folder_check = FolderCheck::Searching;
        let required: Vec<String> = self
            .manifest
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ManifestEntry::Patch { file, .. } => Some(file.clone()),
                _ => None,
            })
            .collect();
        let folder_ops = FolderOps::new(self.manifest.clone());
        thread::spawn(move || {
            let found = find_folder(&search_starts(), &required);
            let _ = tx.send(FolderEvent::Found(found.clone()));
            if let Some(path) = found {
                let _ = tx.send(FolderEvent::Checked(check_folder(&folder_ops, &path, &tx)));
            }
        });
    }

    /// Check whether `path` can be patched, or was patched before
    fn start_check(&mut self, path: PathBuf) {
        self.folder = Some(path.clone());
        let Some(tx) = self.new_folder_channel() else {
            // Demo mode: any folder will do
            self.folder_check = FolderCheck::Ready;
            return;
        };
        self.folder_check = FolderCheck::Checking { progress: 0.0 };
        let folder_ops = FolderOps::new(self.manifest.clone());
        thread::spawn(move || {
            let _ = tx.send(FolderEvent::Checked(check_folder(&folder_ops, &path, &tx)));
        });
    }

    /// A new channel for folder events, replacing any earlier one so that the results
    /// of an earlier search or check are ignored. None in demo mode.
    fn new_folder_channel(&mut self) -> Option<mpsc::Sender<FolderEvent>> {
        match &mut self.mode {
            Mode::Demo => None,
            Mode::Embedded { folder_rx, .. } => {
                let (tx, rx) = mpsc::channel();
                *folder_rx = Some(rx);
                Some(tx)
            }
        }
    }

    fn select_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        let start = self.folder.clone().or_else(|| search_starts().into_iter().next());
        if let Some(start) = start {
            dialog = dialog.set_directory(start);
        }
        if let Some(path) = dialog.pick_folder() {
            self.start_check(path);
        }
    }

    fn start_apply(&mut self, target_path: PathBuf) {
        self.state = AppState::Applying {
            path: target_path.clone(),
            progress: 0.0,
            current_phase: None,
            completed_phases: 0,
            current_operation: None,
            log: Vec::new(),
        };

        let (patch_data, tx) = match &mut self.mode {
            // Demo mode: update() advances the progress
            Mode::Demo => return,
            Mode::Embedded { patch_data, progress_rx, .. } => {
                let (tx, rx) = mpsc::channel();
                *progress_rx = Some(rx);
                (patch_data.clone(), tx)
            }
        };

        // Worker thread creates and owns its own runner
        thread::spawn(move || {
            let runner = match PatchRunner::new(&patch_data) {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(ProgressEvent::Error {
                        message: "Failed to unpack the patch".to_string(),
                        details: Some(e.to_string()),
                    });
                    return;
                }
            };

            let _ = runner.apply(&target_path, |event| {
                let _ = tx.send(event);
            });
        });
    }

    fn start_rollback(&mut self, path: PathBuf, force: bool) {
        self.state = AppState::RollingBack {
            path: path.clone(),
            progress: 0.0,
            current_operation: None,
            log: Vec::new(),
        };

        let tx = match &mut self.mode {
            Mode::Demo => {
                self.state = AppState::RollbackComplete { path, log: Vec::new() };
                return;
            }
            Mode::Embedded { rollback_rx, .. } => {
                let (tx, rx) = mpsc::channel();
                *rollback_rx = Some(rx);
                tx
            }
        };

        let folder_ops = FolderOps::new(self.manifest.clone());
        thread::spawn(move || {
            let _ = folder_ops.rollback(&path, force, |event| {
                let _ = tx.send(event);
            });
        });
    }

    fn process_folder_messages(&mut self) {
        let Mode::Embedded { folder_rx, .. } = &mut self.mode else { return };
        let messages: Vec<_> = folder_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for event in messages {
            match event {
                FolderEvent::Found(found) => {
                    self.folder_check = match &found {
                        Some(_) => FolderCheck::Checking { progress: 0.0 },
                        None => FolderCheck::NotChosen,
                    };
                    self.folder = found;
                }
                FolderEvent::Progress(progress) => self.folder_check = FolderCheck::Checking { progress },
                FolderEvent::Checked(check) => self.folder_check = check,
            }
        }
    }

    fn process_progress_messages(&mut self) {
        let progress_rx = match &mut self.mode {
            Mode::Demo => return,
            Mode::Embedded { progress_rx, .. } => progress_rx,
        };

        // Collect messages first to avoid borrow issues
        let messages: Vec<_> = progress_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();

        let mut should_clear_rx = false;

        for event in messages {
            match event {
                ProgressEvent::PhaseStarted { phase } => {
                    if let AppState::Applying {
                        log,
                        current_phase,
                        completed_phases,
                        progress,
                        current_operation,
                        ..
                    } = &mut self.state
                    {
                        // Mark previous phase as complete
                        if current_phase.is_some() {
                            *completed_phases += 1;
                        }
                        *current_phase = Some(phase);
                        *current_operation = None;
                        log.push(format!("[{}]", phase));
                        // Each phase is 1/3 of the bar
                        *progress = *completed_phases as f32 / 3.0;
                    }
                }
                ProgressEvent::Operation {
                    file,
                    index,
                    total,
                    action,
                    file_bytes,
                    ..
                } => {
                    if let AppState::Applying { log, current_operation, .. } = &mut self.state {
                        push_file_line(log, index, total, action, &file);
                        *current_operation =
                            Some(format!("{} {} ({})", format_action(action), file, format_size(file_bytes)));
                    }
                }
                ProgressEvent::BytesDone { done, total } => {
                    if let AppState::Applying { progress, completed_phases, .. } = &mut self.state {
                        let phase_progress = done as f32 / total.max(1) as f32;
                        *progress = (*completed_phases as f32 + phase_progress) / 3.0;
                    }
                }
                ProgressEvent::Done { files_patched } => {
                    if let AppState::Applying { path, log, .. } = &self.state {
                        self.state = AppState::Success {
                            path: path.clone(),
                            files_patched,
                            log: log.clone(),
                        };
                    }
                    should_clear_rx = true;
                }
                ProgressEvent::Error { message, details } => {
                    let log = if let AppState::Applying { log, .. } = &self.state {
                        log.clone()
                    } else {
                        Vec::new()
                    };
                    self.state = AppState::Error { message, details, log };
                    should_clear_rx = true;
                }
            }
        }

        if should_clear_rx {
            *progress_rx = None;
        }
    }

    fn process_rollback_messages(&mut self) {
        let rollback_rx = match &mut self.mode {
            Mode::Demo => return,
            Mode::Embedded { rollback_rx, .. } => rollback_rx,
        };

        // Collect messages
        let messages: Vec<_> = rollback_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();

        let mut should_clear_rx = false;

        for event in messages {
            match event {
                RollbackEvent::ValidatingTarget => {
                    if let AppState::RollingBack { current_operation, .. } = &mut self.state {
                        *current_operation = Some("Checking the patched files".to_string());
                    }
                }
                RollbackEvent::ValidatingBackup => {
                    if let AppState::RollingBack { current_operation, .. } = &mut self.state {
                        *current_operation = Some("Checking the backup".to_string());
                    }
                }
                RollbackEvent::TargetModified { reason } => {
                    if let AppState::RollingBack { path, .. } = &self.state {
                        self.state = AppState::RollbackWarning {
                            path: path.clone(),
                            reason,
                        };
                    }
                    should_clear_rx = true;
                }
                RollbackEvent::Rolling { file, index, total, action } => {
                    if let AppState::RollingBack { log, current_operation, .. } = &mut self.state {
                        push_file_line(log, index, total, action, &file);
                        *current_operation = Some(format!("{} {}", format_action(action), file));
                    }
                }
                RollbackEvent::Advanced { fraction } => {
                    if let AppState::RollingBack { progress, .. } = &mut self.state {
                        *progress = fraction;
                    }
                }
                RollbackEvent::Done { .. } => {
                    if let AppState::RollingBack { path, log, .. } = &self.state {
                        self.state = AppState::RollbackComplete {
                            path: path.clone(),
                            log: log.clone(),
                        };
                    }
                    should_clear_rx = true;
                }
                RollbackEvent::Error { message } => {
                    if let AppState::RollingBack { log, .. } = &self.state {
                        self.state = AppState::Error {
                            message: "Rollback failed".to_string(),
                            details: Some(message),
                            log: log.clone(),
                        };
                    }
                    should_clear_rx = true;
                }
            }
        }

        if should_clear_rx {
            *rollback_rx = None;
        }
    }

    /// Demo mode: move the progress bar along, so that every screen can be seen
    fn advance_demo(&mut self) {
        if !matches!(self.mode, Mode::Demo) {
            return;
        }
        if let AppState::Applying { path, progress, current_phase, current_operation, log, .. } = &mut self.state {
            *progress += 0.004;
            let phase = [Phase::Validating, Phase::BackingUp, Phase::Applying][((*progress * 3.0) as usize).min(2)];
            if *current_phase != Some(phase) {
                *current_phase = Some(phase);
                log.push(format!("[{}]", phase));
            }
            *current_operation = Some(format!("{} demo/file_{}.bin (1.0 MB)", phase, (*progress * 100.0) as usize));
            if *progress >= 1.0 {
                self.state = AppState::Success { path: path.clone(), files_patched: 42, log: log.clone() };
            }
        }
    }

    fn icon_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        if let Some(image) = self.icon.take() {
            self.icon_texture = Some(ctx.load_texture("patch-icon", image, egui::TextureOptions::LINEAR));
        }
        self.icon_texture.clone()
    }

    /// The patch's icon and title, at the top of the screens that work on the folder
    fn render_header(&mut self, ui: &mut egui::Ui) {
        let texture = self.icon_texture(ui.ctx());
        ui.horizontal(|ui| {
            if let Some(texture) = texture {
                ui.add(egui::Image::new((texture.id(), egui::vec2(48.0, 48.0))).corner_radius(8.0));
                ui.add_space(6.0);
            }
            ui.add(egui::Label::new(egui::RichText::new(&self.title).size(21.0).strong()).wrap());
        });
        ui.add_space(14.0);
    }

    fn render_welcome(&mut self, ui: &mut egui::Ui) {
        self.render_header(ui);

        let description = self.patch_info.description.as_deref().unwrap_or("Select the folder to patch.");
        ui.label(description);
        ui.add_space(18.0);

        ui.label(egui::RichText::new("Folder to patch").strong());
        ui.add_space(2.0);
        // A top-aligned row, because a right-to-left layout hands the box all the height left below it
        ui.horizontal_top(|ui| {
            let box_width = ui.available_width() - BROWSE_WIDTH - ui.spacing().item_spacing.x;
            let box_layout = egui::Layout::top_down(egui::Align::Min);
            let path = ui.allocate_ui_with_layout(egui::vec2(box_width, 0.0), box_layout, |ui| match &self.folder {
                Some(folder) => path_box(ui, folder),
                None => text_box(ui, egui::Label::new(egui::RichText::new("No folder selected").weak())),
            });
            // As high as the box while it has one line, so that both line up
            let one_line = ui.text_style_height(&egui::TextStyle::Body) + 16.0;
            let height = path.response.rect.height().min(one_line);
            let browse = egui::Button::new("Browse...").min_size(egui::vec2(BROWSE_WIDTH, height)).corner_radius(6.0);
            if ui.add(browse).clicked() {
                self.select_folder();
            }
        });
        ui.add_space(6.0);
        self.render_folder_status(ui);
        ui.add_space(18.0);
        self.render_folder_actions(ui);
        ui.add_space(14.0);

        egui::CollapsingHeader::new("Details").show(ui, |ui| {
            ui.label(format!("Graft version: {}", env!("CARGO_PKG_VERSION")));
            ui.label(format!("Patch version: {}", self.patch_info.version));
            ui.label(format!(
                "{} patches | {} additions | {} deletions",
                self.patch_info.patches, self.patch_info.additions, self.patch_info.deletions
            ));

            ui.add_space(8.0);
            ui.label("Or enter the path of the folder:");
            ui.horizontal(|ui| {
                let path = PathBuf::from(&self.path_input);
                let valid = !self.path_input.is_empty() && path.is_absolute();
                let field_width = ui.available_width() - BROWSE_WIDTH - ui.spacing().item_spacing.x;
                let field_layout = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(egui::vec2(field_width, 0.0), field_layout, |ui| {
                    let field = egui::TextEdit::singleline(&mut self.path_input).hint_text("/path/to/folder");
                    ui.add(field.desired_width(f32::INFINITY));
                });
                let use_path = ui.add_enabled(valid, egui::Button::new("Use Path").min_size(egui::vec2(BROWSE_WIDTH, 0.0)));
                if use_path.clicked() {
                    self.start_check(path);
                }
            });
        });

        if matches!(self.mode, Mode::Demo) {
            ui.add_space(8.0);
            ui.label(egui::RichText::new("(Demo Mode)").weak().italics());
        }
    }

    fn render_folder_status(&self, ui: &mut egui::Ui) {
        match &self.folder_check {
            FolderCheck::NotChosen => {
                status_line(ui, Some(Symbol::Info), "Click Browse... to select the folder.")
            }
            FolderCheck::Searching => status_line(ui, None, "Looking for the folder..."),
            FolderCheck::Checking { progress } => {
                status_line(ui, None, &format!("Checking the files... {:.0}%", progress * 100.0))
            }
            FolderCheck::Ready => status_line(
                ui,
                Some(Symbol::Check),
                &format!("All {} files match. Ready to patch.", self.patch_info.entry_count),
            ),
            FolderCheck::Invalid { reason } => {
                status_line(ui, Some(Symbol::Cross), "This folder doesn't hold the files this patch expects.");
                ui.add(egui::Label::new(egui::RichText::new(reason).small().weak()).wrap());
            }
            FolderCheck::AlreadyPatched { modified: false } => status_line(
                ui,
                Some(Symbol::Info),
                "This folder already has the patch. Roll it back to restore the original files.",
            ),
            FolderCheck::AlreadyPatched { modified: true } => status_line(
                ui,
                Some(Symbol::Exclamation),
                "This folder was patched, but some files changed since.",
            ),
        }
    }

    fn render_folder_actions(&mut self, ui: &mut egui::Ui) {
        let Some(folder) = self.folder.clone() else {
            primary_button(ui, "Apply Patch", false);
            return;
        };
        match self.folder_check {
            FolderCheck::AlreadyPatched { modified: false } => {
                if primary_button(ui, "Roll Back", true).clicked() {
                    self.start_rollback(folder, false);
                }
            }
            FolderCheck::AlreadyPatched { modified: true } => {
                if primary_button(ui, "Roll Back Anyway", true).clicked() {
                    self.start_rollback(folder.clone(), true);
                }
                ui.vertical_centered(|ui| {
                    if link_button(ui, "Apply the patch again").clicked() {
                        self.start_apply(folder);
                    }
                });
            }
            _ => {
                let ready = self.folder_check == FolderCheck::Ready;
                if primary_button(ui, "Apply Patch", ready).clicked() {
                    self.start_apply(folder);
                }
            }
        }
    }

    fn render_applying(
        &mut self,
        ui: &mut egui::Ui,
        log: &[String],
        progress: f32,
        current_phase: Option<Phase>,
        current_operation: Option<String>,
    ) {
        self.render_header(ui);
        let step = match current_phase {
            Some(phase) => format!("Step {} of 3: {}", phase_step(phase), phase_label(phase)),
            None => "Unpacking the patch".to_string(),
        };
        render_progress(ui, &step, progress, current_operation.as_deref().unwrap_or("Starting..."));
        ui.add_space(12.0);
        log_box(ui, log, LOG_HEIGHT);
    }

    fn render_success(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        path: PathBuf,
        files_patched: usize,
        log: &[String],
    ) {
        result_heading(ui, Symbol::Check, "Patch Applied");
        ui.label(format!("{} files were patched in this folder:", files_patched));
        ui.add_space(4.0);
        path_box(ui, &path);
        ui.add_space(14.0);

        ui.label(egui::RichText::new("Backup of the original files").strong());
        ui.add_space(2.0);
        path_box(ui, &path.join(BACKUP_DIR));
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new("To undo the patch later, run this patcher again and select the same folder.")
                    .small()
                    .weak(),
            )
            .wrap(),
        );
        ui.add_space(18.0);

        if primary_button(ui, "Close", true).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.vertical_centered(|ui| {
            if link_button(ui, "Roll back now").clicked() {
                self.start_rollback(path.clone(), false);
            }
        });
        log_section(ui, log);
    }

    fn render_error(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        message: String,
        details: Option<String>,
        log: Vec<String>,
    ) {
        result_heading(ui, Symbol::Cross, &message);
        if let Some(details) = details {
            egui::Frame::NONE
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(details).monospace().small()).wrap());
                    });
                });
        }
        ui.add_space(18.0);

        if primary_button(ui, "Back", true).clicked() {
            self.state = AppState::Welcome;
            if let Some(folder) = self.folder.clone() {
                self.start_check(folder);
            }
        }
        ui.vertical_centered(|ui| {
            if link_button(ui, "Close").clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        log_section(ui, &log);
    }

    fn render_rolling_back(&mut self, ui: &mut egui::Ui, progress: f32, current_operation: Option<String>, log: &[String]) {
        self.render_header(ui);
        render_progress(ui, "Rolling back the patch", progress, current_operation.as_deref().unwrap_or("Starting..."));
        ui.add_space(12.0);
        log_box(ui, log, LOG_HEIGHT);
    }

    fn render_rollback_warning(&mut self, ui: &mut egui::Ui, path: PathBuf, reason: String) {
        result_heading(ui, Symbol::Exclamation, "Files Changed Since Patching");
        ui.add(
            egui::Label::new(
                "Some patched files were changed after the patch was applied. \
                 Rolling back replaces them with the originals from the backup.",
            )
            .wrap(),
        );
        ui.add_space(6.0);
        ui.add(egui::Label::new(egui::RichText::new(reason).small().weak()).wrap());
        ui.add_space(18.0);

        if primary_button(ui, "Roll Back Anyway", true).clicked() {
            self.start_rollback(path, true);
        }
        ui.vertical_centered(|ui| {
            if link_button(ui, "Cancel").clicked() {
                self.state = AppState::Welcome;
            }
        });
    }

    fn render_rollback_complete(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, path: PathBuf, log: &[String]) {
        result_heading(ui, Symbol::Check, "Patch Rolled Back");
        ui.label("The original files are back in this folder:");
        ui.add_space(4.0);
        path_box(ui, &path);
        ui.add_space(14.0);

        ui.label(egui::RichText::new("Backup of the original files").strong());
        ui.add_space(2.0);
        path_box(ui, &path.join(BACKUP_DIR));
        ui.add_space(2.0);
        ui.add(egui::Label::new(egui::RichText::new("The backup isn't needed anymore.").small().weak()).wrap());
        ui.add_space(18.0);

        if primary_button(ui, "Delete Backup and Close", true).clicked() {
            if let Err(e) = PatchRunner::delete_backup(&path) {
                self.state = AppState::Error {
                    message: "Failed to delete the backup".to_string(),
                    details: Some(e.to_string()),
                    log: log.to_vec(),
                };
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        ui.vertical_centered(|ui| {
            if link_button(ui, "Keep the backup and close").clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        log_section(ui, log);
    }

    /// Draw the window's contents; `update` calls this, and so do the tests
    fn show(&mut self, ctx: &egui::Context) {
        self.process_progress_messages();
        self.process_folder_messages();
        self.process_rollback_messages();
        self.advance_demo();

        // Request repaint for async states (to get progress updates)
        let checking = matches!(self.folder_check, FolderCheck::Searching | FolderCheck::Checking { .. });
        if checking || matches!(self.state, AppState::Applying { .. } | AppState::RollingBack { .. }) {
            ctx.request_repaint();
        }

        let frame = egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::same(MARGIN as i8));
        // Show the scroll bar only when the screen is too low for the window to grow to
        // the content. The window can end up a fraction of a point lower than asked,
        // because its size is rounded to whole pixels, and a scroll bar for that would
        // cover the right edge of the content.
        let visibility = if self.window_capped {
            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
        } else {
            egui::scroll_area::ScrollBarVisibility::AlwaysHidden
        };
        let scroll = egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .scroll_bar_visibility(visibility)
                .show(ui, |ui| self.show_state(ctx, ui))
        });
        self.content_height = scroll.inner.content_size.y;
        self.fit_window_to_content(ctx);
    }

    /// The window height that shows the whole content, with a point to spare for rounding
    fn window_height(&self) -> f32 {
        (self.content_height + 2.0 * MARGIN).ceil() + 1.0
    }

    /// Make the window as high as its content, so that it neither cuts off the
    /// content nor leaves empty space below it
    fn fit_window_to_content(&mut self, ctx: &egui::Context) {
        let (inner_rect, monitor_size) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().monitor_size));
        let mut height = self.window_height();
        let max_height = monitor_size.map_or(f32::INFINITY, |monitor| monitor.y * 0.9);
        self.window_capped = height > max_height;
        height = height.min(max_height);
        let current = inner_rect.map_or(0.0, |rect| rect.height());
        let send = (current - height).abs() > 1.0;
        if send {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(WINDOW_WIDTH, height)));
        }
    }

    fn show_state(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        // Clone state to avoid borrow issues
        let state = self.state.clone();
        match state {
            AppState::Welcome => self.render_welcome(ui),
            AppState::Applying {
                log,
                progress,
                current_phase,
                current_operation,
                ..
            } => self.render_applying(ui, &log, progress, current_phase, current_operation),
            AppState::Success {
                path,
                files_patched,
                log,
            } => self.render_success(ctx, ui, path, files_patched, &log),
            AppState::RollingBack { progress, current_operation, log, .. } => {
                self.render_rolling_back(ui, progress, current_operation, &log)
            }
            AppState::RollbackWarning { path, reason } => {
                self.render_rollback_warning(ui, path, reason)
            }
            AppState::RollbackComplete { path, log } => {
                self.render_rollback_complete(ctx, ui, path, &log)
            }
            AppState::Error { message, details, log } => self.render_error(ctx, ui, message, details, log),
        }
    }
}

/// Check whether `path` can be patched, or was patched before, sending the share of
/// its files checked so far to `tx` along the way
fn check_folder(folder_ops: &FolderOps, path: &Path, tx: &mpsc::Sender<FolderEvent>) -> FolderCheck {
    let report = |fraction| {
        let _ = tx.send(FolderEvent::Progress(fraction));
    };
    if PatchRunner::has_backup(path) {
        let modified = !folder_ops.is_patched(path, report);
        return FolderCheck::AlreadyPatched { modified };
    }
    match folder_ops.validate_target(path, report) {
        Ok(()) => FolderCheck::Ready,
        Err(e) => FolderCheck::Invalid { reason: describe_invalid_folder(&e) },
    }
}

/// Say which file is wrong in words a player understands, without hashes
fn describe_invalid_folder(error: &PatchError) -> String {
    match error {
        PatchError::ValidationFailed { file, reason } if reason == "file not found in target" => {
            format!("'{}' is missing.", file)
        }
        PatchError::ValidationFailed { file, reason } if reason.starts_with("hash mismatch") => {
            format!("'{}' differs from the original file this patch expects.", file)
        }
        PatchError::ValidationFailed { file, reason } if reason == "file already exists in target" => {
            format!("'{}' already exists, but this patch adds it.", file)
        }
        other => other.to_string(),
    }
}

impl eframe::App for GraftApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }
}

/// Larger text and roomier buttons than egui's defaults, for a window that players use once
fn apply_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        use egui::{FontId, TextStyle};
        style.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        style.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.visuals.selection.bg_fill = ACCENT;
    });
}

/// Symbols drawn with lines instead of font glyphs, which egui's fonts may lack
#[derive(Debug, Clone, Copy)]
enum Symbol {
    Check,
    Cross,
    Exclamation,
    Info,
}

impl Symbol {
    fn color(self) -> egui::Color32 {
        match self {
            Symbol::Check => SUCCESS,
            Symbol::Cross => DANGER,
            Symbol::Exclamation => WARNING,
            Symbol::Info => ACCENT,
        }
    }
}

/// A filled circle of `radius` with the symbol in white
fn paint_symbol(painter: &egui::Painter, center: egui::Pos2, radius: f32, symbol: Symbol) {
    use egui::vec2;
    painter.circle_filled(center, radius, symbol.color());
    let stroke = egui::Stroke::new(radius * 0.17, egui::Color32::WHITE);
    let at = |x: f32, y: f32| center + vec2(x, y) * radius;
    match symbol {
        Symbol::Check => {
            painter.add(egui::Shape::line(vec![at(-0.42, 0.02), at(-0.13, 0.31), at(0.42, -0.28)], stroke));
        }
        Symbol::Cross => {
            painter.line_segment([at(-0.3, -0.3), at(0.3, 0.3)], stroke);
            painter.line_segment([at(0.3, -0.3), at(-0.3, 0.3)], stroke);
        }
        Symbol::Exclamation => {
            painter.line_segment([at(0.0, -0.45), at(0.0, 0.12)], stroke);
            painter.circle_filled(at(0.0, 0.38), radius * 0.1, egui::Color32::WHITE);
        }
        Symbol::Info => {
            painter.circle_filled(at(0.0, -0.38), radius * 0.1, egui::Color32::WHITE);
            painter.line_segment([at(0.0, -0.12), at(0.0, 0.45)], stroke);
        }
    }
}

/// The large symbol and heading at the top of a result screen
fn result_heading(ui: &mut egui::Ui, symbol: Symbol, heading: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(4.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
        paint_symbol(ui.painter(), rect.center(), 28.0, symbol);
        ui.add_space(10.0);
        ui.add(egui::Label::new(egui::RichText::new(heading).size(21.0).strong()).wrap());
    });
    ui.add_space(14.0);
}

/// A line of text after a small symbol, or after a spinner when `symbol` is None
fn status_line(ui: &mut egui::Ui, symbol: Option<Symbol>, text: &str) {
    ui.horizontal(|ui| {
        match symbol {
            Some(symbol) => {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                paint_symbol(ui.painter(), rect.center(), 8.0, symbol);
            }
            None => {
                ui.add(egui::Spinner::new().size(16.0));
            }
        }
        ui.add(egui::Label::new(text).wrap());
    });
}

/// The step, a full-width bar with the percentage, and what happens right now
fn render_progress(ui: &mut egui::Ui, step: &str, progress: f32, current: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(step).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(format!("{:.0}%", progress * 100.0));
        });
    });
    ui.add_space(2.0);
    ui.add(egui::ProgressBar::new(progress).desired_height(12.0).fill(ACCENT).corner_radius(6.0));
    ui.add_space(4.0);
    // Two lines for the current file, so that long paths show in full, and the window
    // doesn't change its height whenever one wraps
    ui.horizontal_top(|ui| {
        ui.add(egui::Spinner::new().size(14.0));
        let height = 2.0 * ui.text_style_height(&egui::TextStyle::Body);
        let layout = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), layout, |ui| {
            ui.set_min_height(height);
            ui.add(egui::Label::new(egui::RichText::new(current).weak()).wrap());
        });
    });
}

/// The main action of a screen: a large, full-width button in the accent color
fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    // Center the text with a growing atom on each side, because buttons align their text like the layout
    let label = egui::RichText::new(text).size(17.0).color(egui::Color32::WHITE);
    let button = egui::Button::new((egui::Atom::grow(), label, egui::Atom::grow()))
        .fill(ACCENT)
        .min_size(egui::vec2(ui.available_width(), 42.0))
        .corner_radius(6.0);
    ui.add_enabled(enabled, button)
}

/// A button that looks like a link, for the less common choice next to a primary button
fn link_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add_space(4.0);
    ui.add(egui::Button::new(egui::RichText::new(text).color(ACCENT)).frame(false))
}

/// A path in a field-like box, wrapped over as many lines as it needs, because its
/// end tells which folder it is
fn path_box(ui: &mut egui::Ui, path: &Path) {
    let text = egui::RichText::new(path.display().to_string()).monospace();
    text_box(ui, egui::Label::new(text).wrap());
}

/// A field-like box as wide as the space left, holding one label
fn text_box(ui: &mut egui::Ui, label: egui::Label) {
    egui::Frame::NONE
        .fill(ui.visuals().extreme_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(label);
        });
}

/// The log in a box of the full width and the given height
fn log_box(ui: &mut egui::Ui, log: &[String], height: f32) {
    egui::Frame::NONE
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let inner_height = (height - 16.0).max(60.0);
            egui::ScrollArea::vertical()
                .max_height(inner_height)
                .auto_shrink(false)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let rects: Vec<egui::Rect> = log
                        .iter()
                        .map(|line| ui.add(egui::Label::new(egui::RichText::new(line).small()).wrap()).rect)
                        .collect();
                    // The clip rect's height is the part of the log scrolled into view;
                    // its width reaches past the box, so take that from the content
                    let viewport = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), ui.clip_rect().y_range());
                    pin_folder_line(ui, log, &rects, viewport);
                });
        });
}

/// Draw the folder line of the topmost visible file over the top of the log, once the
/// folder line itself has scrolled out, so that the "…/name" lines keep their folder
fn pin_folder_line(ui: &egui::Ui, log: &[String], line_rects: &[egui::Rect], viewport: egui::Rect) {
    let Some(first_visible) = line_rects.iter().position(|rect| rect.max.y > viewport.min.y + 0.5) else {
        return;
    };
    let Some(index) = pinned_folder_line(log, first_visible) else {
        return;
    };
    let height = line_rects[index].height();
    let rect = egui::Rect::from_min_size(viewport.min, egui::vec2(viewport.width(), height));
    let painter = ui.painter_at(viewport);
    painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let text_pos = egui::pos2(line_rects[index].min.x, viewport.min.y);
    painter.text(text_pos, egui::Align2::LEFT_TOP, &log[index], font, ui.visuals().text_color());
}

/// The log under a collapsed header, for screens where it is only of interest when something is odd
fn log_section(ui: &mut egui::Ui, log: &[String]) {
    if log.is_empty() {
        return;
    }
    ui.add_space(10.0);
    egui::CollapsingHeader::new("Log").show(ui, |ui| log_box(ui, log, 140.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_size_uses_the_largest_fitting_unit() {
        assert_eq!(format_size(500), "500 bytes");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(1_278_324_088), "1.2 GB");
    }

    fn log_after(files: &[&str]) -> Vec<String> {
        let mut log = vec!["[Applying]".to_string()];
        for (index, file) in files.iter().enumerate() {
            push_file_line(&mut log, index, 128, ProgressAction::Patching, file);
        }
        log
    }

    #[test]
    fn push_file_line_puts_the_first_file_of_a_folder_under_a_folder_line() {
        assert_eq!(log_after(&["Media/level2"]), ["[Applying]", "  Media/", "    [1/128] Patching: \u{2026}/level2"]);
    }

    #[test]
    fn push_file_line_adds_only_the_name_for_the_next_file_in_the_same_folder() {
        assert_eq!(
            log_after(&["Media/level2", "Media/level5"]),
            ["[Applying]", "  Media/", "    [1/128] Patching: \u{2026}/level2", "    [2/128] Patching: \u{2026}/level5"]
        );
    }

    #[test]
    fn push_file_line_adds_a_folder_line_when_the_folder_changes() {
        assert_eq!(
            log_after(&["Media/level2", "sce_sys/icon0.png"]),
            [
                "[Applying]",
                "  Media/",
                "    [1/128] Patching: \u{2026}/level2",
                "  sce_sys/",
                "    [2/128] Patching: \u{2026}/icon0.png"
            ]
        );
    }

    #[test]
    fn push_file_line_writes_a_file_outside_of_folders_in_full_and_ends_the_run() {
        assert_eq!(
            log_after(&["Media/level2", "eboot.bin", "Media/level5"]),
            [
                "[Applying]",
                "  Media/",
                "    [1/128] Patching: \u{2026}/level2",
                "  [2/128] Patching: eboot.bin",
                "  Media/",
                "    [3/128] Patching: \u{2026}/level5"
            ]
        );
    }

    #[test]
    fn push_file_line_repeats_the_folder_line_after_a_phase_line() {
        let mut log = log_after(&["Media/level2"]);
        log.push("[Verifying]".to_string());
        push_file_line(&mut log, 0, 128, ProgressAction::Validating, "Media/level2");
        assert_eq!(log[3..], ["[Verifying]", "  Media/", "    [1/128] Validating: \u{2026}/level2"]);
    }

    #[test]
    fn pinned_folder_line_is_the_folder_of_the_topmost_visible_file() {
        let log = log_after(&["Media/level2", "Media/level5", "Media/level9"]);
        assert_eq!(pinned_folder_line(&log, 3), Some(1));
    }

    #[test]
    fn pinned_folder_line_is_none_while_the_folder_line_is_visible() {
        let log = log_after(&["Media/level2", "Media/level5"]);
        assert_eq!(pinned_folder_line(&log, 1), None);
    }

    #[test]
    fn pinned_folder_line_is_none_when_the_topmost_line_is_a_file_outside_of_folders() {
        let log = log_after(&["Media/level2", "eboot.bin", "Media/level5"]);
        assert_eq!(pinned_folder_line(&log, 3), None);
    }

    #[test]
    fn pinned_folder_line_is_none_when_the_topmost_line_is_a_phase_line() {
        let log = log_after(&["Media/level2"]);
        assert_eq!(pinned_folder_line(&log, 0), None);
    }

    fn validation_failed(reason: &str) -> PatchError {
        PatchError::ValidationFailed { file: "Media/level5".to_string(), reason: reason.to_string() }
    }

    #[test]
    fn describe_invalid_folder_names_a_missing_file() {
        let error = validation_failed("file not found in target");
        assert_eq!(describe_invalid_folder(&error), "'Media/level5' is missing.");
    }

    #[test]
    fn describe_invalid_folder_names_a_changed_file_without_its_hashes() {
        let error = validation_failed("hash mismatch: expected 3f2a, got 9bc1");
        assert_eq!(
            describe_invalid_folder(&error),
            "'Media/level5' differs from the original file this patch expects."
        );
    }

    #[test]
    fn describe_invalid_folder_names_a_file_the_patch_would_add() {
        let error = validation_failed("file already exists in target");
        assert_eq!(describe_invalid_folder(&error), "'Media/level5' already exists, but this patch adds it.");
    }

    #[test]
    fn describe_invalid_folder_keeps_other_errors_as_they_are() {
        let error = PatchError::ManifestNotFound;
        assert_eq!(describe_invalid_folder(&error), "manifest.json not found in patch directory");
    }
}

/// Run the GUI application
pub fn run(patch_data: Option<&[u8]>) -> eframe::Result<()> {
    // The window's height follows the content, see `fit_window_to_content`, so players
    // can't resize it
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([WINDOW_WIDTH, 420.0])
        .with_resizable(false)
        .with_maximize_button(false);
    // Show the patch's icon in the title bar and taskbar, instead of egui's default.
    let icon = patch_data
        .and_then(PatchValidator::read_icon)
        .and_then(|png| eframe::icon_data::from_png_bytes(&png).ok());
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };

    let app: GraftApp = if let Some(data) = patch_data {
        match GraftApp::new(data.to_vec()) {
            Ok(app) => app,
            Err(e) => {
                eprintln!("Failed to load embedded patch: {}", e);
                return Err(eframe::Error::AppCreation(Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    e.to_string(),
                ))));
            }
        }
    } else {
        GraftApp::demo()
    };

    let title = app.title.clone();
    eframe::run_native(
        &title,
        options,
        Box::new(|cc| {
            apply_style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
