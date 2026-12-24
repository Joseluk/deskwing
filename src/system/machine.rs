use crate::Result;

/// The computer the program runs on, and whether it is a virtual machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    /// Who made the computer, as its firmware says.
    pub manufacturer: Option<String>,
    /// The model, as its firmware says.
    pub model: Option<String>,
    /// The hypervisor that the processor reports, such as `VMware`, `KVM` or `Hyper-V`.
    ///
    /// Windows runs on top of Hyper-V on physical machines too when virtualization-based
    /// security is on, so `Hyper-V` alone does not mean that this is a virtual machine:
    /// see [`is_virtual`](Self::is_virtual).
    pub hypervisor: Option<String>,
    /// Whether this looks like a virtual machine.
    pub is_virtual: bool,
}

/// Describes the machine and tells whether it looks like a virtual one.
///
/// The answer comes from the firmware's own description of the machine and from the
/// hypervisor signature of the processor. Under Hyper-V, the processor also tells the
/// physical machine from its guests. A virtual machine that hides all of it is not detected.
pub fn machine() -> Result<Machine> {
    let (manufacturer, model) = firmware_identity();
    let hypervisor = cpu_hypervisor();

    let described_as_virtual = [&manufacturer, &model]
        .into_iter()
        .flatten()
        .any(|text| names_a_virtual_machine(text));
    let is_virtual = described_as_virtual
        || system_says_virtual()
        || match hypervisor.as_deref() {
            Some(HYPER_V) => is_hyper_v_guest(),
            name => name.is_some(),
        };

    Ok(Machine {
        manufacturer,
        model,
        hypervisor,
        is_virtual,
    })
}

const HYPER_V: &str = "Hyper-V";

/// Words that the firmware of virtual machines puts in its manufacturer or model.
const VIRTUAL_MARKERS: &[&str] = &[
    "vmware",
    "virtualbox",
    "innotek",
    "qemu",
    "kvm",
    "xen",
    "parallels",
    "bochs",
    "bhyve",
    "virtual machine",
    "hvm domu",
    "openstack",
    "google compute engine",
    "amazon ec2",
];

fn names_a_virtual_machine(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    VIRTUAL_MARKERS.iter().any(|marker| text.contains(marker))
}

/// Cleans a firmware string. Empty and placeholder values become `None`.
fn tidy(text: &str) -> Option<String> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    let placeholder = [
        "",
        "to be filled by o.e.m.",
        "system manufacturer",
        "system product name",
    ]
    .contains(&text.to_ascii_lowercase().as_str());
    (!placeholder).then(|| text.to_owned())
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn cpu_hypervisor() -> Option<String> {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid;

    // Bit 31 of ECX in leaf 1 is set when the processor runs under a hypervisor.
    if __cpuid(1).ecx & (1 << 31) == 0 {
        return None;
    }
    // Leaf 0x4000_0000 holds the 12-byte signature of the hypervisor.
    let leaf = __cpuid(0x4000_0000);
    let mut signature = [0u8; 12];
    signature[0..4].copy_from_slice(&leaf.ebx.to_le_bytes());
    signature[4..8].copy_from_slice(&leaf.ecx.to_le_bytes());
    signature[8..12].copy_from_slice(&leaf.edx.to_le_bytes());
    let signature = String::from_utf8_lossy(&signature);
    let signature = signature.trim_matches(|c: char| c == '\0' || c.is_whitespace());

    let name = match signature {
        "VMwareVMware" => "VMware",
        "VBoxVBoxVBox" => "VirtualBox",
        "KVMKVMKVM" => "KVM",
        "TCGTCGTCGTCG" => "QEMU",
        "XenVMMXenVMM" => "Xen",
        "Microsoft Hv" => HYPER_V,
        "prl hyperv" | "lrpepyh vr" => "Parallels",
        "bhyve bhyve" => "bhyve",
        "ACRNACRNACRN" => "ACRN",
        "QNXQVMBSQG" => "QNX",
        "" => "unknown",
        other => other,
    };
    Some(name.to_owned())
}

/// Whether the system is a guest of Hyper-V, and not the one that manages it.
///
/// A Windows with virtualization-based security, or with Hyper-V, is itself a partition of
/// the hypervisor. It is the only one that may create others and manage the processors.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn is_hyper_v_guest() -> bool {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid;

    /// Leaf with the privileges of the partition. EBX has the high half.
    const PRIVILEGES: u32 = 0x4000_0003;
    const CREATE_PARTITIONS: u32 = 1;
    const CPU_MANAGEMENT: u32 = 1 << 12;

    __cpuid(0x4000_0000).eax >= PRIVILEGES
        && __cpuid(PRIVILEGES).ebx & (CREATE_PARTITIONS | CPU_MANAGEMENT) == 0
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn cpu_hypervisor() -> Option<String> {
    None
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn is_hyper_v_guest() -> bool {
    false
}

#[cfg(windows)]
fn firmware_identity() -> (Option<String>, Option<String>) {
    (
        bios_value("SystemManufacturer"),
        bios_value("SystemProductName"),
    )
}

/// Reads a string that Windows copies from the firmware into the registry at boot.
#[cfg(windows)]
fn bios_value(name: &str) -> Option<String> {
    registry_text(r"HARDWARE\DESCRIPTION\System\BIOS", name)
}

/// Reads a text of the registry of the machine.
#[cfg(windows)]
pub(super) fn registry_text(key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(key);
    let name = wide(name);
    let mut buffer = [0u16; 256];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the strings end in a null, and `size` is the size of `buffer` in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let length = (size as usize / 2).min(buffer.len());
    tidy(&String::from_utf16_lossy(&buffer[..length]))
}

#[cfg(target_os = "linux")]
fn firmware_identity() -> (Option<String>, Option<String>) {
    let read = |file: &str| {
        std::fs::read_to_string(format!("/sys/class/dmi/id/{file}"))
            .ok()
            .and_then(|text| tidy(&text))
    };
    (read("sys_vendor"), read("product_name"))
}

#[cfg(target_os = "macos")]
fn firmware_identity() -> (Option<String>, Option<String>) {
    (Some("Apple Inc.".to_owned()), sysctl_string(c"hw.model"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn firmware_identity() -> (Option<String>, Option<String>) {
    (None, None)
}

/// macOS says outright whether it runs under a hypervisor.
#[cfg(target_os = "macos")]
fn system_says_virtual() -> bool {
    let mut value: libc::c_int = 0;
    let mut size = size_of::<libc::c_int>();
    // SAFETY: `value` and `size` describe a buffer of the size that this key writes.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.hv_vmm_present".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    status == 0 && value != 0
}

#[cfg(not(target_os = "macos"))]
fn system_says_virtual() -> bool {
    false
}

#[cfg(target_os = "macos")]
fn sysctl_string(name: &std::ffi::CStr) -> Option<String> {
    let mut buffer = [0u8; 128];
    let mut size = buffer.len();
    // SAFETY: `size` is the size of `buffer`, and the system writes at most that much.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    tidy(&String::from_utf8_lossy(&buffer[..size.min(buffer.len())]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_virtual_machines_by_their_firmware() {
        assert!(names_a_virtual_machine("VMware, Inc."));
        assert!(names_a_virtual_machine("innotek GmbH"));
        assert!(names_a_virtual_machine("Virtual Machine"));
        assert!(!names_a_virtual_machine("Dell Inc."));
        assert!(!names_a_virtual_machine("MacBookPro18,3"));
    }

    #[test]
    fn drops_placeholders() {
        assert_eq!(tidy("  LENOVO\0"), Some("LENOVO".to_owned()));
        assert_eq!(tidy("To Be Filled By O.E.M."), None);
        assert_eq!(tidy(""), None);
    }

    #[test]
    fn describes_this_machine() {
        let machine = machine().unwrap();
        if machine
            .hypervisor
            .as_deref()
            .is_some_and(|name| name != HYPER_V)
        {
            assert!(machine.is_virtual);
        }
        // A Linux under Hyper-V, such as WSL or a server of Azure, is a guest.
        if cfg!(target_os = "linux") && machine.hypervisor.as_deref() == Some(HYPER_V) {
            assert!(machine.is_virtual);
        }
    }
}
