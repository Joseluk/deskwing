//! Signs that someone may see or use this session from another computer.

use super::{Process, processes};
use crate::Result;

/// A program that lets someone see or control this computer from another one, and that is running.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RemoteTool {
    /// The name of the program, such as `TeamViewer`.
    pub name: &'static str,
    /// Its processes.
    pub pids: Vec<u32>,
}

/// Programs, and the names of their processes in lower case and without `.exe`. A name that ends
/// in `*` stands for all that start like it. Programs that only look at other computers are not
/// here, and neither are meetings. Most of the names come from <https://lolrmm.io>.
const TOOLS: &[(&str, &[&str])] = &[
    ("AeroAdmin", &["aeroadmin"]),
    ("Alpemix", &["alpemix*"]),
    ("Ammyy Admin", &["ammyy_admin", "aa_v*"]),
    ("AnyDesk", &["anydesk", "anydesk-*"]),
    ("AnyViewer", &["anyviewer"]),
    ("BeyondTrust", &["bomgar-scc*"]),
    (
        "Chrome Remote Desktop",
        &[
            "remoting_host",
            "remoting_me2me_host*",
            "chrome-remote-desktop*",
        ],
    ),
    ("Distant Desktop", &["distant-desktop"]),
    ("DWService", &["dwagent", "dwagsvc"]),
    ("Getscreen.me", &["getscreen*"]),
    ("GoToMyPC", &["g2svc", "g2comm"]),
    ("HopToDesk", &["hoptodesk*"]),
    ("Iperius Remote", &["iperiusremote"]),
    ("ISL Light", &["isllight*", "islalwaysonmonitor"]),
    ("Jump Desktop", &["jumpconnect", "jumpservice"]),
    ("KDE Desktop Sharing", &["krfb"]),
    ("LogMeIn", &["logmein", "lmiguardiansvc", "lmi_rescue*"]),
    ("MeshCentral", &["meshagent*"]),
    ("Mikogo", &["mikogo*"]),
    ("NoMachine", &["nxserver*", "nxservice*", "nxd"]),
    ("Parsec", &["parsecd"]),
    ("Quick Assist", &["quickassist"]),
    ("Radmin Server", &["rserver3"]),
    ("Remote Utilities", &["rutserv"]),
    ("RemotePC", &["remotepchost", "remotepcservice"]),
    ("RustDesk", &["rustdesk*"]),
    (
        "ScreenConnect",
        &["screenconnect.*", "connectwisecontrol.*"],
    ),
    (
        "Splashtop",
        &["srserver", "splashtopsos", "splashtop_streamer*"],
    ),
    ("Sunlogin", &["sunlogin*"]),
    ("Supremo", &["supremo", "supremosystem", "supremoservice"]),
    ("TeamViewer", &["teamviewer*"]),
    ("ToDesk", &["todesk*"]),
    ("UltraViewer", &["ultraviewer*"]),
    (
        "VNC server",
        &[
            "winvnc*",
            "vncserver*",
            "tvnserver",
            "x11vnc",
            "x0vncserver",
            "wayvnc",
        ],
    ),
    ("Windows Remote Assistance", &["msra"]),
    ("Zoho Assist", &["zohours*", "za_access", "za_connect"]),
];

/// Finds programs that let someone see or control this computer from another one.
///
/// A program that is found is running, and no more than that: many of them always run once they are
/// installed, also when nobody is connected. It is found by the name of its process, so one that
/// was given another name is missed.
pub fn remote_tools() -> Result<Vec<RemoteTool>> {
    Ok(remote_tools_among(&processes()?))
}

/// Like [`remote_tools`], with processes that were listed already.
pub fn remote_tools_among(processes: &[Process]) -> Vec<RemoteTool> {
    let mut found: Vec<RemoteTool> = Vec::new();
    for process in processes {
        // Linux cuts the names of processes at 15 characters, but not those of files.
        let file = process.path.as_deref().and_then(|path| path.file_name());
        let named = [file.and_then(|file| file.to_str()), Some(&*process.name)]
            .into_iter()
            .flatten()
            .find_map(tool_called);
        let Some(name) = named else { continue };
        match found.iter_mut().find(|tool| tool.name == name) {
            Some(tool) => tool.pids.push(process.pid),
            None => found.push(RemoteTool {
                name,
                pids: vec![process.pid],
            }),
        }
    }
    found.sort_unstable_by_key(|tool| tool.name);
    found
}

/// The program whose process has this name.
fn tool_called(process: &str) -> Option<&'static str> {
    let process = process.to_ascii_lowercase();
    let process = process.strip_suffix(".exe").unwrap_or(&process);
    let matches = |pattern: &&str| match pattern.strip_suffix('*') {
        Some(start) => process.starts_with(start),
        None => process == *pattern,
    };
    TOOLS
        .iter()
        .find(|(_, patterns)| patterns.iter().any(|pattern| matches(pattern)))
        .map(|(name, _)| *name)
}

/// Whether this session is shown on another computer, as with Remote Desktop. `None` when the
/// system does not tell.
///
/// - **Windows** tells about Remote Desktop, and about what works like it.
/// - **Linux** tells when the session began from another computer, as with xrdp or SSH.
/// - **macOS** tells only about SSH. Someone who shares the screen uses the same session.
///
/// Programs with a way of their own, such as TeamViewer, share a local session. For those, see
/// [`remote_tools`].
pub fn is_remote_session() -> Option<bool> {
    platform::is_remote_session()
}

/// Whether this program was started through SSH, or by xrdp.
#[cfg(unix)]
fn began_elsewhere() -> bool {
    ["SSH_CONNECTION", "SSH_TTY", "XRDP_SESSION"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTSClientProtocolType, WTSFreeMemory, WTSQuerySessionInformationW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_REMOTECONTROL, SM_REMOTESESSION,
    };

    pub fn is_remote_session() -> Option<bool> {
        // SAFETY: the calls take no pointers.
        let told = unsafe {
            GetSystemMetrics(SM_REMOTESESSION) != 0 || GetSystemMetrics(SM_REMOTECONTROL) != 0
        };
        // Sessions that draw with a graphics card of the server can say that they are local, but
        // not that they came through no protocol.
        Some(told || protocol().is_some_and(|protocol| protocol != 0))
    }

    /// How the session is shown: 0 on the screen of this computer, 2 through Remote Desktop.
    fn protocol() -> Option<u16> {
        let mut answer = std::ptr::null_mut();
        let mut length = 0;
        // SAFETY: the system allocates the answer, which is read within its length and released.
        unsafe {
            let asked = WTSQuerySessionInformationW(
                std::ptr::null_mut(),
                WTS_CURRENT_SESSION,
                WTSClientProtocolType,
                &mut answer,
                &mut length,
            );
            if asked == 0 || answer.is_null() {
                return None;
            }
            let protocol = (length as usize >= size_of::<u16>()).then(|| *answer);
            WTSFreeMemory(answer.cast());
            protocol
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    pub fn is_remote_session() -> Option<bool> {
        if super::began_elsewhere() {
            return Some(true);
        }
        // What systemd knows about the session. Without systemd there is no such file.
        let session = std::env::var("XDG_SESSION_ID").ok()?;
        let session = std::fs::read_to_string(format!("/run/systemd/sessions/{session}")).ok()?;
        super::says_remote(&session)
    }
}

/// Reads what systemd wrote about a session.
#[cfg(any(target_os = "linux", test))]
fn says_remote(session: &str) -> Option<bool> {
    let value = session
        .lines()
        .find_map(|line| line.strip_prefix("REMOTE="))?;
    Some(value.trim() == "1")
}

#[cfg(target_os = "macos")]
mod platform {
    pub fn is_remote_session() -> Option<bool> {
        super::began_elsewhere().then_some(true)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    pub fn is_remote_session() -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_programs_by_their_processes() {
        assert_eq!(tool_called("TeamViewer_Service.exe"), Some("TeamViewer"));
        assert_eq!(tool_called("AnyDesk.exe"), Some("AnyDesk"));
        assert_eq!(tool_called("anydesk-1a2b.exe"), Some("AnyDesk"));
        assert_eq!(tool_called("x11vnc"), Some("VNC server"));
        assert_eq!(
            tool_called("ScreenConnect.ClientService.exe"),
            Some("ScreenConnect")
        );
        // Looking at other computers is not being looked at.
        for other in ["mstsc.exe", "vncviewer.exe", "explorer.exe", "anydeskt", ""] {
            assert_eq!(tool_called(other), None, "{other}");
        }
    }

    #[test]
    fn the_names_are_written_as_they_are_compared() {
        for (tool, patterns) in TOOLS {
            for pattern in *patterns {
                let start = pattern.strip_suffix('*').unwrap_or(pattern);
                assert!(
                    start.len() >= 3 && !start.contains('*'),
                    "{tool}: {pattern}"
                );
                assert_eq!(*pattern, pattern.to_ascii_lowercase());
                assert!(!pattern.ends_with(".exe"), "{tool}: {pattern}");
                assert_eq!(tool_called(start), Some(*tool), "{pattern}");
            }
        }
        assert!(TOOLS.is_sorted_by_key(|(name, _)| name.to_ascii_lowercase()));
    }

    #[test]
    fn groups_the_processes_of_a_program() {
        let process = |pid, name: &str, path: Option<&str>| Process {
            pid,
            parent_pid: None,
            name: name.to_owned(),
            path: path.map(Into::into),
            memory: 0,
            start_time: 0,
            same_user: true,
        };
        let found = remote_tools_among(&[
            process(1, "TeamViewer.exe", None),
            process(2, "bash", Some("/usr/bin/bash")),
            process(
                3,
                "teamviewer_desk",
                Some("/opt/teamviewer/teamviewer_desktop"),
            ),
            // The name of a process is cut on Linux, and that of its file is not.
            process(
                4,
                "chrome-remote-d",
                Some("/opt/x/chrome-remote-desktop-host"),
            ),
        ]);
        let found: Vec<_> = found
            .iter()
            .map(|tool| (tool.name, &tool.pids[..]))
            .collect();
        assert_eq!(
            found,
            [("Chrome Remote Desktop", &[4][..]), ("TeamViewer", &[1, 3])]
        );
    }

    #[test]
    fn reads_what_systemd_says() {
        assert_eq!(says_remote("UID=1000\nREMOTE=1\nTYPE=x11\n"), Some(true));
        assert_eq!(says_remote("REMOTE=0\nREMOTE_HOST=x\n"), Some(false));
        assert_eq!(says_remote("REMOTE_HOST=x\n"), None);
    }

    #[test]
    fn asks_about_the_session() {
        assert!(is_remote_session().is_some() || cfg!(not(windows)));
    }
}
