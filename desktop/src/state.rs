//! Application state, background events, and runtime tasks for the desktop app.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::{Pixels, TextEdit, Waker};
use serde_json::Value;

use crate::core::adb::{self, InstalledApp};
use crate::core::backend::{
    check_health, fetch_pending_approval, fetch_snapshot, fetch_snapshot_tier2,
    send_approval_decision, LiveBackend, PendingApproval,
};
use crate::core::codemode::ActionRecord;
use crate::core::config::{self, AppConfig};
use crate::core::devices::{self, BridgeConfig, DeviceProfile};
use crate::core::llm::{self, AgentEvent, LlmConfig, OpenAiLlm, RunOptions, RunSummary, TaskUsage};
use crate::core::screen;
use crate::core::skills;
use crate::core::timing::{format_duration_ms, TimingSummary};

pub const ICON_PNG: &[u8] = include_bytes!("../assets/octodroid-icon.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Agent,
    Devices,
    Apps,
    Skills,
    Settings,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Agent,
        Page::Devices,
        Page::Apps,
        Page::Skills,
        Page::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Agent => "Agent",
            Page::Devices => "Devices",
            Page::Apps => "Apps",
            Page::Skills => "Skills",
            Page::Settings => "Settings",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Page::Agent => "agent",
            Page::Devices => "devices",
            Page::Apps => "apps",
            Page::Skills => "skills",
            Page::Settings => "settings",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Idle,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub enum EntryKind {
    Info,
    Thought,
    Code,
    Observation,
    Complete,
    Error,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct TimelineEntry {
    pub kind: EntryKind,
    pub title: String,
    pub body: String,
    pub detail: String,
    pub ok: Option<bool>,
}

impl TimelineEntry {
    pub fn info(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            kind: EntryKind::Info,
            title: title.into(),
            body: body.into(),
            detail: String::new(),
            ok: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HistoryTurn {
    pub goal: String,
    pub timeline: Vec<TimelineEntry>,
    pub open_entries: Vec<usize>,
    pub status: RunStatus,
    pub error: Option<String>,
    pub device: String,
    pub model: String,
    pub steps: u32,
    pub actions: u32,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub steps: u32,
    pub actions: u32,
    pub ttft_ms: f64,
    pub tokens_per_sec: f64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub elapsed_ms: u64,
    pub step_ttft_ms: u64,
    pub step_llm_ms: u64,
    pub step_total_ms: u64,
}

#[derive(Clone)]
pub struct PreviewData {
    pub pixels: Option<Pixels>,
    pub screen_text: String,
    pub package: String,
    pub nodes: usize,
    pub width: u32,
    pub height: u32,
    pub tier: u64,
}

#[derive(Clone, Debug)]
pub struct HealthInfo {
    pub device: String,
    pub ok: bool,
    pub service: String,
    pub mode: String,
    pub paused: bool,
    pub needs_human: bool,
    pub paused_reason: String,
}

#[derive(Clone, Debug)]
pub enum HealthState {
    Ok(HealthInfo),
    Err { device: String, message: String },
}

#[derive(Clone)]
pub struct ToastData {
    pub title: String,
    pub description: String,
}

pub enum UiEvent {
    Agent(AgentEvent),
    Approval {
        result: Result<Option<PendingApproval>, String>,
    },
    ApprovalDecision {
        id: String,
        approve: bool,
        result: Result<(), String>,
    },
    Preview {
        device: String,
        result: Result<PreviewData, String>,
    },
    Health {
        device: String,
        result: Result<Value, String>,
    },
    AppsList {
        result: Result<(String, Vec<InstalledApp>, HashMap<String, String>), String>,
    },
    AppIcon {
        package: String,
        png: Vec<u8>,
    },
    AppsInstall {
        result: Result<String, String>,
    },
    AppsPickApk {
        result: Result<Option<String>, String>,
    },
    AppsUninstall {
        package: String,
        result: Result<String, String>,
    },
    UsbSetup {
        result: Result<adb::UsbSetupOutcome, String>,
    },
    UsbDevices {
        result: Result<Vec<adb::UsbDevice>, String>,
    },
    Emulators {
        result: Result<Vec<adb::EmulatorAvd>, String>,
    },
    EmulatorStarted {
        result: Result<adb::EmulatorStartOutcome, String>,
    },
    EmulatorStopped {
        result: Result<String, String>,
    },
    NativeAndroid {
        result: Result<adb::NativeAndroidStatus, String>,
    },
    NativeAndroidStarted {
        result: Result<adb::RedroidStartOutcome, String>,
    },
    NativeAndroidStopped {
        result: Result<String, String>,
    },
    Vphone {
        result: Result<adb::VphoneStatus, String>,
    },
    VphoneStarted {
        result: Result<String, String>,
    },
    VphoneStopped {
        result: Result<String, String>,
    },
}

pub struct State {
    pub page: Page,
    pub config: AppConfig,
    pub bridge: BridgeConfig,
    pub bridge_path: PathBuf,
    pub config_path: PathBuf,

    // Brand icon (decoded once from the bundled PNG)
    pub icon_pixels: Option<Pixels>,

    // Editable field state
    pub goal: TextEdit,
    pub base_url_edit: TextEdit,
    pub model_edit: TextEdit,
    pub api_key_edit: TextEdit,
    pub custom_instructions_edit: TextEdit,
    pub dev_name: TextEdit,
    pub dev_url: TextEdit,
    pub dev_token: TextEdit,
    pub dev_adb: TextEdit,
    pub show_api_key: bool,
    pub selected_skill: usize,

    // Desktop HITL approval
    pub pending_approval: Option<PendingApproval>,
    pub approval_busy: bool,
    pub approval_error: Option<String>,

    // Agent runtime
    pub running: bool,
    pub stopping: bool,
    pub cancel: Option<Arc<AtomicBool>>,
    pub status: RunStatus,
    pub history: Vec<HistoryTurn>,
    pub run_goal: String,
    pub timeline: Vec<TimelineEntry>,
    pub open_entries: Vec<usize>,
    pub live_thought: String,
    pub live_code: String,
    pub current_phase: String,
    pub agent_error: Option<String>,
    pub metrics: Metrics,
    pub last_summary: Option<RunSummary>,
    pub run_started: Option<Instant>,

    // Phone preview / live screen share
    pub preview: Option<PreviewData>,
    pub preview_device: Option<String>,
    pub preview_error: Option<String>,
    pub preview_busy: bool,
    pub preview_pending: bool,
    pub preview_stop: Option<Arc<AtomicBool>>,
    pub preview_fast: Arc<AtomicBool>,
    pub preview_loop_device: Option<String>,

    // Device health
    pub health: Option<HealthState>,
    pub health_busy: bool,

    // Settings / devices notices
    pub settings_error: Option<String>,
    pub device_error: Option<String>,
    pub settings_saved: bool,

    // Installed apps (via ADB)
    pub apps: Vec<InstalledApp>,
    pub apps_device: Option<String>,
    pub apps_busy: bool,
    pub apps_loaded: bool,
    pub apps_action_busy: Option<String>,
    pub apps_error: Option<String>,
    pub apps_show_system: bool,
    pub apps_search: TextEdit,
    pub apk_path_edit: TextEdit,
    pub apps_picking_apk: bool,
    pub app_icons: HashMap<String, Pixels>,
    pub usb_setup_busy: bool,
    pub usb_setup_serial: Option<String>,
    pub usb_devices: Vec<adb::UsbDevice>,
    pub usb_devices_busy: bool,
    pub emulators: Vec<adb::EmulatorAvd>,
    pub emulators_busy: bool,
    pub emulators_loaded: bool,
    pub emulators_error: Option<String>,
    pub emulator_busy_avd: Option<String>,
    pub emulator_busy_action: Option<String>,
    pub native_android: Option<adb::NativeAndroidStatus>,
    pub native_android_busy: bool,
    pub native_android_action: Option<String>,
    pub native_android_error: Option<String>,
    pub vphone_status: Option<adb::VphoneStatus>,
    pub vphone_refreshing: bool,
    pub vphone_busy_vm: Option<String>,
    pub vphone_busy_action: Option<String>,
    pub vphone_error: Option<String>,
    pub inhibit_children: Vec<Child>,

    // Toast
    pub toast: Option<ToastData>,
    pub toast_until: Option<Instant>,

    // Event queue shared with background tasks
    pub queue: Arc<Mutex<Vec<UiEvent>>>,
    pub waker: Option<Waker>,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub fn new() -> Self {
        let config_path = config::config_path();
        let bridge_path = devices::pair_file_path();
        let mut config = config::load_config_from(&config_path);
        skills::migrate_enabled(&mut config.enabled_skills);
        let mut bridge = devices::load_config_from(&bridge_path);

        // Keep active device references coherent with the bridge config.
        if let Some(active) = config.active_device.clone() {
            if !bridge.devices.contains_key(&active) {
                config.active_device = None;
            }
        }
        if let Some(def) = bridge.default.clone() {
            if !bridge.devices.contains_key(&def) {
                bridge.default = bridge.devices.keys().next().cloned();
            }
        }
        if config.active_device.is_none() {
            config.active_device = bridge
                .default
                .clone()
                .or_else(|| bridge.devices.keys().next().cloned());
        }
        if bridge.default.is_none() {
            bridge.default = config.active_device.clone();
        }

        let stored_key = config
            .llm
            .keys
            .get(&config.llm.provider)
            .cloned()
            .unwrap_or_default();

        let icon_pixels = rune::image::png_rgba_bytes(ICON_PNG)
            .map(|(w, h, rgba)| Pixels::from_rgba(w, h, rgba));

        Self {
            page: Page::Agent,
            icon_pixels,
            base_url_edit: TextEdit::new(config.llm.base_url.clone()),
            model_edit: TextEdit::new(config.llm.model.clone()),
            api_key_edit: TextEdit::new(stored_key),
            custom_instructions_edit: TextEdit::new(config.custom_instructions.clone()),
            config,
            bridge,
            bridge_path,
            config_path,
            goal: TextEdit::default(),
            dev_name: TextEdit::default(),
            dev_url: TextEdit::new("http://127.0.0.1:8765"),
            dev_token: TextEdit::default(),
            dev_adb: TextEdit::default(),
            show_api_key: false,
            selected_skill: 0,
            pending_approval: None,
            approval_busy: false,
            approval_error: None,
            running: false,
            stopping: false,
            cancel: None,
            status: RunStatus::Idle,
            history: Vec::new(),
            run_goal: String::new(),
            timeline: Vec::new(),
            open_entries: Vec::new(),
            live_thought: String::new(),
            live_code: String::new(),
            current_phase: String::new(),
            agent_error: None,
            metrics: Metrics::default(),
            last_summary: None,
            run_started: None,
            preview: None,
            preview_device: None,
            preview_error: None,
            preview_busy: false,
            preview_pending: false,
            preview_stop: None,
            preview_fast: Arc::new(AtomicBool::new(false)),
            preview_loop_device: None,
            health: None,
            health_busy: false,
            settings_error: None,
            device_error: None,
            settings_saved: false,
            apps: Vec::new(),
            apps_device: None,
            apps_busy: false,
            apps_loaded: false,
            apps_action_busy: None,
            apps_error: None,
            apps_show_system: false,
            apps_search: TextEdit::default(),
            apk_path_edit: TextEdit::default(),
            apps_picking_apk: false,
            app_icons: HashMap::new(),
            usb_setup_busy: false,
            usb_setup_serial: None,
            usb_devices: Vec::new(),
            usb_devices_busy: false,
            emulators: Vec::new(),
            emulators_busy: false,
            emulators_loaded: false,
            emulators_error: None,
            emulator_busy_avd: None,
            emulator_busy_action: None,
            native_android: None,
            native_android_busy: false,
            native_android_action: None,
            native_android_error: None,
            vphone_status: None,
            vphone_refreshing: false,
            vphone_busy_vm: None,
            vphone_busy_action: None,
            vphone_error: None,
            inhibit_children: Vec::new(),
            toast: None,
            toast_until: None,
            queue: Arc::new(Mutex::new(Vec::new())),
            waker: None,
        }
    }

    pub fn wake(&self) {
        if let Some(w) = &self.waker {
            w();
        }
    }

    pub fn push_event(&self, event: UiEvent) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.push(event);
        drop(q);
        self.wake();
    }

    fn enqueue(queue: &Arc<Mutex<Vec<UiEvent>>>, waker: &Option<Waker>, event: UiEvent) {
        {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            q.push(event);
        }
        if let Some(w) = waker {
            w();
        }
    }

    pub fn toast(&mut self, title: impl Into<String>, description: impl Into<String>) {
        self.toast = Some(ToastData {
            title: title.into(),
            description: description.into(),
        });
        self.toast_until = Some(Instant::now() + Duration::from_secs(4));
        if let Some(waker) = self.waker.clone() {
            let _ = rune::task::spawn_after("toast-expire", Duration::from_secs(4), move || {
                waker();
            });
        }
    }

    pub fn active_device_name(&self) -> Option<String> {
        if let Some(active) = &self.config.active_device {
            if self.bridge.devices.contains_key(active) {
                return Some(active.clone());
            }
        }
        if let Some(def) = &self.bridge.default {
            if self.bridge.devices.contains_key(def) {
                return Some(def.clone());
            }
        }
        self.bridge.devices.keys().next().cloned()
    }

    pub fn active_device_profile(&self) -> Option<(String, DeviceProfile)> {
        let name = self.active_device_name()?;
        let profile = self.bridge.devices.get(&name)?.clone();
        Some((name, profile))
    }

    pub fn resolve_active(&self) -> Result<devices::ResolvedDevice, String> {
        let override_name = self.config.active_device.as_deref();
        devices::resolve_device_from(&self.bridge, override_name)
    }

    pub fn health_for_active(&self) -> Option<&HealthState> {
        let active = self.active_device_name()?;
        match &self.health {
            Some(HealthState::Ok(info)) if info.device == active => self.health.as_ref(),
            Some(HealthState::Err { device, .. }) if device == &active => self.health.as_ref(),
            _ => None,
        }
    }

    // ---------------------------------------------------------------- settings

    pub fn select_provider(&mut self, id: &str) {
        let Some(preset) = crate::core::providers::find(id) else {
            return;
        };
        self.config.llm.provider = preset.id.to_string();
        self.config.llm.base_url = preset.base_url.to_string();
        self.config.llm.model = preset.default_model.to_string();
        self.base_url_edit.replace_text(preset.base_url.to_string());
        self.model_edit.replace_text(preset.default_model.to_string());
        let stored = self
            .config
            .llm
            .keys
            .get(preset.id)
            .cloned()
            .unwrap_or_default();
        self.api_key_edit.replace_text(stored);
        self.show_api_key = false;
        self.settings_error = None;
        self.settings_saved = false;
    }

    pub fn save_settings(&mut self) {
        self.config.llm.base_url = self.base_url_edit.text.trim().to_string();
        self.config.llm.model = self.model_edit.text.trim().to_string();
        self.config.llm.set_api_key(self.api_key_edit.text.clone());
        self.config.custom_instructions = self.custom_instructions_edit.text.clone();
        self.settings_error = self.config.llm.validate().err();
        self.settings_saved = self.settings_error.is_none();
        match config::save_config_to(&self.config_path, &self.config) {
            Ok(()) => {
                if self.settings_error.is_none() {
                    self.toast("Settings saved", "Model and preferences were updated.");
                } else {
                    self.toast("Saved with warnings", "Fix the settings highlighted above.");
                }
            }
            Err(err) => {
                self.settings_error = Some(format!("Could not save settings: {err}"));
                self.settings_saved = false;
            }
        }
    }

    pub fn auto_save_config(&mut self) {
        if let Err(err) = config::save_config_to(&self.config_path, &self.config) {
            self.settings_error = Some(format!("Could not save settings: {err}"));
        }
    }

    // ---------------------------------------------------------------- skills

    pub fn skill_enabled(&self, id: &str) -> bool {
        self.config.enabled_skills.iter().any(|s| s == id)
    }

    pub fn toggle_skill(&mut self, id: &str) {
        if let Some(pos) = self.config.enabled_skills.iter().position(|s| s == id) {
            self.config.enabled_skills.remove(pos);
        } else {
            self.config.enabled_skills.push(id.to_string());
        }
        if let Err(err) = config::save_config_to(&self.config_path, &self.config) {
            self.toast("Save failed", err);
        }
    }

    // ---------------------------------------------------------------- devices

    pub fn add_device(&mut self) {
        self.device_error = None;
        let name = self.dev_name.text.trim().to_string();
        let url = self.dev_url.text.trim().to_string();
        let token = self.dev_token.text.trim().to_string();
        let adb = self.dev_adb.text.trim().to_string();
        if name.is_empty() {
            self.device_error = Some("Give this device a short name (for example, Pixel 9).".into());
            return;
        }
        if url.is_empty() || token.is_empty() {
            self.device_error = Some("Bridge URL and pairing token are required.".into());
            return;
        }
        if self.bridge.devices.contains_key(&name) {
            self.device_error = Some(format!("A device named '{name}' already exists."));
            return;
        }
        self.bridge.devices.insert(
            name.clone(),
            DeviceProfile {
                url,
                token,
                adb_serial: if adb.is_empty() { None } else { Some(adb) },
            },
        );
        if self.bridge.default.is_none() {
            self.bridge.default = Some(name.clone());
        }
        if self.config.active_device.is_none() {
            self.config.active_device = Some(name.clone());
        }
        if let Err(err) = self.persist_devices() {
            self.device_error = Some(err.clone());
            self.bridge.devices.remove(&name);
            return;
        }
        self.dev_name.replace_text("");
        self.dev_token.replace_text("");
        self.dev_adb.replace_text("");
        self.device_error = None;
        self.toast("Device added", format!("{name} is ready to pair with the bridge."));
        self.test_device(&name);
        self.ensure_live_preview();
        self.refresh_preview();
    }

    pub fn remove_device(&mut self, name: &str) {
        self.bridge.devices.remove(name);
        if self.bridge.default.as_deref() == Some(name) {
            self.bridge.default = self.bridge.devices.keys().next().cloned();
        }
        if self.config.active_device.as_deref() == Some(name) {
            self.config.active_device = self
                .bridge
                .default
                .clone()
                .or_else(|| self.bridge.devices.keys().next().cloned());
        }
        if let Some(HealthState::Ok(info)) = &self.health {
            if info.device == name {
                self.health = None;
            }
        }
        match self.persist_devices() {
            Ok(()) => {
                self.device_error = None;
                self.toast("Device removed", format!("{name} was removed from this computer."));
                if let Some(active) = self.active_device_name() {
                    self.test_device(&active);
                    self.ensure_live_preview();
                } else {
                    self.stop_live_preview();
                    self.preview = None;
                    self.preview_device = None;
                }
            }
            Err(err) => {
                self.device_error = Some(err);
            }
        }
    }

    pub fn set_default_device(&mut self, name: &str) {
        if !self.bridge.devices.contains_key(name) {
            return;
        }
        self.bridge.default = Some(name.to_string());
        self.config.active_device = Some(name.to_string());
        match self.persist_devices() {
            Ok(()) => {
                self.device_error = None;
                self.toast("Default device updated", format!("Agent runs now use {name}."));
                self.test_device(name);
                self.preview = None;
                self.preview_device = None;
                self.ensure_live_preview();
                self.refresh_preview();
            }
            Err(err) => {
                self.device_error = Some(err);
            }
        }
    }

    fn persist_devices(&self) -> Result<(), String> {
        devices::save_config_to(&self.bridge_path, &self.bridge)?;
        config::save_config_to(&self.config_path, &self.config)?;
        Ok(())
    }

    pub fn test_device(&mut self, name: &str) {
        let Some(profile) = self.bridge.devices.get(name).cloned() else {
            return;
        };
        if self.health_busy {
            return;
        }
        self.health_busy = true;
        let device = name.to_string();
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let spawn_name = format!("health-{}", device);
        let _ = rune::task::spawn(spawn_name, move || {
            let result = check_health(&profile.url, &profile.token);
            Self::enqueue(
                &queue,
                &waker,
                UiEvent::Health { device, result },
            );
        });
    }

    pub fn test_active_health(&mut self) {
        if let Some(name) = self.active_device_name() {
            self.test_device(&name);
        }
    }

    // ---------------------------------------------------------------- apps (ADB)

    pub fn active_adb_serial(&self) -> Option<String> {
        self.active_device_profile()
            .and_then(|(_, p)| p.adb_serial)
            .filter(|s| !s.trim().is_empty())
    }

    pub fn refresh_apps(&mut self) {
        if self.apps_busy {
            return;
        }
        self.apps_busy = true;
        self.apps_error = None;
        let serial = self.active_adb_serial();
        let include_system = self.apps_show_system;
        let bridge = self.resolve_active().ok();
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("adb-list-apps", move || {
            let result = adb::list_installed_apps(serial.as_deref(), include_system).map(
                |(ser, apps)| {
                    let labels = bridge
                        .as_ref()
                        .and_then(|d| adb::fetch_bridge_app_labels(&d.url, &d.token).ok())
                        .unwrap_or_default();
                    (ser, apps, labels)
                },
            );
            Self::enqueue(&queue, &waker, UiEvent::AppsList { result });
        });
    }

    pub fn fetch_missing_app_icons(&self) {
        let Ok(device) = self.resolve_active() else {
            return;
        };
        let missing: Vec<String> = self
            .apps
            .iter()
            .filter(|a| !self.app_icons.contains_key(&a.package))
            .map(|a| a.package.clone())
            .collect();
        if missing.is_empty() {
            return;
        }
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("bridge-app-icons", move || {
            for pkg in missing {
                if let Ok(png) = adb::fetch_bridge_app_icon_png(&device.url, &device.token, &pkg) {
                    Self::enqueue(
                        &queue,
                        &waker,
                        UiEvent::AppIcon { package: pkg, png },
                    );
                }
            }
        });
    }

    pub fn toggle_apps_show_system(&mut self) {
        self.apps_show_system = !self.apps_show_system;
        self.refresh_apps();
    }

    pub fn pick_apk(&mut self) {
        if self.apps_picking_apk || self.apps_action_busy.is_some() {
            return;
        }
        self.apps_picking_apk = true;
        self.apps_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pick-apk-file", move || {
            let result = adb::pick_apk_file();
            Self::enqueue(&queue, &waker, UiEvent::AppsPickApk { result });
        });
    }

    pub fn install_apk(&mut self) {
        if self.apps_action_busy.is_some() {
            return;
        }
        let path = self.apk_path_edit.text.trim().to_string();
        if path.is_empty() {
            self.apps_error = Some("Enter a path to a local .apk file first.".into());
            return;
        }
        self.apps_action_busy = Some("install".to_string());
        self.apps_error = None;
        let serial = self.active_adb_serial();
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("adb-install-apk", move || {
            let result = adb::install_apk(serial.as_deref(), &path);
            Self::enqueue(&queue, &waker, UiEvent::AppsInstall { result });
        });
    }

    pub fn refresh_usb_devices(&mut self) {
        if self.usb_devices_busy {
            return;
        }
        self.usb_devices_busy = true;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("usb-list-devices", move || {
            let result = adb::list_usb_devices();
            Self::enqueue(&queue, &waker, UiEvent::UsbDevices { result });
        });
    }

    fn spawn_refresh_emulators(&mut self, clear_error: bool) {
        if self.emulators_busy {
            return;
        }
        if clear_error {
            self.emulators_error = None;
        }
        self.emulators_busy = true;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("emulator-list", move || {
            let result = adb::list_emulators();
            Self::enqueue(&queue, &waker, UiEvent::Emulators { result });
        });
    }

    pub fn refresh_emulators(&mut self) {
        self.spawn_refresh_emulators(true);
    }

    pub fn start_emulator(&mut self, avd: String) {
        if self.emulator_busy_avd.is_some() {
            return;
        }
        self.emulator_busy_avd = Some(avd.clone());
        self.emulator_busy_action = Some("start".to_string());
        self.emulators_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("emulator-start", move || {
            let result = adb::start_emulator(&avd);
            Self::enqueue(&queue, &waker, UiEvent::EmulatorStarted { result });
        });
    }

    pub fn stop_emulator(&mut self, avd: String, serial: String) {
        if self.emulator_busy_avd.is_some() {
            return;
        }
        self.emulator_busy_avd = Some(avd);
        self.emulator_busy_action = Some("stop".to_string());
        self.emulators_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("emulator-stop", move || {
            let result = adb::stop_emulator(&serial);
            Self::enqueue(&queue, &waker, UiEvent::EmulatorStopped { result });
        });
    }

    pub fn open_external_url(&mut self, url: &str) {
        let url = url.to_string();
        let _ = Command::new("xdg-open")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    fn spawn_refresh_native_android(&mut self, clear_error: bool) {
        if self.native_android_busy {
            return;
        }
        if clear_error {
            self.native_android_error = None;
        }
        self.native_android_busy = true;
        self.native_android_action = Some("refresh".to_string());
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("native-android-status", move || {
            let result = Ok(adb::native_android_status());
            Self::enqueue(&queue, &waker, UiEvent::NativeAndroid { result });
        });
    }

    pub fn refresh_native_android(&mut self) {
        self.spawn_refresh_native_android(true);
    }

    pub fn start_native_android(&mut self) {
        if self.native_android_busy {
            return;
        }
        self.native_android_busy = true;
        self.native_android_action = Some("start".to_string());
        self.native_android_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("native-android-start", move || {
            let result = adb::start_redroid();
            Self::enqueue(&queue, &waker, UiEvent::NativeAndroidStarted { result });
        });
    }

    pub fn stop_native_android(&mut self) {
        if self.native_android_busy {
            return;
        }
        self.native_android_busy = true;
        self.native_android_action = Some("stop".to_string());
        self.native_android_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("native-android-stop", move || {
            let result = adb::stop_redroid();
            Self::enqueue(&queue, &waker, UiEvent::NativeAndroidStopped { result });
        });
    }

    fn spawn_refresh_vphone(&mut self, clear_error: bool) {
        if self.vphone_refreshing {
            return;
        }
        if clear_error {
            self.vphone_error = None;
        }
        self.vphone_refreshing = true;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("vphone-status", move || {
            let result = Ok(adb::vphone_status());
            Self::enqueue(&queue, &waker, UiEvent::Vphone { result });
        });
    }

    pub fn refresh_vphone(&mut self) {
        self.spawn_refresh_vphone(true);
    }

    pub fn start_vphone_vm(&mut self, name: String) {
        if self.vphone_busy_vm.is_some() {
            return;
        }
        self.vphone_busy_vm = Some(name.clone());
        self.vphone_busy_action = Some("start".to_string());
        self.vphone_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("vphone-start", move || {
            let result = adb::start_vphone_vm(&name);
            Self::enqueue(&queue, &waker, UiEvent::VphoneStarted { result });
        });
    }

    pub fn stop_vphone_vm(&mut self, name: String) {
        if self.vphone_busy_vm.is_some() {
            return;
        }
        self.vphone_busy_vm = Some(name.clone());
        self.vphone_busy_action = Some("stop".to_string());
        self.vphone_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("vphone-stop", move || {
            let result = adb::stop_vphone_vm(&name);
            Self::enqueue(&queue, &waker, UiEvent::VphoneStopped { result });
        });
    }

    pub fn setup_usb_device(&mut self, serial: String) {
        if self.usb_setup_busy {
            return;
        }
        self.usb_setup_busy = true;
        self.usb_setup_serial = Some(serial.clone());
        self.device_error = None;
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("usb-auto-setup", move || {
            let result = adb::setup_usb_device(Some(&serial));
            Self::enqueue(&queue, &waker, UiEvent::UsbSetup { result });
        });
    }

    pub fn setup_usb_phone(&mut self) {
        let serial = self
            .usb_devices
            .iter()
            .find(|d| d.ready())
            .map(|d| d.serial.clone())
            .or_else(|| self.active_adb_serial());
        if let Some(serial) = serial {
            self.setup_usb_device(serial);
        } else {
            self.device_error = Some("No USB phone detected. Connect a phone with USB debugging enabled.".into());
        }
    }

    fn start_inhibit(&mut self) {
        if !self.inhibit_children.is_empty() {
            return;
        }
        let pid = std::process::id();
        // Omarchy/Quickshell idle listens to org.freedesktop.ScreenSaver inhibitors.
        let py = r#"
import signal, sys, gi
gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib
try:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    res = bus.call_sync("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver", "Inhibit", GLib.Variant("(ss)", ("Octodroid", "Octodroid agent is working")), GLib.VariantType.new("(u)"), Gio.DBusCallFlags.NONE, 2000, None)
    cookie = res.unpack()[0]
    loop = GLib.MainLoop()
    def release(*_):
        try:
            bus.call_sync("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver", "UnInhibit", GLib.Variant("(u)", (cookie,)), None, Gio.DBusCallFlags.NONE, 1000, None)
        except Exception:
            pass
        loop.quit()
        return False
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, release)
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGINT, release)
    GLib.io_add_watch(sys.stdin.fileno(), GLib.PRIORITY_DEFAULT, GLib.IOCondition.HUP | GLib.IOCondition.ERR, release)
    loop.run()
except Exception:
    pass
"#;
        if let Ok(child) = Command::new("python3")
            .arg("-c")
            .arg(py)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            self.inhibit_children.push(child);
        }
        // Also block logind idle/sleep while the agent runs; exits automatically if the app dies.
        let script = format!(
            "trap 'exit 0' TERM INT; while kill -0 {pid} 2>/dev/null; do sleep 1; done"
        );
        if let Ok(child) = Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=Octodroid",
                "--why=Octodroid agent is working",
                "--mode=block",
                "sh",
                "-c",
                &script,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            self.inhibit_children.push(child);
        }
    }

    fn stop_inhibit(&mut self) {
        for mut child in self.inhibit_children.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn uninstall_app(&mut self, package: String) {
        if self.apps_action_busy.is_some() {
            return;
        }
        self.apps_action_busy = Some(package.clone());
        self.apps_error = None;
        let serial = self.active_adb_serial();
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("adb-uninstall-app", move || {
            let result = adb::uninstall_app(serial.as_deref(), &package);
            Self::enqueue(&queue, &waker, UiEvent::AppsUninstall { package, result });
        });
    }

    // ---------------------------------------------------------------- preview

    pub fn stop_live_preview(&mut self) {
        if let Some(stop) = self.preview_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        self.preview_loop_device = None;
    }

    pub fn ensure_live_preview(&mut self) {
        let resolved = match self.resolve_active() {
            Ok(device) => device,
            Err(_) => {
                self.stop_live_preview();
                return;
            }
        };
        if self.preview_stop.is_some()
            && self.preview_loop_device.as_deref() == Some(resolved.name.as_str())
        {
            self.preview_fast.store(self.running, Ordering::Relaxed);
            return;
        }
        self.stop_live_preview();
        let preview_stop = Arc::new(AtomicBool::new(false));
        self.preview_stop = Some(preview_stop.clone());
        self.preview_loop_device = Some(resolved.name.clone());
        self.preview_fast.store(self.running, Ordering::Relaxed);

        let p_queue = self.queue.clone();
        let p_waker = self.waker.clone();
        let p_url = resolved.url;
        let p_token = resolved.token;
        let p_name = resolved.name;
        let p_stop = preview_stop;
        let p_fast = self.preview_fast.clone();
        let spawn_result = rune::task::spawn("live-screen", move || {
            let mut tick: u32 = 0;
            loop {
                if p_stop.load(Ordering::Relaxed) {
                    break;
                }
                let fast = p_fast.load(Ordering::Relaxed);
                let mut failed = false;
                // Keep approval polling snappy (every ~330ms while running), while spacing
                // /snapshot requests (~2s during a run) so live preview never contends with
                // the agent for Android's accessibility dumps and takeScreenshot() API.
                if !fast || tick % 6 == 0 {
                    let result = fetch_snapshot_tier2(&p_url, &p_token, false, false, false)
                        .map(|(state, tier, bytes)| preview_data_from(state, tier, &bytes));
                    failed = result.is_err();
                    Self::enqueue(
                        &p_queue,
                        &p_waker,
                        UiEvent::Preview {
                            device: p_name.clone(),
                            result,
                        },
                    );
                }
                if fast {
                    let approval = fetch_pending_approval(&p_url, &p_token);
                    Self::enqueue(&p_queue, &p_waker, UiEvent::Approval { result: approval });
                }
                tick = tick.wrapping_add(1);
                let sleep_slices = if failed {
                    20 // ~2.2s backoff when offline / unreachable
                } else if fast {
                    3 // ~330ms loop tick (approvals every tick, preview every 3rd tick)
                } else {
                    9 // ~990ms gentle live refresh while idle
                };
                for _ in 0..sleep_slices {
                    if p_stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(110));
                }
            }
        });
        if spawn_result.is_err() {
            self.preview_stop = None;
            self.preview_loop_device = None;
        }
    }

    pub fn refresh_preview(&mut self) {
        if self.preview_busy {
            self.preview_pending = true;
            return;
        }
        self.preview_error = None;
        let resolved = match self.resolve_active() {
            Ok(device) => device,
            Err(err) => {
                self.preview_error = Some(err);
                return;
            }
        };
        self.preview_busy = true;
        let device_name = resolved.name.clone();
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("snapshot-preview", move || {
            let result = fetch_snapshot(&resolved.url, &resolved.token, false, false)
                .map(|(state, tier, bytes)| preview_data_from(state, tier, &bytes));
            Self::enqueue(
                &queue,
                &waker,
                UiEvent::Preview {
                    device: device_name,
                    result,
                },
            );
        });
    }

    // ---------------------------------------------------------------- agent run

    pub fn start_run(&mut self) {
        self.start_run_with_context(None);
    }

    pub fn start_goal(&mut self, goal: String, context: Option<String>) {
        if self.running {
            return;
        }
        self.goal.replace_text(goal);
        self.start_run_with_context(context);
    }

    pub fn retry_goal(&mut self, goal: String) {
        self.start_goal(goal, None);
    }

    pub fn resume_goal(&mut self, goal: String, error: Option<String>) {
        let context = match error.filter(|e| !e.trim().is_empty()) {
            Some(err) => format!(
                "Previous attempt stopped with: {}. The phone is currently showing the result of any completed steps. Inspect the current screen first, avoid repeating actions that already succeeded, and continue toward the goal.",
                truncate(&err, 300)
            ),
            None => "The previous attempt was cancelled. Inspect the current phone screen and continue toward the goal without repeating completed actions.".to_string(),
        };
        self.start_goal(goal, Some(context));
    }

    pub fn toggle_history_entry(&mut self, turn: usize, index: usize) {
        if let Some(t) = self.history.get_mut(turn) {
            if let Some(pos) = t.open_entries.iter().position(|&i| i == index) {
                t.open_entries.remove(pos);
            } else {
                t.open_entries.push(index);
            }
        }
    }

    fn archive_current_turn(&mut self) {
        let has_content = !self.run_goal.trim().is_empty() || !self.timeline.is_empty();
        if !has_content {
            return;
        }
        let error = self.agent_error.clone().or_else(|| {
            self.timeline.iter().rev().find_map(|e| match e.kind {
                EntryKind::Error => Some(e.body.clone()),
                _ => None,
            })
        });
        let device = self
            .active_device_name()
            .unwrap_or_else(|| "Octodroid Agent".to_string());
        let model = self.config.llm.model.trim().to_string();
        self.history.push(HistoryTurn {
            goal: self.run_goal.clone(),
            timeline: self.timeline.clone(),
            open_entries: self.open_entries.clone(),
            status: self.status,
            error,
            device,
            model,
            steps: self.metrics.steps,
            actions: self.metrics.actions,
            elapsed_ms: self.metrics.elapsed_ms,
        });
        if self.history.len() > 30 {
            let excess = self.history.len() - 30;
            self.history.drain(0..excess);
        }
    }

    pub fn start_run_with_context(&mut self, context: Option<String>) {
        if self.running {
            return;
        }
        self.agent_error = None;
        let goal = self.goal.text.trim().to_string();
        if goal.is_empty() {
            self.agent_error = Some("Describe what you want the phone to do first.".into());
            return;
        }
        let llm_cfg = match LlmConfig::from_settings(&self.config.llm) {
            Ok(cfg) => cfg,
            Err(err) => {
                self.agent_error = Some(format!("Model settings: {err}. Open Settings to fix them."));
                return;
            }
        };
        let device = match self.resolve_active() {
            Ok(device) => device,
            Err(err) => {
                self.agent_error = Some(format!(
                    "No paired device: {err}. Add one on the Devices page."
                ));
                return;
            }
        };

        let mut enabled = self.config.enabled_skills.clone();
        if self.config.confirm_actions && !enabled.iter().any(|s| s == "safe-automation") {
            enabled.push("safe-automation".to_string());
        }
        let pkg_hint = self
            .preview
            .as_ref()
            .map(|p| p.package.as_str())
            .unwrap_or("");
        let exp_store =
            crate::core::experience::ExperienceStore::load_from(&crate::core::experience::store_path());
        let exp_hints = exp_store.format_hints_for_prompt(pkg_hint, &goal, 5);
        let mut installed_apps_lines: Vec<String> = self
            .apps
            .iter()
            .filter(|a| !a.is_system || !a.label.is_empty())
            .take(60)
            .map(|a| {
                if a.label.is_empty() {
                    format!("- {}", a.package)
                } else {
                    format!("- {} ({})", a.label, a.package)
                }
            })
            .collect();
        if installed_apps_lines.is_empty() {
            if let Ok(labels) = adb::fetch_bridge_app_labels(&device.url, &device.token) {
                let mut pairs: Vec<(String, String)> = labels.into_iter().collect();
                pairs.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
                installed_apps_lines = pairs
                    .into_iter()
                    .take(60)
                    .map(|(pkg, name)| format!("- {name} ({pkg})"))
                    .collect();
            }
        }
        let installed_apps_block = installed_apps_lines.join("\n");
        let system_prompt = skills::system_prompt_for_task(
            &enabled,
            &self.config.custom_instructions,
            &goal,
            pkg_hint,
            &exp_hints,
            &installed_apps_block,
        );
        let mut options = RunOptions::default();
        options.system_prompt = system_prompt;
        options.max_steps = if self.config.llm.max_steps == 0 {
            llm::DEFAULT_MAX_STEPS
        } else {
            self.config.llm.max_steps
        };
        options.vision = self.config.llm.vision;
        options.fast_ocr = self.config.llm.fast_ocr;
        options.temperature = self.config.llm.temperature;
        options.batch = false;
        options.context = context;

        let model_name = if self.config.llm.model.trim().is_empty() {
            llm_cfg.model.clone()
        } else {
            self.config.llm.model.trim().to_string()
        };

        self.archive_current_turn();
        self.run_goal = goal.clone();
        self.goal.replace_text("");
        self.timeline.clear();
        self.open_entries.clear();
        self.live_thought.clear();
        self.live_code.clear();
        self.current_phase.clear();
        self.metrics = Metrics::default();
        self.last_summary = None;
        self.agent_error = None;
        self.pending_approval = None;
        self.approval_busy = false;
        self.approval_error = None;
        self.running = true;
        self.stopping = false;
        self.status = RunStatus::Running;
        self.run_started = Some(Instant::now());
        self.start_inhibit();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.preview_fast.store(true, Ordering::Relaxed);
        self.ensure_live_preview();

        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let backend_url = device.url.clone();
        let backend_token = device.token.clone();
        let model = model_name.clone();
        let spawn_result = rune::task::spawn("agent-run", move || {
            let mut backend = LiveBackend::new(backend_url, backend_token);
            let mut client = OpenAiLlm::new(llm_cfg);
            let mut emit = |event: AgentEvent| {
                Self::enqueue(&queue, &waker, UiEvent::Agent(event));
            };
            let _summary = llm::run_agent(
                &goal,
                &mut backend,
                &mut client,
                &model,
                &options,
                cancel,
                &mut emit,
            );
        });
        if let Err(err) = spawn_result {
            self.running = false;
            self.status = RunStatus::Failed;
            self.cancel = None;
            self.pending_approval = None;
            self.approval_busy = false;
            self.stop_inhibit();
            self.preview_fast.store(false, Ordering::Relaxed);
            self.agent_error = Some(format!("Could not start the agent task: {err}"));
        }
    }

    pub fn stop_run(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
            self.stopping = true;
        }
    }

    pub fn clear_timeline(&mut self) {
        if self.running {
            return;
        }
        self.history.clear();
        self.run_goal.clear();
        self.timeline.clear();
        self.open_entries.clear();
        self.metrics = Metrics::default();
        self.last_summary = None;
        self.status = RunStatus::Idle;
        self.agent_error = None;
        self.pending_approval = None;
        self.approval_busy = false;
        self.approval_error = None;
        self.live_thought.clear();
        self.live_code.clear();
        self.current_phase.clear();
    }

    pub fn decide_approval(&mut self, approve: bool) {
        let Some(pending) = self.pending_approval.clone() else {
            return;
        };
        if self.approval_busy {
            return;
        }
        let device = match self.resolve_active() {
            Ok(device) => device,
            Err(err) => {
                self.approval_error = Some(err);
                return;
            }
        };
        self.approval_busy = true;
        self.approval_error = None;
        let id = pending.id.clone();
        let queue = self.queue.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("approval-decision", move || {
            let result = send_approval_decision(&device.url, &device.token, &id, approve);
            Self::enqueue(
                &queue,
                &waker,
                UiEvent::ApprovalDecision {
                    id,
                    approve,
                    result,
                },
            );
        });
    }

    pub fn toggle_entry(&mut self, index: usize) {
        if let Some(pos) = self.open_entries.iter().position(|&i| i == index) {
            self.open_entries.remove(pos);
        } else {
            self.open_entries.push(index);
        }
    }

    // ---------------------------------------------------------------- events

    pub fn apply_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::Approval { result } => match result {
                Ok(Some(info)) => {
                    let same = self
                        .pending_approval
                        .as_ref()
                        .map(|p| p.id == info.id)
                        .unwrap_or(false);
                    if !same {
                        self.pending_approval = Some(info);
                        self.approval_busy = false;
                        self.approval_error = None;
                    }
                }
                Ok(None) => {
                    if !self.approval_busy {
                        self.pending_approval = None;
                        self.approval_error = None;
                    }
                }
                Err(_) => {}
            },
            UiEvent::ApprovalDecision {
                id,
                approve,
                result,
            } => {
                self.approval_busy = false;
                match result {
                    Ok(()) => {
                        if self
                            .pending_approval
                            .as_ref()
                            .map(|p| p.id == id)
                            .unwrap_or(false)
                        {
                            self.pending_approval = None;
                        }
                        self.approval_error = None;
                        if approve {
                            self.toast("Action approved", "Octodroid is continuing on your phone.");
                        } else {
                            self.toast("Action rejected", "The action was blocked on your phone.");
                        }
                    }
                    Err(err) => {
                        self.approval_error = Some(err);
                    }
                }
            }
            UiEvent::Preview { device, result } => {
                self.preview_busy = false;
                if self.active_device_name().as_deref() != Some(device.as_str())
                    && !self.bridge.devices.is_empty()
                {
                    return;
                }
                match result {
                    Ok(mut data) => {
                        if data.pixels.is_none()
                            && self.preview_device.as_deref() == Some(device.as_str())
                        {
                            if let Some(prev) = &self.preview {
                                data.pixels = prev.pixels.clone();
                            }
                        }
                        self.preview = Some(data);
                        self.preview_device = Some(device);
                        self.preview_error = None;
                    }
                    Err(err) => {
                        self.preview_error = Some(err);
                    }
                }
                if self.preview_pending {
                    self.preview_pending = false;
                    self.refresh_preview();
                }
            }
            UiEvent::Health { device, result } => {
                self.health_busy = false;
                match result {
                    Ok(value) => {
                        let info = HealthInfo {
                            device: device.clone(),
                            ok: value.get("ok").and_then(Value::as_bool).unwrap_or(true),
                            service: value
                                .get("service")
                                .and_then(Value::as_str)
                                .unwrap_or("octodroid-bridge")
                                .to_string(),
                            mode: value
                                .get("mode")
                                .and_then(Value::as_str)
                                .unwrap_or("accessibility")
                                .to_string(),
                            paused: value.get("paused").and_then(Value::as_bool).unwrap_or(false),
                            needs_human: value
                                .get("needsHuman")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            paused_reason: value
                                .get("pausedReason")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        };
                        self.health = Some(HealthState::Ok(info));
                    }
                    Err(message) => {
                        self.health = Some(HealthState::Err { device, message });
                    }
                }
            }
            UiEvent::AppsList { result } => {
                self.apps_busy = false;
                self.apps_loaded = true;
                match result {
                    Ok((serial, mut apps, labels)) => {
                        for app in &mut apps {
                            if let Some(name) = labels.get(&app.package) {
                                app.label = name.clone();
                            }
                        }
                        apps.sort_by(|a, b| {
                            let ka = if a.label.is_empty() { &a.package } else { &a.label };
                            let kb = if b.label.is_empty() { &b.package } else { &b.label };
                            ka.to_lowercase().cmp(&kb.to_lowercase())
                        });
                        self.apps_device = Some(serial);
                        self.apps = apps;
                        self.apps_error = None;
                        self.fetch_missing_app_icons();
                    }
                    Err(err) => {
                        self.apps_error = Some(err);
                    }
                }
            }
            UiEvent::AppIcon { package, png } => {
                if let Some((w, h, rgba)) = rune::image::png_rgba_bytes(&png) {
                    self.app_icons.insert(package, Pixels::from_rgba(w, h, rgba));
                }
            }
            UiEvent::AppsPickApk { result } => {
                self.apps_picking_apk = false;
                match result {
                    Ok(Some(path)) => {
                        self.apk_path_edit.replace_text(path);
                        self.apps_error = None;
                    }
                    Ok(None) => {}
                    Err(err) => {
                        self.apps_error = Some(err);
                    }
                }
            }
            UiEvent::AppsInstall { result } => {
                self.apps_action_busy = None;
                match result {
                    Ok(msg) => {
                        self.apk_path_edit.replace_text("");
                        self.apps_error = None;
                        self.toast("APK installed", msg);
                        self.refresh_apps();
                    }
                    Err(err) => {
                        self.apps_error = Some(err);
                    }
                }
            }
            UiEvent::AppsUninstall { package, result } => {
                self.apps_action_busy = None;
                match result {
                    Ok(msg) => {
                        self.apps.retain(|a| a.package != package);
                        self.apps_error = None;
                        self.toast("App uninstalled", msg);
                    }
                    Err(err) => {
                        self.apps_error = Some(err);
                    }
                }
            }
            UiEvent::UsbDevices { result } => {
                self.usb_devices_busy = false;
                match result {
                    Ok(devices) => self.usb_devices = devices,
                    Err(err) => {
                        self.usb_devices_busy = false;
                        self.device_error = Some(format!("ADB device list failed: {err}"));
                    }
                }
            }
            UiEvent::Emulators { result } => {
                self.emulators_busy = false;
                self.emulators_loaded = true;
                match result {
                    Ok(emulators) => {
                        self.emulators = emulators;
                    }
                    Err(err) => {
                        self.emulators_error = Some(err);
                    }
                }
            }
            UiEvent::EmulatorStarted { result } => {
                self.emulator_busy_avd = None;
                self.emulator_busy_action = None;
                match result {
                    Ok(outcome) => {
                        self.emulators_error = None;
                        if outcome.booted {
                            self.toast(
                                "Emulator started",
                                format!(
                                    "{} is running on {}. Use Setup Octodroid under Connected devices to pair it.",
                                    outcome.avd, outcome.serial
                                ),
                            );
                        } else {
                            self.toast(
                                "Emulator booting",
                                format!(
                                    "{} appeared as {} but is still booting. Refresh in a moment.",
                                    outcome.avd, outcome.serial
                                ),
                            );
                        }
                    }
                    Err(err) => {
                        self.emulators_error = Some(err);
                    }
                }
                self.spawn_refresh_emulators(false);
                self.refresh_usb_devices();
            }
            UiEvent::EmulatorStopped { result } => {
                self.emulator_busy_avd = None;
                self.emulator_busy_action = None;
                match result {
                    Ok(message) => {
                        self.emulators_error = None;
                        self.toast("Emulator stopped", message);
                        self.test_active_health();
                    }
                    Err(err) => {
                        self.emulators_error = Some(err);
                    }
                }
                self.spawn_refresh_emulators(false);
                self.refresh_usb_devices();
            }
            UiEvent::NativeAndroid { result } => {
                self.native_android_busy = false;
                self.native_android_action = None;
                match result {
                    Ok(status) => {
                        self.native_android = Some(status);
                    }
                    Err(err) => {
                        self.native_android_error = Some(err);
                    }
                }
            }
            UiEvent::NativeAndroidStarted { result } => {
                self.native_android_busy = false;
                self.native_android_action = None;
                match result {
                    Ok(outcome) => {
                        self.native_android_error = None;
                        if outcome.booted {
                            self.toast(
                                "Native Android ready",
                                format!(
                                    "Redroid is running at {}. Use Setup Octodroid to pair it.",
                                    outcome.serial
                                ),
                            );
                        } else {
                            self.toast(
                                "Native Android booting",
                                format!(
                                    "Redroid appeared at {} but is still booting. Refresh in a moment.",
                                    outcome.serial
                                ),
                            );
                        }
                    }
                    Err(err) => {
                        self.native_android_error = Some(err);
                    }
                }
                self.spawn_refresh_native_android(false);
                self.refresh_usb_devices();
                self.refresh_emulators();
            }
            UiEvent::NativeAndroidStopped { result } => {
                self.native_android_busy = false;
                self.native_android_action = None;
                match result {
                    Ok(message) => {
                        self.native_android_error = None;
                        self.toast("Native Android stopped", message);
                        self.test_active_health();
                    }
                    Err(err) => {
                        self.native_android_error = Some(err);
                    }
                }
                self.spawn_refresh_native_android(false);
                self.refresh_usb_devices();
            }
            UiEvent::Vphone { result } => {
                self.vphone_refreshing = false;
                match result {
                    Ok(status) => {
                        self.vphone_status = Some(status);
                    }
                    Err(err) => {
                        self.vphone_error = Some(err);
                    }
                }
            }
            UiEvent::VphoneStarted { result } => {
                self.vphone_busy_vm = None;
                self.vphone_busy_action = None;
                match result {
                    Ok(message) => {
                        self.vphone_error = None;
                        self.toast("Virtual iPhone starting", message);
                    }
                    Err(err) => {
                        self.vphone_error = Some(err);
                    }
                }
                self.spawn_refresh_vphone(false);
            }
            UiEvent::VphoneStopped { result } => {
                self.vphone_busy_vm = None;
                self.vphone_busy_action = None;
                match result {
                    Ok(message) => {
                        self.vphone_error = None;
                        self.toast("Virtual iPhone stopped", message);
                    }
                    Err(err) => {
                        self.vphone_error = Some(err);
                    }
                }
                self.spawn_refresh_vphone(false);
            }
            UiEvent::UsbSetup { result } => {
                self.usb_setup_busy = false;
                self.usb_setup_serial = None;
                match result {
                    Ok(outcome) => {
                        let existing_name = self
                            .bridge
                            .devices
                            .iter()
                            .find(|(_, p)| p.adb_serial.as_deref() == Some(outcome.serial.as_str()))
                            .map(|(name, _)| name.clone());
                        let display = outcome.model.trim().to_string();
                        let mut name = existing_name.unwrap_or_else(|| {
                            if display.is_empty() {
                                outcome.serial.clone()
                            } else {
                                display.clone()
                            }
                        });
                        if !self.bridge.devices.contains_key(&name) {
                            let mut unique = name.clone();
                            let mut n = 2;
                            while self.bridge.devices.contains_key(&unique) {
                                unique = format!("{name} ({n})");
                                n += 1;
                            }
                            name = unique;
                        }
                        self.bridge.devices.insert(
                            name.clone(),
                            DeviceProfile {
                                url: outcome.url.clone(),
                                token: outcome.token.clone(),
                                adb_serial: Some(outcome.serial.clone()),
                            },
                        );
                        self.bridge.default = Some(name.clone());
                        self.config.active_device = Some(name.clone());
                        self.device_error = None;
                        if let Err(err) = self.persist_devices() {
                            self.device_error = Some(err);
                        } else {
                            self.toast(
                                "Phone ready",
                                format!(
                                    "{} installed, permissions granted, Accessibility enabled, and bridge started at {}.",
                                    if outcome.installed { "Octodroid reinstalled" } else { "Octodroid ready" },
                                    outcome.url
                                ),
                            );
                        }
                        self.health = None;
                        self.preview = None;
                        self.preview_device = None;
                        self.test_active_health();
                        self.ensure_live_preview();
                        self.refresh_preview();
                        self.refresh_usb_devices();
                    }
                    Err(err) => {
                        self.device_error = Some(format!("USB setup failed: {err}"));
                        self.refresh_usb_devices();
                    }
                }
            }
            UiEvent::Agent(event) => self.apply_agent_event(event),
        }
    }

    fn apply_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Started { goal, model } => {
                self.agent_error = None;
                self.timeline.push(TimelineEntry::info(
                    format!("Started · {model}"),
                    truncate(&goal, 180),
                ));
            }
            AgentEvent::Step { step } => {
                self.live_thought.clear();
                self.live_code.clear();
                self.open_entries.clear();
                self.metrics.steps = self.metrics.steps.max(step);
            }
            AgentEvent::Phase { phase } => {
                self.current_phase = phase;
            }
            AgentEvent::ThoughtDelta { text } => {
                self.live_thought.push_str(&text);
            }
            AgentEvent::CodeDelta { text } => {
                self.live_code.push_str(&text);
            }
            AgentEvent::Thought { text } => {
                self.live_thought.clear();
                if !text.trim().is_empty() {
                    self.timeline.push(TimelineEntry {
                        kind: EntryKind::Thought,
                        title: "Thought".to_string(),
                        body: text,
                        detail: String::new(),
                        ok: None,
                    });
                }
            }
            AgentEvent::CodeResult {
                step,
                code,
                ok,
                error,
                failed_statement,
                logs,
                actions,
                observations: _,
                exec_ms,
                streamed,
                completed,
            } => {
                self.live_code.clear();
                self.live_thought.clear();
                let detail = format_code_detail(&actions, &logs, error.as_deref(), failed_statement.as_deref());
                let mut title = format!("Step {step} · Actions");
                if streamed {
                    title.push_str(" · streamed");
                }
                title.push_str(&format!(" · {}", format_duration_ms(exec_ms)));
                let body = if code.trim().is_empty() {
                    "(no code returned)".to_string()
                } else {
                    code.clone()
                };
                self.timeline.push(TimelineEntry {
                    kind: EntryKind::Code,
                    title,
                    body,
                    detail,
                    ok: Some(ok),
                });
                self.open_entries.clear();
                self.open_entries.push(self.timeline.len().saturating_sub(1));
                self.refresh_preview();
                if let Some((success, message)) = completed {
                    if success {
                        self.status = RunStatus::Completed;
                    } else {
                        self.status = RunStatus::Failed;
                    }
                    let _ = message;
                }
            }
            AgentEvent::Observation { text } => {
                if !text.trim().is_empty() {
                    self.timeline.push(TimelineEntry {
                        kind: EntryKind::Observation,
                        title: "Screen observation".to_string(),
                        body: truncate(&text, 2600),
                        detail: String::new(),
                        ok: None,
                    });
                }
                self.refresh_preview();
            }
            AgentEvent::Timing { sample, summary } => {
                self.apply_timing(&sample, &summary);
                self.refresh_preview();
            }
            AgentEvent::Complete { success, message } => {
                self.status = if success {
                    RunStatus::Completed
                } else {
                    RunStatus::Failed
                };
                self.timeline.push(TimelineEntry {
                    kind: EntryKind::Complete,
                    title: if success {
                        "Task complete".to_string()
                    } else {
                        "Task failed".to_string()
                    },
                    body: if message.trim().is_empty() {
                        if success {
                            "The model reported success.".to_string()
                        } else {
                            "The model reported failure.".to_string()
                        }
                    } else {
                        message
                    },
                    detail: String::new(),
                    ok: Some(success),
                });
            }
            AgentEvent::Error { message } => {
                self.status = RunStatus::Failed;
                self.timeline.push(TimelineEntry {
                    kind: EntryKind::Error,
                    title: "Error".to_string(),
                    body: message,
                    detail: String::new(),
                    ok: Some(false),
                });
            }
            AgentEvent::Cancelled => {
                self.status = RunStatus::Cancelled;
                self.timeline.push(TimelineEntry {
                    kind: EntryKind::Cancelled,
                    title: "Cancelled".to_string(),
                    body: "Run cancelled by the user.".to_string(),
                    detail: String::new(),
                    ok: Some(false),
                });
            }
            AgentEvent::Finished { summary } => {
                self.running = false;
                self.stopping = false;
                self.cancel = None;
                self.preview_fast.store(false, Ordering::Relaxed);
                self.pending_approval = None;
                self.approval_busy = false;
                self.approval_error = None;
                self.stop_inhibit();
                self.current_phase.clear();
                self.live_thought.clear();
                self.live_code.clear();
                self.metrics.steps = summary.steps;
                self.metrics.actions = summary.actions;
                self.metrics.elapsed_ms = summary.wall_ms;
                self.metrics.ttft_ms = summary.timing.summary.time_to_first_token_ms;
                self.metrics.tokens_per_sec = summary.timing.summary.tokens_per_sec;
                self.metrics.tokens_in = summary.usage.prompt_tokens;
                self.metrics.tokens_out = summary.usage.completion_tokens;
                match summary.status.as_str() {
                    "completed" => {
                        self.status = if summary.success == Some(false) {
                            RunStatus::Failed
                        } else {
                            RunStatus::Completed
                        };
                    }
                    "cancelled" => self.status = RunStatus::Cancelled,
                    _ => self.status = RunStatus::Failed,
                }
                let _ = crate::core::timing::save_run_json(&self.run_goal, &summary);
                self.last_summary = Some(summary);
                self.run_started = None;
                self.refresh_preview();
            }
        }
    }

    fn apply_timing(
        &mut self,
        sample: &crate::core::timing::StepTiming,
        summary: &TimingSummary,
    ) {
        self.metrics.step_ttft_ms = sample.ttft_ms;
        self.metrics.step_llm_ms = sample.llm_ms;
        self.metrics.step_total_ms = sample.total_ms;
        self.metrics.steps = summary.steps as u32;
        self.metrics.ttft_ms = if summary.time_to_first_token_ms > 0.0 {
            summary.time_to_first_token_ms
        } else {
            sample.ttft_ms as f64
        };
        self.metrics.tokens_per_sec = summary.tokens_per_sec;
        self.metrics.tokens_in = summary.tokens_in.sum;
        self.metrics.tokens_out = summary.tokens_out.sum;
        self.metrics.actions = self.metrics.actions.saturating_add(sample.actions);
        if let Some(started) = self.run_started {
            self.metrics.elapsed_ms = started.elapsed().as_millis() as u64;
        }
    }

    // ---------------------------------------------------------------- demo scenes

    pub fn load_demo(&mut self) {
        self.page = Page::Agent;
        self.history.clear();
        self.pending_approval = None;
        self.approval_busy = false;
        self.approval_error = None;
        self.bridge.devices.insert(
            "Pixel 9 Pro".to_string(),
            DeviceProfile {
                url: "http://127.0.0.1:8765".to_string(),
                token: "a1b2c3d4e5f6".to_string(),
                adb_serial: Some("38211FDJG001234".to_string()),
            },
        );
        self.bridge.default = Some("Pixel 9 Pro".to_string());
        self.config.active_device = Some("Pixel 9 Pro".to_string());
        self.status = RunStatus::Completed;
        self.running = false;
        self.metrics = Metrics {
            steps: 3,
            actions: 5,
            ttft_ms: 412.0,
            tokens_per_sec: 54.8,
            tokens_in: 3420,
            tokens_out: 386,
            elapsed_ms: 18_400,
            step_ttft_ms: 388,
            step_llm_ms: 2210,
            step_total_ms: 3100,
        };
        self.run_goal = "Open Settings and turn on Battery Saver".to_string();
        self.goal.replace_text("");
        self.timeline = vec![
            TimelineEntry::info("Started · gpt-4o-mini", ""),
            TimelineEntry {
                kind: EntryKind::Observation,
                title: "Screen observation".to_string(),
                body: "Screen: package=com.android.launcher3 nodes=14 size=1080x2400\n[2] TextView \"12:30\"\n[4] TextView \"Wed, Dec 21\"\n[7] ImageView \"Settings\" [click]\n[9] ImageView \"Chrome\" [click]\n[11] ImageView \"Messages\" [click]".to_string(),
                detail: String::new(),
                ok: None,
            },
            TimelineEntry {
                kind: EntryKind::Thought,
                title: "Thought".to_string(),
                body: "Settings is visible on the home screen. I'll open the app, scroll to Battery, and enable Battery Saver.".to_string(),
                detail: String::new(),
                ok: None,
            },
            TimelineEntry {
                kind: EntryKind::Code,
                title: "Step 1 · Actions · 1.8s".to_string(),
                body: "{\n  \"actions\": [\n    { \"action\": \"open_app\", \"target\": \"Settings\" },\n    { \"action\": \"wait_for_text\", \"target\": \"Settings\" }\n  ]\n}".to_string(),
                detail: "ok    launch Settings → ok\nok    wait_for_text Settings → ok\nlog: opened settings".to_string(),
                ok: Some(true),
            },
            TimelineEntry {
                kind: EntryKind::Thought,
                title: "Thought".to_string(),
                body: "The Settings list is open. Battery is below the fold, so I'll scroll down and look for it.".to_string(),
                detail: String::new(),
                ok: None,
            },
            TimelineEntry {
                kind: EntryKind::Code,
                title: "Step 2 · Actions · 1.4s".to_string(),
                body: "{\n  \"actions\": [\n    { \"action\": \"scroll_to\", \"target\": \"Battery\" },\n    { \"action\": \"click\", \"target\": \"Battery\" }\n  ]\n}".to_string(),
                detail: "ok    scroll_to Battery → ok\nok    click Battery → ok".to_string(),
                ok: Some(true),
            },
            TimelineEntry {
                kind: EntryKind::Complete,
                title: "Task complete".to_string(),
                body: "Battery Saver is now enabled on the phone.".to_string(),
                detail: String::new(),
                ok: Some(true),
            },
        ];
        self.open_entries = vec![3];
        self.preview = Some(PreviewData {
            pixels: Some(demo_phone_pixels()),
            screen_text: "Screen: package=com.android.settings nodes=22 size=1080x2400\n[1] TextView \"Settings\"\n[4] TextView \"Battery\" [click]\n[6] TextView \"Battery Saver\" [click]\n[8] Switch \"Battery Saver\" [unchecked,click]\n[11] TextView \"Storage\" [click]\n[13] TextView \"Display\" [click]".to_string(),
            package: "com.android.settings".to_string(),
            nodes: 22,
            width: 360,
            height: 720,
            tier: 1,
        });
        self.health = Some(HealthState::Ok(HealthInfo {
            device: self
                .active_device_name()
                .unwrap_or_else(|| "Pixel 9 Pro".to_string()),
            ok: true,
            service: "octodroid-bridge".to_string(),
            mode: "accessibility".to_string(),
            paused: false,
            needs_human: false,
            paused_reason: String::new(),
        }));
    }

    pub fn load_demo_devices(&mut self) {
        self.page = Page::Devices;
        self.bridge.devices.clear();
        self.bridge.devices.insert(
            "Pixel 9 Pro".to_string(),
            DeviceProfile {
                url: "http://127.0.0.1:8765".to_string(),
                token: "a1b2c3d4e5f6".to_string(),
                adb_serial: Some("38211FDJG001234".to_string()),
            },
        );
        self.bridge.devices.insert(
            "Pixel Tablet".to_string(),
            DeviceProfile {
                url: "http://127.0.0.1:8766".to_string(),
                token: "9f8e7d6c5b4a".to_string(),
                adb_serial: None,
            },
        );
        self.bridge.default = Some("Pixel 9 Pro".to_string());
        self.config.active_device = Some("Pixel 9 Pro".to_string());
        self.emulators = vec![
            adb::EmulatorAvd {
                name: "Pixel_9_API_35".to_string(),
                running_serial: Some("emulator-5554".to_string()),
            },
            adb::EmulatorAvd {
                name: "octo_small".to_string(),
                running_serial: None,
            },
        ];
        self.emulators_loaded = true;
        self.emulators_error = None;
        self.native_android = Some(adb::NativeAndroidStatus {
            available: true,
            runtime: "docker".to_string(),
            state: "running".to_string(),
            serial: Some("127.0.0.1:5555".to_string()),
            image: adb::REDROID_IMAGE.to_string(),
            detail: None,
        });
        self.vphone_status = Some(adb::VphoneStatus {
            available: true,
            binary: "/home/me/vphone-linux/vphone".to_string(),
            vms: vec![
                adb::VphoneVm {
                    name: "iphone16pro".to_string(),
                    running: true,
                    pid: Some(4211),
                    cid: Some("3".to_string()),
                },
                adb::VphoneVm {
                    name: "iphone-duo".to_string(),
                    running: false,
                    pid: None,
                    cid: Some("5".to_string()),
                },
            ],
            detail: None,
        });
        self.health = Some(HealthState::Ok(HealthInfo {
            device: "Pixel 9 Pro".to_string(),
            ok: true,
            service: "octodroid-bridge".to_string(),
            mode: "accessibility".to_string(),
            paused: false,
            needs_human: false,
            paused_reason: String::new(),
        }));
    }
}

fn preview_data_from(state: crate::core::ui::ScreenState, tier: u64, bytes: &[u8]) -> PreviewData {
    let screen_text = screen::format_compact_screen(&state);
    let (pixels, img_w, img_h) = if bytes.is_empty() {
        (None, state.screen_width, state.screen_height)
    } else {
        match decode_phone_image(bytes) {
            Some((w, h, rgba)) => (Some(Pixels::from_rgba(w, h, rgba)), w, h),
            None => (None, state.screen_width, state.screen_height),
        }
    };
    PreviewData {
        pixels,
        screen_text,
        package: state.package_name.clone(),
        nodes: state.nodes.len(),
        width: if img_w == 0 { state.screen_width } else { img_w },
        height: if img_h == 0 { state.screen_height } else { img_h },
        tier,
    }
}

/// Decode the phone bridge screenshot into straight RGBA. The Android bridge sends compact
/// JPEG frames, while a few older builds return PNG; handle both without a heavyweight image stack.
fn decode_phone_image(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut decoder = jpeg_decoder::Decoder::new(bytes);
        let data = decoder.decode().ok()?;
        let info = decoder.info()?;
        let (w, h) = (info.width as u32, info.height as u32);
        let mut rgba = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(4));
        match info.pixel_format {
            jpeg_decoder::PixelFormat::RGB24 => {
                rgba.reserve((w as usize) * (h as usize) * 4);
                for px in data.chunks_exact(3) {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            jpeg_decoder::PixelFormat::L8 => {
                for &l in &data {
                    rgba.extend_from_slice(&[l, l, l, 255]);
                }
            }
            jpeg_decoder::PixelFormat::CMYK32 => {
                for px in data.chunks_exact(4) {
                    let c = px[0] as f32 / 255.0;
                    let m = px[1] as f32 / 255.0;
                    let y = px[2] as f32 / 255.0;
                    let k = px[3] as f32 / 255.0;
                    let r = (255.0 * (1.0 - c) * (1.0 - k)).round() as u8;
                    let g = (255.0 * (1.0 - m) * (1.0 - k)).round() as u8;
                    let b = (255.0 * (1.0 - y) * (1.0 - k)).round() as u8;
                    rgba.extend_from_slice(&[r, g, b, 255]);
                }
            }
            _ => return None,
        }
        if rgba.len() != (w as usize) * (h as usize) * 4 {
            return None;
        }
        Some((w, h, rgba))
    } else {
        rune::image::png_rgba_bytes(bytes)
    }
}

fn demo_phone_pixels() -> Pixels {
    let (w, h) = (360u32, 720u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let mut set = |x: u32, y: u32, r: u8, g: u8, b: u8| {
        if x < w && y < h {
            let i = ((y * w + x) * 4) as usize;
            rgba[i] = r;
            rgba[i + 1] = g;
            rgba[i + 2] = b;
            rgba[i + 3] = 255;
        }
    };
    for y in 0..h {
        let t = y as f32 / h as f32;
        let r = (18.0 + 34.0 * t) as u8;
        let g = (22.0 + 22.0 * t) as u8;
        let b = (34.0 + 58.0 * t) as u8;
        for x in 0..w {
            set(x, y, r, g, b);
        }
    }
    // A soft phone UI mock: status bar, title, cards, and a highlighted switch row.
    for y in 0..26 {
        for x in 0..w {
            set(x, y, 12, 16, 24);
        }
    }
    for y in 56..84 {
        for x in 24..150 {
            set(x, y, 238, 240, 246);
        }
    }
    for y in 104..174 {
        for x in 24..336 {
            set(x, y, 36, 44, 64);
        }
    }
    for y in 190..260 {
        for x in 24..336 {
            set(x, y, 36, 44, 64);
        }
    }
    for y in 276..346 {
        for x in 24..336 {
            set(x, y, 52, 92, 150);
        }
    }
    for y in 312..326 {
        for x in 278..326 {
            set(x, y, 90, 210, 160);
        }
    }
    for y in 322..332 {
        for x in 304..328 {
            set(x, y, 238, 244, 250);
        }
    }
    for y in 64..70 {
        for x in 24..220 {
            set(x, y, 138, 146, 166);
        }
    }
    for y in 122..132 {
        for x in 42..150 {
            set(x, y, 228, 232, 242);
        }
    }
    for y in 146..154 {
        for x in 42..220 {
            set(x, y, 142, 152, 176);
        }
    }
    Pixels::from_rgba(w, h, rgba)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn one_line(s: &str, max: usize) -> String {
    let cleaned = s.replace(['\n', '\r', '\t'], " ");
    truncate(cleaned.trim(), max)
}

fn json_display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn action_summary(record: &ActionRecord) -> String {
    let kind = record
        .action
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or(&record.tool);
    let mut parts: Vec<String> = Vec::new();
    if let Some(selector) = record.action.get("selector") {
        if let Some(text) = selector.get("text").and_then(Value::as_str) {
            parts.push(format!("\"{}\"", truncate(text, 42)));
        } else if let Some(id) = selector.get("id").and_then(Value::as_str) {
            parts.push(format!("#{id}"));
        } else if let Some(res) = selector.get("resourceId").and_then(Value::as_str) {
            parts.push(format!("#{res}"));
        } else if let Some(index) = selector.get("index").and_then(Value::as_u64) {
            parts.push(format!("#{index}"));
        } else if let Some(s) = selector.as_str() {
            parts.push(truncate(s, 42));
        } else {
            parts.push(truncate(&selector.to_string(), 42));
        }
    }
    if let Some(text) = record.action.get("text").and_then(Value::as_str) {
        parts.push(format!("\"{}\"", truncate(text, 36)));
    }
    if let (Some(x), Some(y)) = (
        record.action.get("x").and_then(Value::as_f64),
        record.action.get("y").and_then(Value::as_f64),
    ) {
        parts.push(format!("({x:.0}, {y:.0})"));
    }
    if let Some(dir) = record.action.get("direction").and_then(Value::as_str) {
        parts.push(dir.to_string());
    }
    if !record.step.is_empty() && record.step != "…" && kind != "wait_for" && kind != "wait_gone" {
        // The step selector usually mirrors the selector above; keep it only when distinct.
        let already = parts.iter().any(|p| p.contains(&record.step));
        if !already && record.step.chars().count() <= 28 {
            parts.push(record.step.clone());
        }
    }
    if parts.is_empty() {
        kind.to_string()
    } else {
        format!("{kind} {}", parts.join(" "))
    }
}

fn format_code_detail(
    actions: &[ActionRecord],
    logs: &[Value],
    error: Option<&str>,
    failed_statement: Option<&str>,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    for record in actions {
        let ok = record
            .result
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let code = record
            .result
            .get("code")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(if ok { "ok" } else { "error" });
        let mut line = format!(
            "{}  {} → {}",
            if ok { "ok  " } else { "fail" },
            action_summary(record),
            code
        );
        if let Some(message) = record
            .result
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            line.push_str(": ");
            line.push_str(&truncate(message, 120));
        }
        lines.push(line);
    }
    for log in logs {
        if log.get("action").is_none() {
            lines.push(format!("log: {}", truncate(&json_display(log), 240)));
        } else if log.get("ok").and_then(Value::as_bool) == Some(false) {
            if let Some(err) = log.get("error").and_then(Value::as_str) {
                if !err.is_empty() {
                    lines.push(format!(
                        "fail  {} → {}",
                        log.get("action").and_then(Value::as_str).unwrap_or("action"),
                        truncate(err, 120)
                    ));
                }
            }
        }
    }
    if let Some(err) = error.filter(|e| !e.trim().is_empty()) {
        lines.push(format!("error: {}", truncate(err, 240)));
    }
    if let Some(stmt) = failed_statement.filter(|s| !s.trim().is_empty()) {
        lines.push(format!("failed statement: {}", one_line(stmt, 180)));
    }
    lines.join("\n")
}

pub fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Idle => "Idle",
        RunStatus::Running => "Running",
        RunStatus::Completed => "Completed",
        RunStatus::Failed => "Failed",
        RunStatus::Cancelled => "Cancelled",
    }
}

pub fn _usage_total(usage: &TaskUsage) -> u64 {
    usage.total_tokens
}
