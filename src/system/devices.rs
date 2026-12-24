//! Who uses the camera and the microphone.

use std::path::PathBuf;

use super::{Process, processes};
use crate::Result;

/// A device that records the person in front of the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RecordingDevice {
    /// A camera.
    Camera,
    /// A microphone, or another input of sound.
    Microphone,
}

/// A program that uses the camera or the microphone now.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceUse {
    /// What it uses.
    pub device: RecordingDevice,
    /// The name of its process. `None` when the system says that the device is in use, but not
    /// by whom.
    pub process_name: Option<String>,
    /// The full path of its executable.
    pub path: Option<PathBuf>,
    /// Its processes. When the system only tells the program, these are all of them.
    pub pids: Vec<u32>,
}

/// Tells which programs use the camera or the microphone now. It includes this program, if it does.
///
/// It only looks: it does not open the devices, and their light stays off.
///
/// - **Windows** tells the program, from version 10 1903 on. It is what the settings show as
///   recent activity.
/// - **macOS** tells who uses a microphone, from version 14.2 on. For the camera, and for the
///   microphone on older versions, it only tells that someone does.
/// - **Linux** tells which processes of this user have a camera open. For the microphone it tells
///   who reads the sound card, which on most desktops is PipeWire or PulseAudio in the name of
///   another program.
pub fn camera_and_microphone_use() -> Result<Vec<DeviceUse>> {
    platform::camera_and_microphone_use()
}

/// Describes a program by its processes. They are of the same program.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn describe(device: RecordingDevice, processes: &[&Process]) -> Option<DeviceUse> {
    let first = processes.first()?;
    let file = first.path.as_deref().and_then(|path| path.file_name());
    let name = file.map_or_else(
        || first.name.clone(),
        |file| file.to_string_lossy().into_owned(),
    );
    Some(DeviceUse {
        device,
        process_name: Some(name),
        path: first.path.clone(),
        pids: processes.iter().map(|process| process.pid).collect(),
    })
}

/// Describes the programs that `pids` belong to.
#[cfg(unix)]
fn by_program(device: RecordingDevice, pids: &[u32], processes: &[Process]) -> Vec<DeviceUse> {
    let mut programs: Vec<Vec<&Process>> = Vec::new();
    for process in processes.iter().filter(|p| pids.contains(&p.pid)) {
        let same = |others: &&mut Vec<&Process>| {
            others[0].path == process.path && others[0].name == process.name
        };
        match programs.iter_mut().find(same) {
            Some(program) => program.push(process),
            None => programs.push(vec![process]),
        }
    }
    programs
        .iter()
        .filter_map(|program| describe(device, program))
        .collect()
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_QWORD, RegCloseKey,
        RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    };

    use super::{DeviceUse, Process, RecordingDevice, describe, processes};
    use crate::Result;

    /// Where Windows writes down which program used what, and when.
    const RECORD: &str =
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
    /// Programs that are not from a package, by the path of their executable.
    const NOT_PACKAGED: &str = "NonPackaged";

    pub fn camera_and_microphone_use() -> Result<Vec<DeviceUse>> {
        let mut used = Vec::new();
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            for (device, name) in [
                (RecordingDevice::Camera, "webcam"),
                (RecordingDevice::Microphone, "microphone"),
            ] {
                let folder = format!(r"{RECORD}\{name}");
                used.extend(in_use(root, &folder).map(|entry| (device, entry)));
                let folder = format!(r"{folder}\{NOT_PACKAGED}");
                used.extend(in_use(root, &folder).map(|entry| (device, entry)));
            }
        }
        // Most of the time nobody uses them, and there is nothing else to look at.
        if used.is_empty() {
            return Ok(Vec::new());
        }
        let processes = processes()?;
        let mut found: Vec<DeviceUse> = Vec::new();
        for (device, entry) in used {
            let program: Vec<&Process> = processes
                .iter()
                .filter(|process| entry.is_of(process))
                .collect();
            // The record of a program that ended in a bad moment may stay open.
            found.extend(describe(device, &program).filter(|used| !found.contains(used)));
        }
        Ok(found)
    }

    /// A program that started to use a device and has not stopped, as the record says.
    pub(super) struct Entry {
        /// A path with `#` instead of `\`, or the name of the family of a package.
        pub name: String,
        /// When it started, in seconds since the Unix epoch.
        pub since: u64,
    }

    impl Entry {
        /// Whether `process` can be what the record is about.
        pub fn is_of(&self, process: &Process) -> bool {
            let Some(path) = process.path.as_deref().and_then(|path| path.to_str()) else {
                return false;
            };
            // Times are rounded down to seconds.
            if process.start_time > self.since + 1 {
                return false;
            }
            if self.name.contains('#') {
                return path.replace('\\', "#").eq_ignore_ascii_case(&self.name);
            }
            // Packages live in folders such as `Name_1.2.3_x64__publisher`, and their family is
            // `Name_publisher`.
            let Some((name, publisher)) = self.name.rsplit_once('_') else {
                return false;
            };
            let (start, end) = (format!("{name}_"), format!("_{publisher}"));
            path.split('\\').any(|folder| {
                let folder = folder.to_ascii_lowercase();
                folder.starts_with(&start.to_ascii_lowercase())
                    && folder.ends_with(&end.to_ascii_lowercase())
            })
        }
    }

    /// The programs under a key of the registry that use its device now.
    fn in_use(root: HKEY, folder: &str) -> impl Iterator<Item = Entry> {
        Key::open(root, folder)
            .into_iter()
            .flat_map(|key| key.children())
            .filter_map(|(name, start, stop)| {
                (start != 0 && stop == Some(0)).then(|| Entry {
                    name,
                    since: unix_time(start),
                })
            })
    }

    /// Converts from tenths of a microsecond since 1601.
    fn unix_time(time: u64) -> u64 {
        (time / 10_000_000).saturating_sub(11_644_473_600)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the key was opened by `Key::open` and is closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    impl Key {
        fn open(root: HKEY, path: &str) -> Option<Self> {
            let mut key = std::ptr::null_mut();
            // SAFETY: the path ends in a null, and `key` can be written.
            let status = unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ, &mut key) };
            (status == 0).then_some(Self(key))
        }

        /// The keys inside, each with when its program last started and stopped.
        fn children(&self) -> Vec<(String, u64, Option<u64>)> {
            let mut children = Vec::new();
            // The name of a key has at most 255 characters.
            let mut name = [0u16; 256];
            for index in 0.. {
                let mut length = name.len() as u32;
                // SAFETY: the buffer has the length given, and what is null is optional.
                let status = unsafe {
                    RegEnumKeyExW(
                        self.0,
                        index,
                        name.as_mut_ptr(),
                        &mut length,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                if status != 0 {
                    break;
                }
                let child = &name[..=length as usize];
                let start = self.time(child, "LastUsedTimeStart").unwrap_or(0);
                let stop = self.time(child, "LastUsedTimeStop");
                let child = String::from_utf16_lossy(&name[..length as usize]);
                children.push((child, start, stop));
            }
            children
        }

        /// Reads a time of the key inside this one whose name, which ends in a null, is `child`.
        fn time(&self, child: &[u16], value: &str) -> Option<u64> {
            let mut time = 0u64;
            let mut size = size_of::<u64>() as u32;
            // SAFETY: both names end in a null, and `time` has the size given.
            let status = unsafe {
                RegGetValueW(
                    self.0,
                    child.as_ptr(),
                    wide(value).as_ptr(),
                    RRF_RT_REG_QWORD,
                    std::ptr::null_mut(),
                    (&raw mut time).cast(),
                    &mut size,
                )
            };
            (status == 0).then_some(time)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_record() {
            // Every user of Windows has it, with one key at least: that of the other programs.
            let key = Key::open(HKEY_CURRENT_USER, &format!(r"{RECORD}\microphone"));
            if let Some(key) = key {
                assert!(key.children().iter().all(|(name, ..)| !name.is_empty()));
            }
            assert!(Key::open(HKEY_CURRENT_USER, r"Software\no such key").is_none());
            assert_eq!(unix_time(116_444_736_010_000_000), 1);
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;
    use std::path::Path;

    use super::{DeviceUse, RecordingDevice, by_program, processes};
    use crate::Result;

    pub fn camera_and_microphone_use() -> Result<Vec<DeviceUse>> {
        let cameras = with_a_camera_open(Path::new("/proc"));
        let microphones = reading_sound(Path::new("/proc/asound"));
        if cameras.is_empty() && microphones.is_empty() {
            return Ok(Vec::new());
        }
        let processes = processes()?;
        let mut found = by_program(RecordingDevice::Camera, &cameras, &processes);
        let microphones = by_program(RecordingDevice::Microphone, &microphones, &processes);
        found.extend(microphones);
        Ok(found)
    }

    fn entries(folder: &Path) -> impl Iterator<Item = fs::DirEntry> {
        fs::read_dir(folder).into_iter().flatten().flatten()
    }

    /// The processes that have a camera among their open files. The system lets a program see
    /// those of the same user.
    pub(super) fn with_a_camera_open(proc: &Path) -> Vec<u32> {
        entries(proc)
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                entries(&entry.path().join("fd"))
                    .filter_map(|file| fs::read_link(file.path()).ok())
                    .any(|file| {
                        file.as_os_str()
                            .as_encoded_bytes()
                            .starts_with(b"/dev/video")
                    })
                    .then_some(pid)
            })
            .collect()
    }

    /// The processes that are recording from a sound card.
    pub(super) fn reading_sound(sound: &Path) -> Vec<u32> {
        let named = |folder: &Path, start: &str, end: &str| -> Vec<_> {
            entries(folder)
                .filter(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with(start) && name.ends_with(end)
                })
                .map(|entry| entry.path())
                .collect()
        };
        let mut pids = Vec::new();
        for card in named(sound, "card", "") {
            // The ones that end in `c` capture sound, and those in `p` play it.
            for input in named(&card, "pcm", "c") {
                for part in named(&input, "sub", "") {
                    let status = fs::read_to_string(part.join("status")).unwrap_or_default();
                    pids.extend(recording_process(&status));
                }
            }
        }
        pids
    }

    /// Reads the state of an input of sound: who has it, if it is recording.
    pub(super) fn recording_process(status: &str) -> Option<u32> {
        let value = |name: &str| {
            status.lines().find_map(|line| {
                let (found, value) = line.split_once(':')?;
                (found.trim() == name).then(|| value.trim())
            })
        };
        (value("state")? == "RUNNING")
            .then(|| value("owner_pid")?.parse().ok())
            .flatten()
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;

    use super::{DeviceUse, RecordingDevice, by_program, processes};
    use crate::Result;

    /// What a property is called: four letters each for the property and its scope.
    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    const fn code(letters: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*letters)
    }

    /// The object that stands for the whole system, in both frameworks.
    const SYSTEM: u32 = 1;
    const DEVICES: u32 = code(b"dev#");
    const STREAMS: u32 = code(b"stm#");
    const RUNNING_SOMEWHERE: u32 = code(b"gone");
    /// From macOS 14.2 on.
    const PROCESSES: u32 = code(b"prs#");
    const PROCESS_ID: u32 = code(b"ppid");
    const PROCESS_RECORDS: u32 = code(b"piri");
    const EVERYWHERE: u32 = code(b"glob");
    const INPUT: u32 = code(b"inpt");
    const OUTPUT: u32 = code(b"outp");

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(
            object: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: *mut u32,
        ) -> i32;
        fn AudioObjectGetPropertyData(
            object: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: *mut u32,
            data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "CoreMediaIO", kind = "framework")]
    unsafe extern "C" {
        fn CMIOObjectGetPropertyDataSize(
            object: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: *mut u32,
        ) -> i32;
        fn CMIOObjectGetPropertyData(
            object: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: u32,
            used: *mut u32,
            data: *mut c_void,
        ) -> i32;
    }

    /// Reads a property of sound that is a list of 32-bit numbers, or one of them.
    fn sound(object: u32, selector: u32, scope: u32) -> Option<Vec<u32>> {
        let address = Address {
            selector,
            scope,
            element: 0,
        };
        let mut size = 0;
        // SAFETY: the buffer has the size that is given, and the system updates it with how much
        // it wrote.
        unsafe {
            let none = std::ptr::null();
            if AudioObjectGetPropertyDataSize(object, &address, 0, none, &mut size) != 0 {
                return None;
            }
            let mut values = vec![0u32; size as usize / size_of::<u32>()];
            size = size_of_val(&values[..]) as u32;
            let data = values.as_mut_ptr().cast();
            if AudioObjectGetPropertyData(object, &address, 0, none, &mut size, data) != 0 {
                return None;
            }
            values.truncate(size as usize / size_of::<u32>());
            Some(values)
        }
    }

    /// The same for a property of video.
    fn video(object: u32, selector: u32) -> Option<Vec<u32>> {
        let address = Address {
            selector,
            scope: EVERYWHERE,
            element: 0,
        };
        let (mut size, mut used) = (0, 0);
        // SAFETY: as above.
        unsafe {
            let none = std::ptr::null();
            if CMIOObjectGetPropertyDataSize(object, &address, 0, none, &mut size) != 0 {
                return None;
            }
            let mut values = vec![0u32; size as usize / size_of::<u32>()];
            size = size_of_val(&values[..]) as u32;
            let data = values.as_mut_ptr().cast();
            if CMIOObjectGetPropertyData(object, &address, 0, none, size, &mut used, data) != 0 {
                return None;
            }
            values.truncate(used as usize / size_of::<u32>());
            Some(values)
        }
    }

    fn is_on(value: Option<Vec<u32>>) -> bool {
        value.is_some_and(|value| value.first().is_some_and(|&value| value != 0))
    }

    fn by_someone(device: RecordingDevice) -> DeviceUse {
        DeviceUse {
            device,
            process_name: None,
            path: None,
            pids: Vec::new(),
        }
    }

    pub fn camera_and_microphone_use() -> Result<Vec<DeviceUse>> {
        let mut found = Vec::new();
        let cameras = video(SYSTEM, DEVICES).unwrap_or_default();
        if cameras
            .into_iter()
            .any(|camera| is_on(video(camera, RUNNING_SOMEWHERE)))
        {
            found.push(by_someone(RecordingDevice::Camera));
        }

        let microphone = RecordingDevice::Microphone;
        if let Some(clients) = sound(SYSTEM, PROCESSES, EVERYWHERE) {
            let pids: Vec<u32> = clients
                .into_iter()
                .filter(|&client| is_on(sound(client, PROCESS_RECORDS, EVERYWHERE)))
                .filter_map(|client| sound(client, PROCESS_ID, EVERYWHERE)?.first().copied())
                .collect();
            if !pids.is_empty() {
                found.extend(by_program(microphone, &pids, &processes()?));
            }
        } else {
            // A headset is on also when it only plays, so devices that do both do not tell.
            let has = |device: u32, scope: u32| {
                sound(device, STREAMS, scope).is_some_and(|streams| !streams.is_empty())
            };
            let devices = sound(SYSTEM, DEVICES, EVERYWHERE).unwrap_or_default();
            if devices.into_iter().any(|device| {
                has(device, INPUT)
                    && !has(device, OUTPUT)
                    && is_on(sound(device, RUNNING_SOMEWHERE, EVERYWHERE))
            }) {
                found.push(by_someone(microphone));
            }
        }
        Ok(found)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::DeviceUse;
    use crate::{Error, Result};

    pub fn camera_and_microphone_use() -> Result<Vec<DeviceUse>> {
        Err(Error::Unsupported(
            "the use of the camera on this operating system",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, unix))]
    fn process(pid: u32, path: &str, start_time: u64) -> Process {
        Process {
            pid,
            parent_pid: None,
            name: format!("process {pid}"),
            path: Some(path.into()),
            memory: 0,
            start_time,
            same_user: true,
        }
    }

    #[test]
    fn asks_without_failing() {
        for used in camera_and_microphone_use().unwrap() {
            assert_eq!(used.process_name.is_none(), used.pids.is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn matches_the_record_with_processes() {
        let entry = |name: &str| platform::Entry {
            name: name.to_owned(),
            since: 100,
        };
        let chrome = entry("C:#Program Files#Chrome#chrome.exe");
        assert!(chrome.is_of(&process(1, r"C:\Program Files\Chrome\Chrome.exe", 50)));
        assert!(!chrome.is_of(&process(1, r"C:\Program Files\Other\chrome.exe", 50)));
        // It started after the program of the record, which must have ended.
        assert!(!chrome.is_of(&process(1, r"C:\Program Files\Chrome\chrome.exe", 200)));

        let camera = entry("Microsoft.WindowsCamera_8wekyb3d8bbwe");
        let folder = r"C:\Program Files\WindowsApps\Microsoft.WindowsCamera_2026.1_x64__";
        let path = |publisher: &str| format!(r"{folder}{publisher}\WindowsCamera.exe");
        assert!(camera.is_of(&process(1, &path("8wekyb3d8bbwe"), 50)));
        assert!(!camera.is_of(&process(1, &path("another"), 50)));
        assert!(!camera.is_of(&process(1, r"C:\Windows\explorer.exe", 50)));
    }

    #[cfg(unix)]
    #[test]
    fn groups_processes_by_program() {
        let processes = [
            process(1, "/usr/bin/app", 0),
            process(2, "/usr/bin/other", 0),
        ];
        let found = by_program(RecordingDevice::Camera, &[1, 7], &processes);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].process_name.as_deref(), Some("app"));
        assert_eq!(found[0].pids, [1]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn finds_who_has_the_devices_on_linux() {
        let running = "state: RUNNING\nowner_pid   : 4321\ntrigger_time: 1.5\n";
        assert_eq!(platform::recording_process(running), Some(4321));
        assert_eq!(platform::recording_process("closed\n"), None);
        let paused = running.replace("RUNNING", "PREPARED");
        assert_eq!(platform::recording_process(&paused), None);

        let root = std::env::temp_dir().join(format!("deskwing-devices-{}", std::process::id()));
        for (input, status) in [
            ("pcm0c", running),
            ("pcm0p", "state: RUNNING\nowner_pid: 5\n"),
        ] {
            let folder = root.join("asound/card1").join(input).join("sub0");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("status"), status).unwrap();
        }
        assert_eq!(platform::reading_sound(&root.join("asound")), [4321]);

        for (pid, file) in [
            ("12", "/dev/video0"),
            ("13", "/dev/null"),
            ("self", "/dev/video0"),
        ] {
            let folder = root.join("proc").join(pid).join("fd");
            std::fs::create_dir_all(&folder).unwrap();
            std::os::unix::fs::symlink(file, folder.join("3")).unwrap();
        }
        assert_eq!(platform::with_a_camera_open(&root.join("proc")), [12]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
