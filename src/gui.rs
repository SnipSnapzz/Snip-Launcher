use crate::launcher::{CreateInstanceInput, Launcher};
use crate::model::{InstanceStatus, LaunchRequest};
use anyhow::{Context, Result};
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

pub fn run(config_path: PathBuf) -> Result<()> {
    let runtime = Runtime::new().context("Failed to create runtime for GUI")?;
    let launcher = runtime
        .block_on(Launcher::new(config_path))
        .context("Failed to initialize launcher for GUI")?;

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1380.0, 860.0])
            .with_min_inner_size([1024.0, 720.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Snip Launcher",
        native_options,
        Box::new(move |_cc| Ok(Box::new(SnipLauncherApp::new(launcher, runtime)))),
    )
    .map_err(|err| anyhow::anyhow!("Failed to start GUI: {err}"))
}

struct SnipLauncherApp {
    launcher: Launcher,
    runtime: Runtime,
    selected_instance_id: Option<String>,
    max_concurrency: usize,
    status_message: String,
    create_name: String,
    create_version: String,
    create_path: String,
    create_icon_key: String,
    create_loader_uid: String,
    create_loader_version: String,
    create_java_path: String,
    show_create_instance_dialog: bool,
    show_delete_instance_dialog: bool,
    delete_files_with_instance: bool,
    pending_delete_instance_id: Option<String>,
    show_logs_window: bool,
    logs_instance_id: Option<String>,
    logs_text: String,
    launch_in_progress: bool,
    launch_result_rx: Option<Receiver<String>>,
    last_running_status_sync: Instant,
}

impl SnipLauncherApp {
    fn new(launcher: Launcher, runtime: Runtime) -> Self {
        let selected_instance_id = launcher
            .config
            .instances
            .first()
            .map(|instance| instance.id.clone());
        Self {
            launcher,
            runtime,
            selected_instance_id,
            max_concurrency: 4,
            status_message: "Ready".to_string(),
            create_name: "New Instance".to_string(),
            create_version: "1.21.1".to_string(),
            create_path: String::new(),
            create_icon_key: "default".to_string(),
            create_loader_uid: String::new(),
            create_loader_version: String::new(),
            create_java_path: String::new(),
            show_create_instance_dialog: false,
            show_delete_instance_dialog: false,
            delete_files_with_instance: false,
            pending_delete_instance_id: None,
            show_logs_window: false,
            logs_instance_id: None,
            logs_text: String::new(),
            launch_in_progress: false,
            launch_result_rx: None,
            last_running_status_sync: Instant::now(),
        }
    }

    fn save_config(&mut self) {
        match self.runtime.block_on(self.launcher.save()) {
            Ok(_) => {
                self.status_message = "Config saved".to_string();
            }
            Err(err) => {
                self.status_message = format!("Save failed: {err}");
            }
        }
    }

    fn launch_single(&mut self, instance_id: String) {
        if self.launch_in_progress {
            self.status_message = "Launch already in progress".to_string();
            return;
        }

        let config_path = self.launcher.config_path.clone();
        let (tx, rx) = mpsc::channel::<String>();
        self.launch_result_rx = Some(rx);
        self.launch_in_progress = true;
        self.status_message = "Launching instance in background...".to_string();

        thread::spawn(move || {
            let outcome: Result<String> = (|| {
                let runtime = Runtime::new().context("Failed to create launch runtime")?;
                runtime.block_on(async move {
                    let mut launcher =
                        Launcher::new(config_path).await.context("Failed to load launcher config")?;
                    let request = LaunchRequest {
                        instance_id,
                        account_id: None,
                        headless: false,
                        proxy_id: None,
                        extra_args: Vec::new(),
                    };
                    let launches = launcher
                        .resolve_launch(request)
                        .map(|launch| vec![launch])
                        .context("Launch planning failed")?;
                    launcher
                        .execute_resolved_launches(launches, 1)
                        .await
                        .context("Launch execution failed")?;
                    Ok("Single launch submitted".to_string())
                })
            })();

            let message = match outcome {
                Ok(msg) => msg,
                Err(err) => format!("Single launch failed: {err}"),
            };
            let _ = tx.send(message);
        });
    }

    fn launch_assigned(&mut self) {
        if self.launch_in_progress {
            self.status_message = "Launch already in progress".to_string();
            return;
        }

        let config_path = self.launcher.config_path.clone();
        let max_concurrency = self.max_concurrency.max(1);
        let (tx, rx) = mpsc::channel::<String>();
        self.launch_result_rx = Some(rx);
        self.launch_in_progress = true;
        self.status_message = "Launching assigned instances in background...".to_string();

        thread::spawn(move || {
            let outcome: Result<String> = (|| {
                let runtime = Runtime::new().context("Failed to create launch runtime")?;
                runtime.block_on(async move {
                    let mut launcher =
                        Launcher::new(config_path).await.context("Failed to load launcher config")?;
                    let requests =
                        launcher.build_assigned_launch_requests(false, None, Vec::new());
                    if requests.is_empty() {
                        return Ok("No assigned instances found".to_string());
                    }
                    let launches = launcher
                        .resolve_launches(requests)
                        .context("Batch planning failed")?;
                    launcher
                        .execute_resolved_launches(launches, max_concurrency)
                        .await
                        .context("Batch launch execution failed")?;
                    Ok("Batch launch submitted".to_string())
                })
            })();

            let message = match outcome {
                Ok(msg) => msg,
                Err(err) => format!("Batch launch failed: {err}"),
            };
            let _ = tx.send(message);
        });
    }

    fn login_microsoft(&mut self) {
        self.status_message =
            "Opening Microsoft sign-in. Complete email/password in your browser.".to_string();
        let login_result = self.runtime.block_on(self.launcher.login_microsoft_account(true));
        self.status_message = match login_result {
            Ok(account_name) => format!("Logged in and added account: {account_name}"),
            Err(err) => format!("Microsoft login failed: {err}"),
        };
    }

    fn create_prism_instance(&mut self) {
        let normalize_optional = |value: &str| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };

        let input = CreateInstanceInput {
            name: self.create_name.trim().to_string(),
            version: self.create_version.trim().to_string(),
            target_dir: PathBuf::from(self.create_path.trim()),
            icon_key: self.create_icon_key.trim().to_string(),
            loader_uid: normalize_optional(&self.create_loader_uid),
            loader_version: normalize_optional(&self.create_loader_version),
            java_path: normalize_optional(&self.create_java_path),
        };

        if input.name.is_empty() || input.version.is_empty() {
            self.status_message = "Create Instance failed: name and version are required".to_string();
            return;
        }

        let create_result = self.runtime.block_on(self.launcher.create_instance(input));
        self.status_message = match create_result {
            Ok(instance_id) => {
                self.selected_instance_id = Some(instance_id);
                self.show_create_instance_dialog = false;
                "Created instance in Snip-managed data folder".to_string()
            }
            Err(err) => format!("Create Instance failed: {err}"),
        };
    }

    fn prompt_delete_instance(&mut self, instance_id: String) {
        self.pending_delete_instance_id = Some(instance_id);
        self.delete_files_with_instance = false;
        self.show_delete_instance_dialog = true;
    }

    fn delete_instance_confirmed(&mut self) {
        let Some(instance_id) = self.pending_delete_instance_id.clone() else {
            self.show_delete_instance_dialog = false;
            return;
        };
        let result = self
            .runtime
            .block_on(self.launcher.delete_instance(&instance_id, self.delete_files_with_instance));
        self.status_message = match result {
            Ok(name) => format!("Deleted instance '{name}'"),
            Err(err) => format!("Delete instance failed: {err}"),
        };
        if self.selected_instance_id.as_deref() == Some(instance_id.as_str()) {
            self.selected_instance_id = self
                .launcher
                .config
                .instances
                .first()
                .map(|instance| instance.id.clone());
        }
        self.show_delete_instance_dialog = false;
        self.pending_delete_instance_id = None;
    }

    fn autofill_latest_defaults(&mut self) {
        let defaults = self.runtime.block_on(self.launcher.suggested_instance_defaults());
        match defaults {
            Ok(values) => {
                self.create_version = values.minecraft_version;
                self.create_loader_uid = values.loader_uid.unwrap_or_default();
                self.create_loader_version = values.loader_version.unwrap_or_default();
                self.status_message = "Filled latest Minecraft + Fabric defaults".to_string();
            }
            Err(err) => {
                self.status_message = format!("Failed to fetch latest defaults: {err}");
            }
        }
    }

    fn open_logs_window_for_instance(&mut self, instance_id: String) {
        self.logs_instance_id = Some(instance_id);
        self.show_logs_window = true;
        self.refresh_logs_text();
    }

    fn refresh_launcher_from_disk(&mut self) {
        match self
            .runtime
            .block_on(Launcher::new(self.launcher.config_path.clone()))
        {
            Ok(launcher) => self.launcher = launcher,
            Err(err) => {
                self.status_message = format!("Failed to reload config after launch: {err}");
            }
        }
    }

    fn refresh_running_status_from_disk_if_needed(&mut self) {
        if self.launch_in_progress {
            return;
        }
        if self.last_running_status_sync.elapsed() < Duration::from_millis(1200) {
            return;
        }
        self.last_running_status_sync = Instant::now();
        if !self
            .launcher
            .config
            .instances
            .iter()
            .any(|instance| matches!(instance.status, InstanceStatus::Running))
        {
            return;
        }
        self.refresh_launcher_from_disk();
    }

    fn refresh_logs_text(&mut self) {
        let Some(instance_id) = self.logs_instance_id.as_deref() else {
            self.logs_text.clear();
            return;
        };
        let Some(instance) = self
            .launcher
            .config
            .instances
            .iter()
            .find(|inst| inst.id == instance_id)
        else {
            self.logs_text = "Instance not found".to_string();
            return;
        };

        let base = std::path::Path::new(&instance.path);
        let candidates = [
            base.join("minecraft").join("logs").join("latest.log"),
            base.join("logs").join("latest.log"),
            base.join(".snip").join("logs").join("latest.log"),
        ];
        let mut loaded = false;
        for file in candidates {
            if file.exists() {
                match std::fs::read_to_string(&file) {
                    Ok(content) => {
                        self.logs_text = content;
                        loaded = true;
                    }
                    Err(err) => {
                        self.logs_text = format!("Failed to read {}: {err}", file.display());
                        loaded = true;
                    }
                }
                break;
            }
        }
        if !loaded {
            self.logs_text = "No latest.log found yet. Launch the instance once and refresh.".to_string();
        }
    }
}

impl eframe::App for SnipLauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut pending_single_launch: Option<String> = None;
        let mut pending_delete_instance: Option<String> = None;
        let mut pending_open_logs: Option<String> = None;
        let mut should_save = false;

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Snip Launcher");
                ui.separator();
                ui.label(format!("Instances: {}", self.launcher.config.instances.len()));
                ui.separator();
                ui.label(format!("Accounts: {}", self.launcher.config.accounts.len()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Add Account").clicked() {
                        self.login_microsoft();
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Concurrency:");
                ui.add(egui::DragValue::new(&mut self.max_concurrency).range(1..=128));
                if ui.button("Save Config").clicked() {
                    self.save_config();
                }
                if ui.button("Launch Assigned").clicked() {
                    self.launch_assigned();
                }
                if self.launch_in_progress {
                    ui.separator();
                    ui.label("Launch in progress...");
                }
            });
        });

        egui::SidePanel::left("instances_sidebar")
            .resizable(true)
            .default_width(260.0)
            .show(ctx, |ui| {
                ui.heading("Instances");
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for instance in &self.launcher.config.instances {
                        let is_selected =
                            self.selected_instance_id.as_deref() == Some(instance.id.as_str());
                        if ui
                            .selectable_label(
                                is_selected,
                                format!("{} ({})", instance.name, instance.version),
                            )
                            .clicked()
                        {
                            self.selected_instance_id = Some(instance.id.clone());
                        }
                    }
                });
            });

        egui::SidePanel::right("details_panel")
            .resizable(true)
            .default_width(360.0)
            .show(ctx, |ui| {
                ui.heading("Instance Details");
                ui.separator();

                let accounts = self.launcher.config.accounts.clone();
                let proxies = self.launcher.config.proxies.clone();
                if let Some(selected_id) = self.selected_instance_id.clone() {
                    if let Some(instance) = self
                        .launcher
                        .config
                        .instances
                        .iter_mut()
                        .find(|instance| instance.id == selected_id)
                    {
                        ui.label(format!("ID: {}", instance.id));
                        ui.horizontal(|ui| {
                            ui.label("Name");
                            should_save |= ui.text_edit_singleline(&mut instance.name).changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label("Version");
                            should_save |= ui.text_edit_singleline(&mut instance.version).changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label("Path");
                            should_save |= ui.text_edit_singleline(&mut instance.path).changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label("Program");
                            should_save |= ui
                                .text_edit_singleline(&mut instance.launch_program)
                                .changed();
                        });
                        let mut args_text = instance.launch_args.join(" ");
                        ui.label("Launch Args");
                        if ui.text_edit_singleline(&mut args_text).changed() {
                            instance.launch_args = args_text
                                .split_whitespace()
                                .map(|arg| arg.to_string())
                                .collect();
                            should_save = true;
                        }

                        egui::ComboBox::from_id_salt(("details_account", instance.id.as_str()))
                            .selected_text(
                                instance
                                    .assigned_account
                                    .as_deref()
                                    .and_then(|id| accounts.iter().find(|account| account.id == id))
                                    .map(|account| account.name.clone())
                                    .unwrap_or_else(|| "<none>".to_string()),
                            )
                            .show_ui(ui, |ui| {
                                should_save |= ui
                                    .selectable_value(
                                        &mut instance.assigned_account,
                                        None,
                                        "<none>".to_string(),
                                    )
                                    .changed();
                                for account in &accounts {
                                    should_save |= ui
                                        .selectable_value(
                                            &mut instance.assigned_account,
                                            Some(account.id.clone()),
                                            account.name.clone(),
                                        )
                                        .changed();
                                }
                            });

                        egui::ComboBox::from_id_salt(("details_proxy", instance.id.as_str()))
                            .selected_text(
                                instance
                                    .proxy_id
                                    .as_deref()
                                    .and_then(|id| proxies.iter().find(|proxy| proxy.id == id))
                                    .map(|proxy| proxy.name.clone())
                                    .unwrap_or_else(|| "<none>".to_string()),
                            )
                            .show_ui(ui, |ui| {
                                should_save |= ui
                                    .selectable_value(
                                        &mut instance.proxy_id,
                                        None,
                                        "<none>".to_string(),
                                    )
                                    .changed();
                                for proxy in &proxies {
                                    should_save |= ui
                                        .selectable_value(
                                            &mut instance.proxy_id,
                                            Some(proxy.id.clone()),
                                            proxy.name.clone(),
                                        )
                                        .changed();
                                }
                            });

                        if ui.button("Open Instance Folder").clicked() {
                            if let Ok(url) =
                                url::Url::from_directory_path(std::path::Path::new(&instance.path))
                            {
                                let _ = webbrowser::open(url.as_str());
                            }
                        }
                        if ui.button("Open Mods Folder").clicked() {
                            let mods = std::path::Path::new(&instance.path)
                                .join("minecraft")
                                .join("mods");
                            let _ = std::fs::create_dir_all(&mods);
                            if let Ok(url) = url::Url::from_directory_path(&mods) {
                                let _ = webbrowser::open(url.as_str());
                            }
                        }
                        if ui.button("Open Resource Packs").clicked() {
                            let packs = std::path::Path::new(&instance.path)
                                .join("minecraft")
                                .join("resourcepacks");
                            let _ = std::fs::create_dir_all(&packs);
                            if let Ok(url) = url::Url::from_directory_path(&packs) {
                                let _ = webbrowser::open(url.as_str());
                            }
                        }
                        if ui.button("View Logs").clicked() {
                            pending_open_logs = Some(instance.id.clone());
                        }
                        if ui.button("Launch This Instance").clicked() {
                            pending_single_launch = Some(instance.id.clone());
                        }
                        if ui.button("Delete Instance").clicked() {
                            pending_delete_instance = Some(instance.id.clone());
                        }
                    } else {
                        ui.label("Selected instance no longer exists.");
                    }
                } else {
                    ui.label("Select an instance from the left list.");
                }
                ui.separator();
                ui.heading("Accounts");
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for account in &self.launcher.config.accounts {
                        ui.group(|ui| {
                            ui.label(format!("{} ({})", account.name, account.provider));
                            ui.small(format!(
                                "Owns Minecraft: {}",
                                if account.owns_minecraft { "yes" } else { "unknown/no" }
                            ));
                        });
                    }
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            let sheet_response = ui.interact(
                ui.max_rect(),
                ui.id().with("spreadsheet_context_menu"),
                egui::Sense::click(),
            );
            sheet_response.context_menu(|ui| {
                if ui.button("Add New Instance").clicked() {
                    self.show_create_instance_dialog = true;
                    ui.close();
                }
            });

            let heading_response = ui.heading("Instance Spreadsheet");
            heading_response.context_menu(|ui| {
                if ui.button("Add New Instance").clicked() {
                    self.show_create_instance_dialog = true;
                    ui.close();
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Add New Instance").clicked() {
                    self.show_create_instance_dialog = true;
                }
                ui.label("Right-click anywhere in this sheet for quick actions.");
            });
            ui.separator();
            let accounts = self.launcher.config.accounts.clone();
            let proxies = self.launcher.config.proxies.clone();

            egui::ScrollArea::both().show(ui, |ui| {
                egui::Grid::new("instance_grid")
                    .striped(true)
                    .min_col_width(95.0)
                    .show(ui, |ui| {
                        ui.strong("Instance");
                        ui.strong("Version");
                        ui.strong("Account");
                        ui.strong("Proxy");
                        ui.strong("Headless");
                        ui.strong("Status");
                        ui.strong("Launch");
                        ui.end_row();

                        for instance in &mut self.launcher.config.instances {
                            let name_response = ui.selectable_label(
                                self.selected_instance_id.as_deref() == Some(instance.id.as_str()),
                                &instance.name,
                            );
                            if name_response.clicked() {
                                self.selected_instance_id = Some(instance.id.clone());
                            }
                            name_response.context_menu(|ui| {
                                if ui.button("Launch").clicked() {
                                    pending_single_launch = Some(instance.id.clone());
                                    ui.close();
                                }
                                if ui.button("Select").clicked() {
                                    self.selected_instance_id = Some(instance.id.clone());
                                    ui.close();
                                }
                                if ui.button("Add New Instance").clicked() {
                                    self.show_create_instance_dialog = true;
                                    ui.close();
                                }
                                if ui.button("Delete").clicked() {
                                    pending_delete_instance = Some(instance.id.clone());
                                    ui.close();
                                }
                                if ui.button("View Logs").clicked() {
                                    pending_open_logs = Some(instance.id.clone());
                                    ui.close();
                                }
                            });
                            ui.label(&instance.version);

                            egui::ComboBox::from_id_salt(("grid_account", instance.id.as_str()))
                                .selected_text(
                                    instance
                                        .assigned_account
                                        .as_deref()
                                        .and_then(|id| {
                                            accounts.iter().find(|account| account.id == id)
                                        })
                                        .map(|account| account.name.clone())
                                        .unwrap_or_else(|| "<none>".to_string()),
                                )
                                .show_ui(ui, |ui| {
                                    should_save |= ui
                                        .selectable_value(
                                            &mut instance.assigned_account,
                                            None,
                                            "<none>".to_string(),
                                        )
                                        .changed();
                                    for account in &accounts {
                                        should_save |= ui
                                            .selectable_value(
                                                &mut instance.assigned_account,
                                                Some(account.id.clone()),
                                                account.name.clone(),
                                            )
                                            .changed();
                                    }
                                });

                            egui::ComboBox::from_id_salt(("grid_proxy", instance.id.as_str()))
                                .selected_text(
                                    instance
                                        .proxy_id
                                        .as_deref()
                                        .and_then(|id| proxies.iter().find(|proxy| proxy.id == id))
                                        .map(|proxy| proxy.name.clone())
                                        .unwrap_or_else(|| "<none>".to_string()),
                                )
                                .show_ui(ui, |ui| {
                                    should_save |= ui
                                        .selectable_value(
                                            &mut instance.proxy_id,
                                            None,
                                            "<none>".to_string(),
                                        )
                                        .changed();
                                    for proxy in &proxies {
                                        should_save |= ui
                                            .selectable_value(
                                                &mut instance.proxy_id,
                                                Some(proxy.id.clone()),
                                                proxy.name.clone(),
                                            )
                                            .changed();
                                    }
                                });

                            should_save |= ui.checkbox(&mut instance.headless, "").changed();
                            ui.label(match instance.status {
                                InstanceStatus::Ready => "Ready",
                                InstanceStatus::Running => "Running",
                                InstanceStatus::Stopped => "Stopped",
                                InstanceStatus::Error => "Error",
                            });
                            if ui.button("Launch").clicked() {
                                pending_single_launch = Some(instance.id.clone());
                            }
                            ui.end_row();
                        }
                    });
            });
        });

        if self.show_create_instance_dialog {
            let mut should_create = false;
            let mut should_close = false;
            egui::Window::new("Add New Instance")
                .collapsible(false)
                .resizable(true)
                .default_width(620.0)
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Name");
                        ui.text_edit_singleline(&mut self.create_name);
                        ui.label("Version");
                        ui.text_edit_singleline(&mut self.create_version);
                        if ui.button("Auto Fill Latest").clicked() {
                            self.autofill_latest_defaults();
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Path");
                        ui.text_edit_singleline(&mut self.create_path);
                        ui.small("Leave empty to auto-create in ~/.local/share/sniplauncher/instances");
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Icon");
                        ui.text_edit_singleline(&mut self.create_icon_key);
                        ui.label("Loader UID");
                        ui.text_edit_singleline(&mut self.create_loader_uid);
                        ui.label("Loader Version");
                        ui.text_edit_singleline(&mut self.create_loader_version);
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Java Path (optional)");
                        ui.text_edit_singleline(&mut self.create_java_path);
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() {
                            should_create = true;
                        }
                        if ui.button("Cancel").clicked() {
                            should_close = true;
                        }
                    });
                });
            if should_create {
                self.create_prism_instance();
            }
            if should_close {
                self.show_create_instance_dialog = false;
            }
        }

        if self.show_delete_instance_dialog {
            let mut should_delete = false;
            let mut should_close = false;
            let delete_name = self
                .pending_delete_instance_id
                .as_deref()
                .and_then(|id| self.launcher.config.instances.iter().find(|inst| inst.id == id))
                .map(|inst| inst.name.clone())
                .unwrap_or_else(|| "<unknown>".to_string());
            egui::Window::new("Delete Instance")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("Delete instance '{}'? ", delete_name));
                    ui.checkbox(
                        &mut self.delete_files_with_instance,
                        "Also delete instance files from disk",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            should_delete = true;
                        }
                        if ui.button("Cancel").clicked() {
                            should_close = true;
                        }
                    });
                });
            if should_delete {
                self.delete_instance_confirmed();
            }
            if should_close {
                self.show_delete_instance_dialog = false;
                self.pending_delete_instance_id = None;
            }
        }

        if self.show_logs_window {
            self.refresh_logs_text();
            let mut close_logs = false;
            let title = if let Some(id) = &self.logs_instance_id {
                format!("Instance Logs ({id})")
            } else {
                "Instance Logs".to_string()
            };
            egui::Window::new(title)
                .resizable(true)
                .default_width(900.0)
                .default_height(520.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Refresh").clicked() {
                            self.refresh_logs_text();
                        }
                        if ui.button("Close").clicked() {
                            close_logs = true;
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.code(&self.logs_text);
                        });
                });
            if close_logs {
                self.show_logs_window = false;
            }
        }

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Status: {}", self.status_message));
                ui.separator();
                ui.label(format!(
                    "Instances: {}",
                    self.launcher.config.instances.len()
                ));
                ui.separator();
                ui.label(format!(
                    "Accounts: {} | Proxies: {}",
                    self.launcher.config.accounts.len(),
                    self.launcher.config.proxies.len()
                ));
            });
        });

        if should_save {
            self.save_config();
        }
        if let Some(instance_id) = pending_single_launch {
            self.launch_single(instance_id);
        }
        if let Some(instance_id) = pending_delete_instance {
            self.prompt_delete_instance(instance_id);
        }
        if let Some(instance_id) = pending_open_logs {
            self.open_logs_window_for_instance(instance_id);
        }
        self.refresh_running_status_from_disk_if_needed();
        if let Some(rx) = &self.launch_result_rx {
            if let Ok(message) = rx.try_recv() {
                self.status_message = message;
                self.launch_in_progress = false;
                self.launch_result_rx = None;
                self.refresh_launcher_from_disk();
            }
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}
