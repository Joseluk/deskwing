//! Processes, memory, processor, operating system, disks and the machine itself.
//!
//! Everything here is read through operating-system calls. Nothing starts a shell, PowerShell
//! or `ps`, so a call costs milliseconds and its result does not depend on parsing text.
//!
//! ```no_run
//! # fn main() -> deskwing::Result<()> {
//! let mut scanner = deskwing::system::ProcessScanner::new()?;
//! for process in scanner.scan() {
//!     println!("{} {}", process.pid, process.name);
//! }
//! # Ok(())
//! # }
//! ```

mod devices;
mod disks;
mod machine;
mod remote;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use sysinfo::{
    CpuRefreshKind, DiskKind as SysDiskKind, Disks, Pid, ProcessRefreshKind, ProcessesToUpdate,
    System, UpdateKind,
};

pub use devices::{DeviceUse, RecordingDevice, camera_and_microphone_use};
pub use disks::{PhysicalDisk, physical_disks};
pub use machine::{Machine, machine};
pub use remote::{RemoteTool, is_remote_session, remote_tools, remote_tools_among};

use crate::{Error, Result};

/// A running process.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Process {
    /// The process identifier.
    pub pid: u32,
    /// The identifier of the process that started this one, if it is known.
    pub parent_pid: Option<u32>,
    /// The name of the process, usually the file name of its executable.
    pub name: String,
    /// The full path of the executable. `None` when the system does not let this process see it.
    pub path: Option<PathBuf>,
    /// Resident memory, in bytes.
    pub memory: u64,
    /// When the process started, in seconds since the Unix epoch.
    pub start_time: u64,
    /// Whether it runs as the same user as this program. `false` also when the system does not
    /// let this program ask.
    pub same_user: bool,
}

/// Lists processes again and again while keeping what does not change between scans.
///
/// The path of an executable is asked for once per process, when the process is first seen.
/// Later scans only look for new and ended processes, which makes them cheaper than the
/// first one.
pub struct ProcessScanner {
    system: System,
    /// The start time of each process already asked for its path. A new process that reuses
    /// an identifier has another start time, and is asked again.
    seen: HashMap<Pid, u64>,
}

impl ProcessScanner {
    /// Creates a scanner. It does not scan until [`ProcessScanner::scan`] is called.
    pub fn new() -> Result<Self> {
        Ok(Self {
            system: System::new().map_err(Error::other)?,
            seen: HashMap::new(),
        })
    }

    /// Returns every process that is running now, ordered by identifier.
    pub fn scan(&mut self) -> Vec<Process> {
        // One system call lists every process with its name and memory.
        let everything = ProcessRefreshKind::nothing().with_memory();
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, true, everything);

        // The path needs one more call per process, and the system refuses it for protected
        // processes. It is asked once, so that those refusals are not repeated on every scan.
        let unseen: Vec<Pid> = self
            .system
            .processes()
            .iter()
            .filter(|(pid, process)| self.seen.get(pid) != Some(&process.start_time()))
            .map(|(pid, _)| *pid)
            .collect();
        if !unseen.is_empty() {
            let paths = ProcessRefreshKind::nothing()
                .with_exe(UpdateKind::Always)
                .with_user(UpdateKind::Always);
            self.system
                .refresh_processes_specifics(ProcessesToUpdate::Some(&unseen), false, paths);
        }
        self.seen = self
            .system
            .processes()
            .iter()
            .map(|(pid, process)| (*pid, process.start_time()))
            .collect();

        let me = self
            .system
            .process(Pid::from_u32(std::process::id()))
            .and_then(|process| process.user_id());
        let mut processes: Vec<Process> = self
            .system
            .processes()
            .values()
            // On Linux each thread is listed as a task. Only whole processes are wanted.
            .filter(|process| process.thread_kind().is_none())
            .map(|process| Process {
                pid: process.pid().as_u32(),
                parent_pid: process.parent().map(|pid| pid.as_u32()),
                name: name_of(process),
                path: process
                    .exe()
                    .filter(|path| !path.as_os_str().is_empty())
                    .map(PathBuf::from),
                memory: process.memory(),
                start_time: process.start_time(),
                same_user: me.is_some() && process.user_id() == me,
            })
            .collect();
        processes.sort_unstable_by_key(|process| process.pid);
        processes
    }
}

#[cfg(not(target_os = "linux"))]
fn name_of(process: &sysinfo::Process) -> String {
    process.name().to_string_lossy().into_owned()
}

/// Linux keeps the first 15 bytes of a name. The rest is in the path of the executable, or in the
/// command, which any user can read.
#[cfg(target_os = "linux")]
fn name_of(process: &sysinfo::Process) -> String {
    const KEPT: usize = 15;
    let name = process.name().to_string_lossy().into_owned();
    if name.len() < KEPT {
        return name;
    }
    let whole = |path: &std::path::Path| {
        let file = path.file_name()?.to_str()?;
        file.starts_with(&name).then(|| file.to_owned())
    };
    process
        .exe()
        .and_then(whole)
        .or_else(|| {
            let command = std::fs::read(format!("/proc/{}/cmdline", process.pid())).ok()?;
            let first = command.split(|&byte| byte == 0).next()?;
            whole(std::path::Path::new(std::str::from_utf8(first).ok()?))
        })
        .unwrap_or(name)
}

/// Returns every process that is running now, ordered by identifier.
///
/// The program keeps one [`ProcessScanner`] for all the calls, so the first one takes longer than
/// the rest. Create your own to choose when to forget what it knows.
pub fn processes() -> Result<Vec<Process>> {
    static SHARED: Mutex<Option<ProcessScanner>> = Mutex::new(None);
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    let scanner = match &mut *shared {
        Some(scanner) => scanner,
        empty => empty.insert(ProcessScanner::new()?),
    };
    Ok(scanner.scan())
}

/// Physical memory, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    /// Installed memory.
    pub total: u64,
    /// Memory that a program could get without swapping.
    pub available: u64,
    /// `total - available`.
    pub used: u64,
}

/// Reads how much physical memory there is and how much is in use.
pub fn memory() -> Result<Memory> {
    let mut system = System::new().map_err(Error::other)?;
    system.refresh_memory();
    let total = system.total_memory();
    let available = system.available_memory().min(total);
    Ok(Memory {
        total,
        available,
        used: total - available,
    })
}

/// The processor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cpu {
    /// The commercial name, such as `AMD Ryzen 7 5800X 8-Core Processor`.
    pub brand: String,
    /// The vendor identifier, such as `GenuineIntel` or `Apple`.
    pub vendor: String,
    /// Cores that exist physically.
    pub physical_cores: Option<usize>,
    /// Cores that the system schedules on, counting hyper-threads.
    pub logical_cores: usize,
    /// Nominal frequency in MHz, or 0 when the system does not report it.
    pub frequency_mhz: u64,
    /// The architecture of the processor, such as `x86_64` or `arm64`.
    pub arch: String,
}

/// Describes the processor.
pub fn cpu() -> Result<Cpu> {
    let mut system = System::new().map_err(Error::other)?;
    system.refresh_cpu_list(CpuRefreshKind::nothing().with_frequency());
    let cpus = system.cpus();
    let first = cpus.first();
    Ok(Cpu {
        brand: first
            .map(|cpu| cpu.brand().trim().to_owned())
            .unwrap_or_default(),
        vendor: first
            .map(|cpu| cpu.vendor_id().to_owned())
            .unwrap_or_default(),
        physical_cores: System::physical_core_count().ok(),
        logical_cores: cpus.len(),
        frequency_mhz: first.map(|cpu| cpu.frequency()).unwrap_or_default(),
        arch: System::cpu_arch(),
    })
}

/// The operating system.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Os {
    /// The name, such as `Windows`, `macOS` or `Ubuntu`.
    pub name: String,
    /// The version, such as `11 (26100)`, `15.2` or `24.04`.
    pub version: String,
    /// Name and version in one line, as the system presents itself.
    pub long_version: String,
    /// The name of the release, such as `25H2`, `Sequoia` or `noble`, if it has one.
    pub codename: Option<String>,
    /// The version of the kernel.
    pub kernel_version: String,
    /// The architecture the system runs on, which can differ from that of the program.
    pub arch: String,
}

/// Describes the operating system.
pub fn os() -> Result<Os> {
    Ok(Os {
        name: System::name().unwrap_or_default(),
        version: System::os_version().unwrap_or_default(),
        long_version: long_version(),
        codename: codename(),
        kernel_version: System::kernel_version().unwrap_or_default(),
        arch: System::cpu_arch(),
    })
}

#[cfg(not(target_os = "linux"))]
fn long_version() -> String {
    System::long_os_version().unwrap_or_default()
}

/// The name that the distribution gives itself, such as `Ubuntu 24.04.5 LTS`.
#[cfg(target_os = "linux")]
fn long_version() -> String {
    os_release("PRETTY_NAME")
        .or_else(|| System::long_os_version().ok())
        .unwrap_or_default()
}

/// Reads what the distribution says about itself.
#[cfg(target_os = "linux")]
fn os_release(name: &str) -> Option<String> {
    let release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .ok()?;
    let value = release.lines().find_map(|line| {
        let (found, value) = line.split_once('=')?;
        (found == name).then(|| value.trim().trim_matches(['"', '\'']).trim())
    })?;
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(windows)]
fn codename() -> Option<String> {
    machine::registry_text(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "DisplayVersion",
    )
}

#[cfg(target_os = "macos")]
fn codename() -> Option<String> {
    // The long version is like `macOS 15.2 Sequoia`.
    let long = System::long_os_version().ok()?;
    let name = long.trim_start_matches(|c: char| !c.is_ascii_digit());
    let name = name.split_once(' ')?.1.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(target_os = "linux")]
fn codename() -> Option<String> {
    os_release("VERSION_CODENAME")
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn codename() -> Option<String> {
    None
}

/// How a disk stores data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskKind {
    /// A spinning disk.
    Hdd,
    /// A solid-state disk.
    Ssd,
    /// The system does not say.
    Unknown,
}

/// A mounted volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disk {
    /// The name the system gives the volume.
    pub name: String,
    /// Where it is mounted, such as `C:\` or `/home`.
    pub mount_point: PathBuf,
    /// The file system, such as `NTFS`, `apfs` or `ext4`.
    pub file_system: String,
    /// How the underlying disk stores data.
    pub kind: DiskKind,
    /// Size in bytes.
    pub total: u64,
    /// Free bytes available to the current user.
    pub available: u64,
    /// Whether it can be unplugged, like a USB drive.
    pub removable: bool,
}

/// Lists the mounted volumes.
pub fn disks() -> Result<Vec<Disk>> {
    let disks = Disks::new_with_refreshed_list().map_err(Error::other)?;
    Ok(disks
        .iter()
        .map(|disk| Disk {
            name: disk.name().to_string_lossy().into_owned(),
            mount_point: disk.mount_point().to_path_buf(),
            file_system: disk.file_system().to_string_lossy().into_owned(),
            kind: match disk.kind() {
                SysDiskKind::HDD => DiskKind::Hdd,
                SysDiskKind::SSD => DiskKind::Ssd,
                SysDiskKind::Unknown(_) => DiskKind::Unknown,
            },
            total: disk.total_space(),
            available: disk.available_space(),
            removable: disk.is_removable(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_this_process() {
        let me = std::process::id();
        let processes = processes().unwrap();
        let process = processes
            .iter()
            .find(|process| process.pid == me)
            .expect("own process");
        assert!(!process.name.is_empty());
        assert!(process.path.is_some());
        assert!(process.same_user);
        // The first process of the system is never one of a normal user.
        assert!(processes.iter().any(|process| !process.same_user) || cfg!(target_os = "linux"));
        assert!(processes.windows(2).all(|pair| pair[0].pid < pair[1].pid));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gives_long_names_whole() {
        let name = "a-program-with-a-long-name";
        let folder = std::env::temp_dir().join(format!("deskwing-name-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(name);
        std::fs::copy("/bin/cat", &program).unwrap();
        let mut child = std::process::Command::new(&program)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let found = processes().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        let found = found.iter().find(|process| process.pid == child.id());
        assert_eq!(found.unwrap().name, name);
    }

    #[test]
    fn notices_processes_that_start_and_end() {
        let is_listed = |pid: u32| processes().unwrap().iter().any(|p| p.pid == pid);
        // Any program that waits for its input.
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(is_listed(child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!is_listed(child.id()));
    }

    #[test]
    fn a_second_scan_still_knows_the_paths() {
        let me = std::process::id();
        let mut scanner = ProcessScanner::new().unwrap();
        let first = scanner.scan();
        let second = scanner.scan();
        let path = |list: &[Process]| {
            list.iter()
                .find(|p| p.pid == me)
                .and_then(|p| p.path.clone())
        };
        assert!(path(&first).is_some());
        assert_eq!(path(&first), path(&second));
    }

    #[test]
    fn memory_adds_up() {
        let memory = memory().unwrap();
        assert!(memory.total > 0);
        assert_eq!(memory.used + memory.available, memory.total);
    }

    #[test]
    fn describes_the_processor_and_the_system() {
        let cpu = cpu().unwrap();
        assert!(cpu.logical_cores >= 1);
        assert!(!cpu.arch.is_empty());
        assert!(!os().unwrap().name.is_empty());
    }

    #[test]
    fn lists_disks() {
        // Containers may show no disks at all, so only check that the values make sense.
        for disk in disks().unwrap() {
            assert!(disk.available <= disk.total);
        }
    }
}
