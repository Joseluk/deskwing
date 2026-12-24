//! Node.js bindings for deskwing. Each Rust module becomes a namespace of the package.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use napi::bindgen_prelude::*;
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;

fn to_js_error(error: deskwing::Error) -> Error {
    Error::from_reason(error.to_string())
}

fn path_text(path: Option<std::path::PathBuf>) -> Option<String> {
    path.map(|path| path.to_string_lossy().into_owned())
}

/// A running listener. Keep a reference to it: it stops when it is garbage-collected.
#[napi]
pub struct Listener {
    inner: Option<deskwing::Listener>,
}

#[napi]
impl Listener {
    /// Stops listening. The callback is not called again.
    #[napi]
    pub fn stop(&mut self) {
        self.inner.take();
    }
}

// ---------------------------------------------------------------------------------------
// system
// ---------------------------------------------------------------------------------------

/// A running process.
#[napi(object, namespace = "system")]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    /// Usually the file name of the executable.
    pub name: String,
    /// The full path of the executable, when the system lets this process see it.
    pub path: Option<String>,
    /// Resident memory, in bytes.
    pub memory: f64,
    /// When the process started, in seconds since the Unix epoch.
    pub start_time: f64,
    /// Whether it runs as the same user as this program.
    pub same_user: bool,
}

impl From<deskwing::system::Process> for ProcessInfo {
    fn from(process: deskwing::system::Process) -> Self {
        Self {
            pid: process.pid,
            parent_pid: process.parent_pid,
            name: process.name,
            path: path_text(process.path),
            memory: process.memory as f64,
            start_time: process.start_time as f64,
            same_user: process.same_user,
        }
    }
}

/// Returns every process that is running now, ordered by identifier. The first call takes longer
/// than the rest.
///
/// It takes some milliseconds of the thread that calls it. `processesAsync()` takes less.
#[napi(namespace = "system")]
pub fn processes() -> Result<Vec<ProcessInfo>> {
    let processes = deskwing::system::processes().map_err(to_js_error)?;
    Ok(processes.into_iter().map(Into::into).collect())
}

/// Like `processes()`, on another thread.
#[napi(namespace = "system", ts_return_type = "Promise<ProcessInfo[]>")]
pub fn processes_async() -> AsyncTask<ProcessesTask> {
    AsyncTask::new(ProcessesTask { scanner: None })
}

/// Lists processes away from the JavaScript thread.
pub struct ProcessesTask {
    /// Who lists them, unless it is the scanner that every call shares.
    scanner: Option<Arc<Mutex<deskwing::system::ProcessScanner>>>,
}

impl Task for ProcessesTask {
    type Output = Vec<deskwing::system::Process>;
    type JsValue = Vec<ProcessInfo>;

    fn compute(&mut self) -> Result<Self::Output> {
        match &self.scanner {
            Some(scanner) => Ok(locked(scanner).scan()),
            None => deskwing::system::processes().map_err(to_js_error),
        }
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.into_iter().map(Into::into).collect())
    }
}

/// Locks what a task shares with the object that started it.
fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lists processes again and again. Later scans are cheaper than the first one.
#[napi(namespace = "system")]
pub struct ProcessScanner {
    inner: Arc<Mutex<deskwing::system::ProcessScanner>>,
}

#[napi(namespace = "system")]
impl ProcessScanner {
    #[napi(constructor)]
    pub fn new() -> Result<Self> {
        Ok(Self {
            inner: Arc::new(Mutex::new(
                deskwing::system::ProcessScanner::new().map_err(to_js_error)?,
            )),
        })
    }

    /// Returns every process that is running now, ordered by identifier.
    #[napi]
    pub fn scan(&self) -> Vec<ProcessInfo> {
        let processes = locked(&self.inner).scan();
        processes.into_iter().map(Into::into).collect()
    }

    /// Like `scan()`, on another thread.
    #[napi(ts_return_type = "Promise<ProcessInfo[]>")]
    pub fn scan_async(&self) -> AsyncTask<ProcessesTask> {
        AsyncTask::new(ProcessesTask {
            scanner: Some(Arc::clone(&self.inner)),
        })
    }
}

/// A program that lets someone see or control this computer from another one.
#[napi(object, namespace = "system")]
pub struct RemoteTool {
    /// The name of the program, such as `TeamViewer`.
    pub name: String,
    pub pids: Vec<u32>,
}

/// Finds the programs that let someone see or control this computer from another one.
///
/// A program that is found is running, and no more than that: many of them always run once they are
/// installed, also when nobody is connected. One that was given another name is missed.
///
/// It lists the processes, which takes some milliseconds of the thread that calls it.
/// `remoteToolsAsync()` does it on another one.
#[napi(namespace = "system")]
pub fn remote_tools() -> Result<Vec<RemoteTool>> {
    let tools = deskwing::system::remote_tools().map_err(to_js_error)?;
    Ok(tools.into_iter().map(Into::into).collect())
}

/// Like `remoteTools()`, on another thread.
#[napi(namespace = "system", ts_return_type = "Promise<RemoteTool[]>")]
pub fn remote_tools_async() -> AsyncTask<RemoteToolsTask> {
    AsyncTask::new(RemoteToolsTask)
}

impl From<deskwing::system::RemoteTool> for RemoteTool {
    fn from(tool: deskwing::system::RemoteTool) -> Self {
        Self {
            name: tool.name.to_owned(),
            pids: tool.pids,
        }
    }
}

/// Looks for remote tools away from the JavaScript thread.
pub struct RemoteToolsTask;

impl Task for RemoteToolsTask {
    type Output = Vec<deskwing::system::RemoteTool>;
    type JsValue = Vec<RemoteTool>;

    fn compute(&mut self) -> Result<Self::Output> {
        deskwing::system::remote_tools().map_err(to_js_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.into_iter().map(Into::into).collect())
    }
}

/// Whether this session is shown on another computer, as with Remote Desktop. `null` when the
/// system does not tell, as on macOS.
///
/// Programs with a way of their own, such as TeamViewer, share a local session. For those, see
/// `remoteTools()`.
#[napi(namespace = "system")]
pub fn is_remote_session() -> Option<bool> {
    deskwing::system::is_remote_session()
}

/// A program that uses the camera or the microphone now.
#[napi(object, namespace = "system")]
pub struct DeviceUse {
    #[napi(ts_type = "'camera' | 'microphone'")]
    pub device: String,
    /// The name of its process. Missing when the system says that the device is in use, but not
    /// by whom, as macOS does for the camera.
    pub process_name: Option<String>,
    /// The full path of its executable.
    pub path: Option<String>,
    pub pids: Vec<u32>,
}

/// Tells which programs use the camera or the microphone now. It includes this one, if it does.
///
/// It only looks: it does not open the devices, and their light stays off. On Linux, who uses the
/// microphone is mostly PipeWire or PulseAudio, in the name of another program.
#[napi(namespace = "system", ts_return_type = "Promise<DeviceUse[]>")]
pub fn camera_and_microphone_use() -> AsyncTask<DeviceUseTask> {
    AsyncTask::new(DeviceUseTask)
}

/// Looks for who uses the devices away from the JavaScript thread.
pub struct DeviceUseTask;

impl Task for DeviceUseTask {
    type Output = Vec<deskwing::system::DeviceUse>;
    type JsValue = Vec<DeviceUse>;

    fn compute(&mut self) -> Result<Self::Output> {
        deskwing::system::camera_and_microphone_use().map_err(to_js_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output
            .into_iter()
            .map(|used| DeviceUse {
                device: match used.device {
                    deskwing::system::RecordingDevice::Camera => "camera",
                    _ => "microphone",
                }
                .to_owned(),
                process_name: used.process_name,
                path: path_text(used.path),
                pids: used.pids,
            })
            .collect())
    }
}

/// Physical memory, in bytes.
#[napi(object, namespace = "system")]
pub struct Memory {
    pub total: f64,
    pub available: f64,
    pub used: f64,
}

/// Reads how much physical memory there is and how much is in use.
#[napi(namespace = "system")]
pub fn memory() -> Result<Memory> {
    let memory = deskwing::system::memory().map_err(to_js_error)?;
    Ok(Memory {
        total: memory.total as f64,
        available: memory.available as f64,
        used: memory.used as f64,
    })
}

/// The processor.
#[napi(object, namespace = "system")]
pub struct Cpu {
    pub brand: String,
    pub vendor: String,
    pub physical_cores: Option<u32>,
    pub logical_cores: u32,
    pub frequency_mhz: u32,
    /// Such as `x86_64` or `arm64`.
    pub arch: String,
}

/// Describes the processor.
#[napi(namespace = "system")]
pub fn cpu() -> Result<Cpu> {
    let cpu = deskwing::system::cpu().map_err(to_js_error)?;
    Ok(Cpu {
        brand: cpu.brand,
        vendor: cpu.vendor,
        physical_cores: cpu.physical_cores.map(|cores| cores as u32),
        logical_cores: cpu.logical_cores as u32,
        frequency_mhz: cpu.frequency_mhz as u32,
        arch: cpu.arch,
    })
}

/// The operating system.
#[napi(object, namespace = "system")]
pub struct Os {
    pub name: String,
    pub version: String,
    pub long_version: String,
    /// The name of the release, such as `25H2`, `Sequoia` or `noble`, if it has one.
    pub codename: Option<String>,
    pub kernel_version: String,
    /// The architecture the system runs on, which can differ from that of the program.
    pub arch: String,
}

/// Describes the operating system.
#[napi(namespace = "system")]
pub fn os() -> Result<Os> {
    let os = deskwing::system::os().map_err(to_js_error)?;
    Ok(Os {
        name: os.name,
        version: os.version,
        long_version: os.long_version,
        codename: os.codename,
        kernel_version: os.kernel_version,
        arch: os.arch,
    })
}

/// A mounted volume.
#[napi(object, namespace = "system")]
pub struct Disk {
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    #[napi(ts_type = "'hdd' | 'ssd' | 'unknown'")]
    pub kind: String,
    /// Size in bytes.
    pub total: f64,
    /// Free bytes available to the current user.
    pub available: f64,
    pub removable: bool,
}

fn disk_kind(kind: deskwing::system::DiskKind) -> String {
    use deskwing::system::DiskKind;

    match kind {
        DiskKind::Hdd => "hdd",
        DiskKind::Ssd => "ssd",
        DiskKind::Unknown => "unknown",
    }
    .to_owned()
}

/// A disk of the machine, whatever volumes it holds.
#[napi(object, namespace = "system")]
pub struct PhysicalDisk {
    /// Such as `Samsung SSD 990 PRO 2TB`. Missing when the disk does not say.
    pub model: Option<String>,
    /// Many disks only say it as part of the model.
    pub vendor: Option<String>,
    #[napi(ts_type = "'hdd' | 'ssd' | 'unknown'")]
    pub kind: String,
    /// Whether it is connected through NVMe.
    pub is_nvme: bool,
    /// Size in bytes, or 0 when it is not known.
    pub size: f64,
    pub removable: bool,
}

/// Lists the physical disks. Optical drives and disk images are left out.
#[napi(namespace = "system")]
pub fn physical_disks() -> Result<Vec<PhysicalDisk>> {
    let disks = deskwing::system::physical_disks().map_err(to_js_error)?;
    Ok(disks
        .into_iter()
        .map(|disk| PhysicalDisk {
            model: disk.model,
            vendor: disk.vendor,
            kind: disk_kind(disk.kind),
            is_nvme: disk.is_nvme,
            size: disk.size as f64,
            removable: disk.removable,
        })
        .collect())
}

/// Lists the mounted volumes.
#[napi(namespace = "system")]
pub fn disks() -> Result<Vec<Disk>> {
    let disks = deskwing::system::disks().map_err(to_js_error)?;
    Ok(disks
        .into_iter()
        .map(|disk| Disk {
            name: disk.name,
            mount_point: disk.mount_point.to_string_lossy().into_owned(),
            file_system: disk.file_system,
            kind: disk_kind(disk.kind),
            total: disk.total as f64,
            available: disk.available as f64,
            removable: disk.removable,
        })
        .collect())
}

/// The computer, and whether it is a virtual machine.
#[napi(object, namespace = "system")]
pub struct Machine {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    /// The hypervisor that the processor reports. `Hyper-V` alone does not mean that this is
    /// a virtual machine: Windows runs on it on physical machines too.
    pub hypervisor: Option<String>,
    pub is_virtual: bool,
}

/// Describes the machine and tells whether it looks like a virtual one.
#[napi(namespace = "system")]
pub fn machine() -> Result<Machine> {
    let machine = deskwing::system::machine().map_err(to_js_error)?;
    Ok(Machine {
        manufacturer: machine.manufacturer,
        model: machine.model,
        hypervisor: machine.hypervisor,
        is_virtual: machine.is_virtual,
    })
}

// ---------------------------------------------------------------------------------------
// windows
// ---------------------------------------------------------------------------------------

/// Where a window is on the desktop, in pixels.
#[napi(object, namespace = "windows")]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A window and the process that owns it.
#[napi(object, namespace = "windows")]
pub struct WindowInfo {
    pub id: f64,
    pub title: String,
    pub pid: u32,
    /// The file name of the executable on Windows and Linux, the name of the application
    /// on macOS.
    pub process_name: String,
    /// The name of the application as the user knows it, such as `Google Chrome`. The program
    /// chooses it, so do not use it to tell programs apart.
    pub app_name: Option<String>,
    /// The full path of the executable, or of the application bundle on macOS.
    pub path: Option<String>,
    pub bounds: Bounds,
    /// Whether the window asks the system to leave it out of screenshots and recordings.
    pub hides_from_capture: bool,
}

impl From<deskwing::windows::Window> for WindowInfo {
    fn from(window: deskwing::windows::Window) -> Self {
        Self {
            id: window.id as f64,
            title: window.title,
            pid: window.pid,
            process_name: window.process_name,
            app_name: window.app_name,
            path: path_text(window.path),
            bounds: Bounds {
                x: window.bounds.x,
                y: window.bounds.y,
                width: window.bounds.width,
                height: window.bounds.height,
            },
            hides_from_capture: window.hides_from_capture,
        }
    }
}

/// Whether the system tells this program about every window. It is `false` on macOS without the
/// Screen Recording permission, when titles are missing, and on GNOME with Wayland while the
/// accessibility of the desktop is off, when browsers, Electron and Qt applications are missing.
#[napi(namespace = "windows", js_name = "hasPermission")]
pub fn windows_has_permission() -> bool {
    deskwing::windows::has_permission()
}

/// Gets this program to see every window, and returns whether it does now.
///
/// macOS asks the user. GNOME does not ask: this switches on the accessibility of the desktop, a
/// setting of the user that stays on and that lets every program of the session read what the
/// others show. Tell the user before you call it. Browsers based on Chromium notice when they
/// start again.
#[napi(namespace = "windows", js_name = "requestPermission")]
pub fn windows_request_permission() -> bool {
    deskwing::windows::request_permission()
}

/// Returns the window that has the keyboard focus, or `null` when no window has it.
#[napi(namespace = "windows")]
pub fn active() -> Result<Option<WindowInfo>> {
    Ok(deskwing::windows::active()
        .map_err(to_js_error)?
        .map(Into::into))
}

/// Returns the windows that the user can see and switch to, front to back.
#[napi(namespace = "windows")]
pub fn open() -> Result<Vec<WindowInfo>> {
    let windows = deskwing::windows::open().map_err(to_js_error)?;
    Ok(windows.into_iter().map(Into::into).collect())
}

/// Returns the windows on the screen that a screenshot does not show, because they ask the system
/// to leave them out. It includes windows that are not in the task switcher.
///
/// Password managers and private messengers do it for good reasons, and so do programs that do
/// not want to be noticed.
#[napi(namespace = "windows")]
pub fn hidden_from_capture() -> Result<Vec<WindowInfo>> {
    let windows = deskwing::windows::hidden_from_capture().map_err(to_js_error)?;
    Ok(windows.into_iter().map(Into::into).collect())
}

// ---------------------------------------------------------------------------------------
// input
// ---------------------------------------------------------------------------------------

/// A key going down or up.
#[napi(object, namespace = "input")]
pub struct KeyEvent {
    /// `A`-`Z`, `0`-`9`, `F1`-`F24`, or a name such as `Control`, `Enter` or `PrintScreen`.
    /// `Unknown` for any other key; see `code`.
    pub key: String,
    pub pressed: bool,
    /// `true` when the key was already down and the system repeats it.
    pub repeat: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    /// The code the system gave.
    pub code: u32,
    /// `true` when a program, not a keyboard, produced the key. Only Windows tells.
    pub injected: bool,
}

fn key_name(key: deskwing::input::Key) -> String {
    use deskwing::input::Key;

    match key {
        Key::Char(c) => c.to_string(),
        Key::F(number) => format!("F{number}"),
        Key::Other(_) => "Unknown".to_owned(),
        named => format!("{named:?}"),
    }
}

/// Whether the system lets this program listen to the keyboard. On macOS it depends on the user,
/// and in a Wayland session on being a member of the group `input`.
#[napi(namespace = "input", js_name = "hasPermission")]
pub fn input_has_permission() -> bool {
    deskwing::input::has_permission()
}

/// Asks the user for the permission to listen to the keyboard, and returns whether it is
/// granted. macOS shows its question once.
#[napi(namespace = "input", js_name = "requestPermission")]
pub fn input_request_permission() -> bool {
    deskwing::input::request_permission()
}

/// Calls `callback` for every key that goes down or up, anywhere on the desktop.
#[napi(namespace = "input", js_name = "listen")]
pub fn input_listen(
    callback: ThreadsafeFunction<KeyEvent, (), KeyEvent, Status, false>,
) -> Result<Listener> {
    let inner = deskwing::input::listen(move |event| {
        let event = KeyEvent {
            key: key_name(event.key),
            pressed: event.pressed,
            repeat: event.repeat,
            ctrl: event.modifiers.ctrl,
            shift: event.modifiers.shift,
            alt: event.modifiers.alt,
            meta: event.modifiers.meta,
            code: event.code,
            injected: event.injected,
        };
        callback.call(event, ThreadsafeFunctionCallMode::NonBlocking);
    })
    .map_err(to_js_error)?;
    Ok(Listener { inner: Some(inner) })
}

/// Calls `callback` when one of `shortcuts` is pressed, with the shortcut as given and its
/// position in the list. No other key reaches JavaScript.
///
/// Shortcuts are written like `Ctrl+V`, `Cmd+Shift+4` or `Win+G`. `CmdOrCtrl` means Command
/// on macOS and Control elsewhere.
#[napi(namespace = "input")]
#[allow(clippy::type_complexity)]
pub fn on_shortcut(
    shortcuts: Vec<String>,
    callback: ThreadsafeFunction<FnArgs<(String, u32)>, (), FnArgs<(String, u32)>, Status, false>,
) -> Result<Listener> {
    let parsed = shortcuts
        .iter()
        .map(|text| text.parse::<deskwing::input::Shortcut>())
        .collect::<deskwing::Result<Vec<_>>>()
        .map_err(to_js_error)?;

    let inner = deskwing::input::on_shortcut(parsed, move |_shortcut, index| {
        let arguments = (shortcuts[index].clone(), index as u32);
        callback.call(arguments.into(), ThreadsafeFunctionCallMode::NonBlocking);
    })
    .map_err(to_js_error)?;
    Ok(Listener { inner: Some(inner) })
}

// ---------------------------------------------------------------------------------------
// events
// ---------------------------------------------------------------------------------------

/// What kinds of data the clipboard holds. It says nothing about the data itself.
#[napi(object, namespace = "events")]
pub struct ClipboardContent {
    pub text: bool,
    pub image: bool,
    pub files: bool,
}

/// Something that changed on the desktop.
#[napi(object, namespace = "events")]
pub struct DesktopEvent {
    #[napi(js_name = "type", ts_type = "'clipboard' | 'activeWindow'")]
    pub kind: String,
    /// Set when `type` is `clipboard`.
    pub clipboard: Option<ClipboardContent>,
    /// Set when `type` is `activeWindow`.
    #[napi(ts_type = "windows.WindowInfo")]
    pub window: Option<WindowInfo>,
}

/// Which events to listen for. Both are on by default.
#[napi(object, namespace = "events")]
pub struct ListenOptions {
    pub clipboard: Option<bool>,
    pub active_window: Option<bool>,
}

/// Calls `callback` when the clipboard or the active window changes.
#[napi(namespace = "events", js_name = "listen")]
pub fn events_listen(
    options: Option<ListenOptions>,
    callback: ThreadsafeFunction<DesktopEvent, (), DesktopEvent, Status, false>,
) -> Result<Listener> {
    use deskwing::events::{Event, Options};

    let options = Options {
        clipboard: options
            .as_ref()
            .and_then(|options| options.clipboard)
            .unwrap_or(true),
        active_window: options
            .as_ref()
            .and_then(|options| options.active_window)
            .unwrap_or(true),
    };
    let inner = deskwing::events::listen(options, move |event| {
        let event = match event {
            Event::Clipboard(content) => DesktopEvent {
                kind: "clipboard".to_owned(),
                clipboard: Some(ClipboardContent {
                    text: content.text,
                    image: content.image,
                    files: content.files,
                }),
                window: None,
            },
            Event::ActiveWindow(window) => DesktopEvent {
                kind: "activeWindow".to_owned(),
                clipboard: None,
                window: Some(window.into()),
            },
            _ => return,
        };
        callback.call(event, ThreadsafeFunctionCallMode::NonBlocking);
    })
    .map_err(to_js_error)?;
    Ok(Listener { inner: Some(inner) })
}

// ---------------------------------------------------------------------------------------
// capture
// ---------------------------------------------------------------------------------------

/// A part of the desktop. Screens that mirror each other are one monitor.
#[napi(object, namespace = "capture")]
pub struct MonitorInfo {
    /// The position of the monitor in `monitors()`, left to right.
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub is_primary: bool,
    /// How many physical screens show it: more than 1 when they are duplicated.
    pub screens: u32,
}

/// Whether the system lets this program see the screen without asking the user. macOS asks, and
/// so do GNOME and KDE Plasma in a Wayland session.
///
/// Without the permission, macOS gives screenshots with only the wallpaper and this program's
/// own windows, and leaves out the titles of other applications' windows.
#[napi(namespace = "capture", js_name = "hasPermission")]
pub fn capture_has_permission() -> bool {
    deskwing::capture::has_permission()
}

/// Asks the user for the permission to see the screen, and resolves to whether it is granted.
///
/// macOS shows its question once. In a Wayland session on GNOME or KDE Plasma this waits until
/// the user answers. A user who refuses is not asked again.
#[napi(
    namespace = "capture",
    js_name = "requestPermission",
    ts_return_type = "Promise<boolean>"
)]
pub fn capture_request_permission() -> AsyncTask<PermissionTask> {
    AsyncTask::new(PermissionTask)
}

/// Waits for the user away from the JavaScript thread.
pub struct PermissionTask;

impl Task for PermissionTask {
    type Output = bool;
    type JsValue = bool;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(deskwing::capture::request_permission())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Lists the monitors, left to right and then top to bottom.
#[napi(namespace = "capture")]
pub fn monitors() -> Result<Vec<MonitorInfo>> {
    let monitors = deskwing::capture::monitors().map_err(to_js_error)?;
    Ok(monitors
        .into_iter()
        .map(|monitor| MonitorInfo {
            id: monitor.id,
            name: monitor.name,
            x: monitor.x,
            y: monitor.y,
            width: monitor.width,
            height: monitor.height,
            scale_factor: monitor.scale_factor.into(),
            is_primary: monitor.is_primary,
            screens: monitor.screens,
        })
        .collect())
}

/// How to scale and encode a screenshot.
#[napi(object, namespace = "capture")]
pub struct EncodeOptions {
    /// Scale the image down to at most this width. It is never scaled up.
    pub max_width: Option<u32>,
    /// Scale the image down to at most this height.
    pub max_height: Option<u32>,
    /// For `desktop()`: scale each monitor down to at most this width before joining them.
    pub monitor_max_width: Option<u32>,
    /// For `desktop()`: scale each monitor down to at most this height before joining them. It
    /// keeps a monitor that stands upright from being much larger than the others.
    pub monitor_max_height: Option<u32>,
    /// `jpeg` by default.
    #[napi(ts_type = "'jpeg' | 'png'")]
    pub format: Option<String>,
    /// For PNG: `fast`, the default, or `small`, which takes about ten times longer and saves
    /// about a third.
    #[napi(ts_type = "'fast' | 'small'")]
    pub compression: Option<String>,
    /// JPEG quality from 1 to 100. 85 by default.
    pub quality: Option<u32>,
}

/// The most that an image may measure, in pixels.
#[derive(Clone, Copy)]
struct Limit {
    width: u32,
    height: u32,
}

impl Limit {
    /// `None` when there is none, so that nothing is done.
    fn new(width: Option<u32>, height: Option<u32>) -> Option<Self> {
        (width.is_some() || height.is_some()).then(|| Self {
            width: width.unwrap_or(u32::MAX),
            height: height.unwrap_or(u32::MAX),
        })
    }
}

#[derive(Clone, Copy)]
struct Encoding {
    limit: Option<Limit>,
    monitor_limit: Option<Limit>,
    format: Format,
}

#[derive(Clone, Copy)]
enum Format {
    /// With a quality from 1 to 100.
    Jpeg(u8),
    Png,
    SmallPng,
}

impl Encoding {
    fn from_options(options: Option<EncodeOptions>) -> Result<Self> {
        let Some(options) = options else {
            return Ok(Self {
                limit: None,
                monitor_limit: None,
                format: Format::Jpeg(85),
            });
        };
        let small = match options.compression.as_deref() {
            None | Some("fast") => false,
            Some("small") => true,
            Some(other) => {
                return Err(Error::from_reason(format!(
                    "`{other}` is not `fast` or `small`"
                )));
            }
        };
        let format = match options.format.as_deref() {
            None | Some("jpeg") | Some("jpg") => {
                Format::Jpeg(options.quality.unwrap_or(85).clamp(1, 100) as u8)
            }
            Some("png") if small => Format::SmallPng,
            Some("png") => Format::Png,
            Some(other) => {
                return Err(Error::from_reason(format!(
                    "`{other}` is not `jpeg` or `png`"
                )));
            }
        };
        Ok(Self {
            limit: Limit::new(options.max_width, options.max_height),
            monitor_limit: Limit::new(options.monitor_max_width, options.monitor_max_height),
            format,
        })
    }

    fn encode(self, frame: deskwing::capture::Frame) -> deskwing::Result<Vec<u8>> {
        let frame = match self.limit {
            Some(limit) => frame.fit(limit.width, limit.height)?,
            None => frame,
        };
        match self.format {
            Format::Jpeg(quality) => frame.encode_jpeg(quality),
            Format::Png => frame.encode_png(),
            Format::SmallPng => frame.encode_small_png(),
        }
    }
}

/// Captures every monitor, each within `limit`.
fn capture_all(limit: Option<Limit>) -> deskwing::Result<Vec<deskwing::capture::Frame>> {
    match limit {
        Some(limit) => deskwing::capture::capture_all_within(limit.width, limit.height),
        None => deskwing::capture::capture_all(),
    }
}

/// What a capture task takes a screenshot of.
enum Target {
    /// Every monitor, joined side by side.
    Desktop,
    /// One monitor, by its position in `monitors()`.
    Monitor(u32),
}

/// Captures and encodes one image away from the JavaScript thread.
pub struct ImageTask {
    target: Target,
    encoding: Encoding,
}

impl Task for ImageTask {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Self::Output> {
        let frame = match self.target {
            Target::Desktop => capture_all(self.encoding.monitor_limit)
                .and_then(|frames| deskwing::capture::stitch(&frames)),
            Target::Monitor(id) => deskwing::capture::monitors().and_then(|monitors| {
                monitors
                    .get(id as usize)
                    .ok_or_else(|| deskwing::Error::Invalid(format!("there is no monitor {id}")))?
                    .capture()
            }),
        };
        frame
            .and_then(|frame| self.encoding.encode(frame))
            .map_err(to_js_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.into())
    }
}

/// Captures and encodes one image per monitor away from the JavaScript thread.
pub struct ImagesTask {
    encoding: Encoding,
}

impl Task for ImagesTask {
    type Output = Vec<Vec<u8>>;
    type JsValue = Vec<Buffer>;

    fn compute(&mut self) -> Result<Self::Output> {
        capture_all(self.encoding.limit)
            .and_then(|frames| {
                frames
                    .into_iter()
                    .map(|frame| self.encoding.encode(frame))
                    .collect()
            })
            .map_err(to_js_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.into_iter().map(Into::into).collect())
    }
}

/// Takes a screenshot of every monitor and returns them joined side by side, encoded.
#[napi(namespace = "capture", ts_return_type = "Promise<Buffer>")]
pub fn desktop(options: Option<EncodeOptions>) -> Result<AsyncTask<ImageTask>> {
    let encoding = Encoding::from_options(options)?;
    Ok(AsyncTask::new(ImageTask {
        target: Target::Desktop,
        encoding,
    }))
}

/// Takes a screenshot of one monitor, given its position in `monitors()`, and encodes it.
#[napi(namespace = "capture", ts_return_type = "Promise<Buffer>")]
pub fn monitor(id: u32, options: Option<EncodeOptions>) -> Result<AsyncTask<ImageTask>> {
    let encoding = Encoding::from_options(options)?;
    Ok(AsyncTask::new(ImageTask {
        target: Target::Monitor(id),
        encoding,
    }))
}

/// Takes a screenshot of every monitor and returns one encoded image for each.
#[napi(namespace = "capture", ts_return_type = "Promise<Buffer[]>")]
pub fn all(options: Option<EncodeOptions>) -> Result<AsyncTask<ImagesTask>> {
    let encoding = Encoding::from_options(options)?;
    Ok(AsyncTask::new(ImagesTask { encoding }))
}

/// How a `Recorder` works.
#[napi(object, namespace = "capture")]
pub struct RecorderOptions {
    /// How much of the desktop has to change to count, from 0 to 1. With 0, the default, any
    /// pixel counts, and that includes the clock of the task bar.
    pub least_change: Option<f64>,
    /// How to scale and encode the screenshots, as in `desktop()`.
    pub encode: Option<EncodeOptions>,
}

/// Takes screenshots of the whole desktop, and leaves out those that show nothing new.
#[napi(namespace = "capture")]
pub struct Recorder {
    recorder: Arc<Mutex<deskwing::capture::Recorder>>,
    encoding: Encoding,
}

#[napi(namespace = "capture")]
impl Recorder {
    #[napi(constructor)]
    pub fn new(options: Option<RecorderOptions>) -> Result<Self> {
        let (least_change, encode) = options.map_or((None, None), |options| {
            (options.least_change, options.encode)
        });
        let recorder = deskwing::capture::Recorder::new(least_change.unwrap_or(0.0));
        Ok(Self {
            recorder: Arc::new(Mutex::new(recorder.map_err(to_js_error)?)),
            encoding: Encoding::from_options(encode)?,
        })
    }

    /// Captures every monitor, joined side by side in one image. Resolves to `null` if the
    /// desktop looks like in the last image that this gave. Nothing is scaled or encoded then.
    #[napi(ts_return_type = "Promise<Buffer | null>")]
    pub fn next_change(&self) -> AsyncTask<RecorderTask> {
        AsyncTask::new(RecorderTask {
            recorder: Arc::clone(&self.recorder),
            encoding: self.encoding,
        })
    }
}

/// Takes the next screenshot of a recorder away from the JavaScript thread.
pub struct RecorderTask {
    recorder: Arc<Mutex<deskwing::capture::Recorder>>,
    encoding: Encoding,
}

impl Task for RecorderTask {
    type Output = Option<Vec<u8>>;
    type JsValue = Option<Buffer>;

    fn compute(&mut self) -> Result<Self::Output> {
        let frames = {
            let mut recorder = locked(&self.recorder);
            match self.encoding.monitor_limit {
                Some(limit) => recorder.next_change_within(limit.width, limit.height),
                None => recorder.next_change(),
            }
        };
        let Some(frames) = frames.map_err(to_js_error)? else {
            return Ok(None);
        };
        deskwing::capture::stitch(&frames)
            .and_then(|frame| self.encoding.encode(frame))
            .map(Some)
            .map_err(to_js_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(Into::into))
    }
}
