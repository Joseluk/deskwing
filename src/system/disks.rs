//! The physical disks, as opposed to the volumes on them.

use super::DiskKind;
use crate::Result;

/// A disk of the machine, whatever volumes it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PhysicalDisk {
    /// The model, such as `Samsung SSD 990 PRO 2TB`. `None` when the disk does not say.
    pub model: Option<String>,
    /// Who made it. Many disks only say it as part of the model.
    pub vendor: Option<String>,
    /// How it stores data.
    pub kind: DiskKind,
    /// Whether it is connected through NVMe, as the fast disks of recent computers are.
    pub is_nvme: bool,
    /// Size in bytes, or 0 when it is not known, as in a card reader without a card.
    pub size: u64,
    /// Whether the disk or its medium can be taken out.
    pub removable: bool,
}

/// Lists the physical disks. It needs no special permission.
///
/// Optical drives, disk images and disks that exist only in memory are left out.
pub fn physical_disks() -> Result<Vec<PhysicalDisk>> {
    platform::physical_disks()
}

/// Cleans a text that a disk gives about itself. Empty texts become `None`.
#[allow(dead_code)]
fn tidy(text: &str) -> Option<String> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!text.is_empty()).then(|| text.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeNvme, CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
        STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
        StorageDeviceSeekPenaltyProperty,
    };

    use super::{DiskKind, PhysicalDisk, tidy};
    use crate::Result;

    /// Numbers are given out from 0, and can have gaps after a disk is unplugged.
    const HIGHEST_NUMBER: u32 = 63;

    struct Device(HANDLE);

    impl Drop for Device {
        fn drop(&mut self) {
            // SAFETY: the handle was opened by `Device::open` and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    impl Device {
        fn open(number: u32) -> Option<Self> {
            let path: Vec<u16> = format!(r"\\.\PhysicalDrive{number}")
                .encode_utf16()
                .chain([0])
                .collect();
            // SAFETY: the path ends in a null. Asking for no access lets any user open it.
            let handle = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            (handle != INVALID_HANDLE_VALUE).then_some(Self(handle))
        }

        /// Sends a request and returns how many bytes of `output` were written.
        fn ask<T>(&self, code: u32, input: Option<&T>, output: &mut [u64]) -> Option<usize> {
            let mut written = 0u32;
            // SAFETY: the sizes are those of the buffers, which outlive the call.
            let answered = unsafe {
                DeviceIoControl(
                    self.0,
                    code,
                    input.map_or(std::ptr::null(), |input| (&raw const *input).cast()),
                    input.map_or(0, |_| size_of::<T>() as u32),
                    output.as_mut_ptr().cast::<c_void>(),
                    size_of_val(output) as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            (answered != 0).then_some(written as usize)
        }

        fn property(&self, id: STORAGE_PROPERTY_ID, output: &mut [u64]) -> Option<usize> {
            let query = STORAGE_PROPERTY_QUERY {
                PropertyId: id,
                QueryType: PropertyStandardQuery,
                AdditionalParameters: [0],
            };
            self.ask(IOCTL_STORAGE_QUERY_PROPERTY, Some(&query), output)
        }
    }

    pub fn physical_disks() -> Result<Vec<PhysicalDisk>> {
        Ok((0..=HIGHEST_NUMBER)
            .filter_map(Device::open)
            .filter_map(|device| describe(&device))
            .collect())
    }

    fn describe(device: &Device) -> Option<PhysicalDisk> {
        // Numbers of eight bytes keep the buffer aligned for every structure read from it.
        let mut buffer = [0u64; 128];
        let written = device.property(StorageDeviceProperty, &mut buffer)?;
        if written < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
            return None;
        }
        // SAFETY: the buffer is aligned and the system filled at least the whole structure.
        let about = unsafe { buffer.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>().read() };
        let bytes: Vec<u8> = buffer
            .iter()
            .flat_map(|number| number.to_ne_bytes())
            .take(written)
            .collect();
        // Texts are given by their position in the buffer, and 0 means that there is none.
        let text = |offset: u32| {
            let from = bytes.get(offset as usize..).filter(|_| offset != 0)?;
            let end = from.iter().position(|&byte| byte == 0)?;
            tidy(&String::from_utf8_lossy(&from[..end]))
        };

        let mut answer = [0u64; 2];
        let seeks = device
            .property(StorageDeviceSeekPenaltyProperty, &mut answer)
            .filter(|&written| written >= size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>())
            // SAFETY: the buffer is aligned and holds the whole structure.
            .map(|_| unsafe {
                (&raw const (*answer.as_ptr().cast::<DEVICE_SEEK_PENALTY_DESCRIPTOR>())
                    .IncursSeekPenalty)
                    .cast::<u8>()
                    .read()
                    != 0
            });
        let kind = match seeks {
            Some(true) => DiskKind::Hdd,
            Some(false) => DiskKind::Ssd,
            None if about.BusType == BusTypeNvme => DiskKind::Ssd,
            None => DiskKind::Unknown,
        };

        let mut geometry = [0u64; 32];
        let size = device
            .ask::<u8>(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None, &mut geometry)
            .filter(|&written| written >= std::mem::offset_of!(DISK_GEOMETRY_EX, Data))
            // SAFETY: the buffer is aligned and the system filled the size of the disk.
            .map_or(0, |_| unsafe {
                (&raw const (*geometry.as_ptr().cast::<DISK_GEOMETRY_EX>()).DiskSize).read()
            });

        Some(PhysicalDisk {
            model: text(about.ProductIdOffset),
            // Some drivers put the name of the bus where the vendor goes.
            vendor: text(about.VendorIdOffset).filter(|vendor| vendor != "NVMe"),
            kind,
            is_nvme: about.BusType == BusTypeNvme,
            size: size.max(0) as u64,
            removable: about.RemovableMedia != 0,
        })
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;
    use std::path::Path;

    use super::{DiskKind, PhysicalDisk, tidy};
    use crate::{Error, Result};

    pub fn physical_disks() -> Result<Vec<PhysicalDisk>> {
        let entries = match fs::read_dir("/sys/block") {
            Ok(entries) => entries,
            // Some containers do not have it, and have no disks to tell about.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(Error::Os {
                    context: "list the disks",
                    source,
                });
            }
        };
        let mut names: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        names.sort();
        Ok(names.iter().filter_map(|path| describe(path)).collect())
    }

    /// Reads a disk from its folder in `/sys/block`.
    pub(super) fn describe(path: &Path) -> Option<PhysicalDisk> {
        let name = path.file_name()?.to_str()?;
        // Loops, memory disks and arrays are not backed by a device of their own.
        let optical_or_floppy = name.starts_with("sr") || name.starts_with("fd");
        // Memory cards show their boot areas as separate disks.
        let boot_area =
            name.starts_with("mmcblk") && (name.contains("boot") || name.contains("rpmb"));
        if !path.join("device").exists() || optical_or_floppy || boot_area {
            return None;
        }

        let read = |file: &str| {
            fs::read_to_string(path.join(file))
                .ok()
                .and_then(|text| tidy(&text))
        };
        Some(PhysicalDisk {
            // Memory cards give their model as a name.
            model: read("device/model").or_else(|| read("device/name")),
            // For disks behind SATA this is the name of the protocol, and others give a number.
            vendor: read("device/vendor")
                .filter(|vendor| vendor != "ATA" && !vendor.starts_with("0x")),
            kind: match read("queue/rotational").as_deref() {
                Some("0") => DiskKind::Ssd,
                Some("1") => DiskKind::Hdd,
                _ => DiskKind::Unknown,
            },
            is_nvme: name.starts_with("nvme"),
            // Always in units of 512 bytes, whatever the sectors of the disk are.
            size: read("size")
                .and_then(|text| text.parse::<u64>().ok())
                .unwrap_or(0)
                * 512,
            removable: read("removable").as_deref() == Some("1"),
        })
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_char;

    use core_foundation::base::{CFType, CFTypeRef, TCFType, kCFAllocatorDefault};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef, CFMutableDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};

    use super::{DiskKind, PhysicalDisk, tidy};
    use crate::{Error, Result};

    type IoObject = u32;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
        fn IOServiceGetMatchingServices(
            port: u32,
            matching: CFDictionaryRef,
            existing: *mut IoObject,
        ) -> i32;
        fn IOIteratorNext(iterator: IoObject) -> IoObject;
        fn IOObjectRelease(object: IoObject) -> i32;
        fn IOObjectConformsTo(object: IoObject, class: *const c_char) -> u32;
        fn IORegistryEntryGetParentEntry(
            entry: IoObject,
            plane: *const c_char,
            parent: *mut IoObject,
        ) -> i32;
        fn IORegistryEntrySearchCFProperty(
            entry: IoObject,
            plane: *const c_char,
            key: CFStringRef,
            allocator: *const std::ffi::c_void,
            options: u32,
        ) -> CFTypeRef;
    }

    const PLANE: &std::ffi::CStr = c"IOService";
    /// Look in the entry and then in what it hangs from.
    const RECURSIVELY_IN_PARENTS: u32 = 1 | 2;

    /// An object of the I/O registry that is released when dropped.
    struct Entry(IoObject);

    impl Drop for Entry {
        fn drop(&mut self) {
            // SAFETY: the object was handed over by the system and is released once.
            unsafe { IOObjectRelease(self.0) };
        }
    }

    impl Entry {
        fn property(&self, key: &str, options: u32) -> Option<CFType> {
            let key = CFString::new(key);
            // SAFETY: the entry and the key are alive, and the result belongs to the caller.
            unsafe {
                let value = IORegistryEntrySearchCFProperty(
                    self.0,
                    PLANE.as_ptr(),
                    key.as_concrete_TypeRef(),
                    kCFAllocatorDefault,
                    options,
                );
                (!value.is_null()).then(|| CFType::wrap_under_create_rule(value))
            }
        }

        fn is(&self, key: &str) -> bool {
            self.property(key, 0)
                .and_then(|value| value.downcast::<CFBoolean>())
                .is_some_and(bool::from)
        }

        /// A text inside one of the dictionaries that the hardware above this entry gives.
        fn text(&self, dictionary: &str, key: &str) -> Option<String> {
            let found = self
                .property(dictionary, RECURSIVELY_IN_PARENTS)?
                .downcast::<CFDictionary>()?;
            // SAFETY: these dictionaries have texts as keys, and the value is only used as
            // what its own type says that it is.
            let typed: CFDictionary<CFString, CFType> =
                unsafe { TCFType::wrap_under_get_rule(found.as_concrete_TypeRef()) };
            let value = typed.find(CFString::new(key))?.downcast::<CFString>()?;
            tidy(&value.to_string())
        }

        /// Whether this is the disk itself. Volumes and the containers of APFS also show up
        /// as whole disks, but do not hang from a storage driver.
        fn is_hardware(&self) -> bool {
            let mut parent = 0;
            // SAFETY: `parent` is a valid place to write, and is released by `Entry`.
            unsafe {
                if IORegistryEntryGetParentEntry(self.0, PLANE.as_ptr(), &mut parent) != 0 {
                    return false;
                }
                let parent = Entry(parent);
                IOObjectConformsTo(parent.0, c"IOBlockStorageDriver".as_ptr()) != 0
            }
        }
    }

    pub fn physical_disks() -> Result<Vec<PhysicalDisk>> {
        let mut iterator = 0;
        // SAFETY: the call takes over the dictionary, and `iterator` is released by `Entry`.
        let status = unsafe {
            let matching = IOServiceMatching(c"IOMedia".as_ptr());
            IOServiceGetMatchingServices(0, matching.cast_const(), &mut iterator)
        };
        if status != 0 {
            return Err(Error::Other(format!(
                "list the disks: IOKit error {status}"
            )));
        }
        let iterator = Entry(iterator);

        let mut disks = Vec::new();
        loop {
            // SAFETY: the iterator is alive. It gives 0 at the end.
            let entry = Entry(match unsafe { IOIteratorNext(iterator.0) } {
                0 => break,
                entry => entry,
            });
            if entry.is("Whole") && entry.is_hardware() {
                disks.extend(describe(&entry));
            }
        }
        Ok(disks)
    }

    fn describe(entry: &Entry) -> Option<PhysicalDisk> {
        // A mounted disk image says that it is a file.
        let place = entry.text("Protocol Characteristics", "Physical Interconnect Location");
        if place.as_deref() == Some("File") {
            return None;
        }
        // SAFETY: the object is alive.
        let optical = unsafe {
            [c"IOCDMedia", c"IODVDMedia", c"IOBDMedia"]
                .iter()
                .any(|class| IOObjectConformsTo(entry.0, class.as_ptr()) != 0)
        };
        if optical {
            return None;
        }

        Some(PhysicalDisk {
            model: entry.text("Device Characteristics", "Product Name"),
            vendor: entry.text("Device Characteristics", "Vendor Name"),
            kind: match entry
                .text("Device Characteristics", "Medium Type")
                .as_deref()
            {
                Some("Solid State") => DiskKind::Ssd,
                Some("Rotational") => DiskKind::Hdd,
                _ => DiskKind::Unknown,
            },
            // The disks inside a Mac speak NVMe over one of these.
            is_nvme: entry
                .text("Protocol Characteristics", "Physical Interconnect")
                .is_some_and(|name| ["PCI-Express", "Apple Fabric"].contains(&name.as_str())),
            size: entry
                .property("Size", 0)
                .and_then(|value| value.downcast::<CFNumber>())
                .and_then(|size| size.to_i64())
                .map_or(0, |size| size.max(0) as u64),
            removable: entry.is("Removable") || entry.is("Ejectable"),
        })
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::PhysicalDisk;
    use crate::{Error, Result};

    pub fn physical_disks() -> Result<Vec<PhysicalDisk>> {
        Err(Error::Unsupported(
            "physical disks on this operating system",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_disk_that_the_system_runs_from() {
        let disks = physical_disks().unwrap();
        // A container may see no disks. Everything else runs from one.
        if !cfg!(target_os = "linux") {
            assert!(!disks.is_empty());
        }
        for disk in &disks {
            // The disk of a virtual machine may have no name, except on Windows.
            assert!(disk.model.is_some() || cfg!(not(windows)), "{disk:?}");
            assert!(disk.size > 0 || disk.removable, "{disk:?}");
        }
    }

    #[test]
    fn cleans_what_disks_say_about_themselves() {
        assert_eq!(
            tidy("  WDC   WD10EZEX \0\0"),
            Some("WDC WD10EZEX".to_owned())
        );
        assert_eq!(tidy(" \0"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_disks_from_sysfs() {
        let root = std::env::temp_dir().join(format!("deskwing-disks-{}", std::process::id()));
        let disk = |name: &str, files: &[(&str, &str)]| {
            let path = root.join(name);
            std::fs::create_dir_all(path.join("queue")).unwrap();
            for (file, text) in files {
                std::fs::create_dir_all(path.join(file).parent().unwrap()).unwrap();
                std::fs::write(path.join(file), text).unwrap();
            }
            platform::describe(&path)
        };

        let sata = disk(
            "sda",
            &[
                ("device/model", "WDC WD10EZEX-08 \n"),
                ("device/vendor", "ATA     \n"),
                ("queue/rotational", "1\n"),
                ("size", "1953525168\n"),
                ("removable", "0\n"),
            ],
        );
        let expected = PhysicalDisk {
            model: Some("WDC WD10EZEX-08".to_owned()),
            vendor: None,
            kind: DiskKind::Hdd,
            is_nvme: false,
            size: 1_000_204_886_016,
            removable: false,
        };
        assert_eq!(sata, Some(expected));

        let virtual_disk = disk("vda", &[("device/vendor", "0x1af4\n"), ("size", "8\n")]);
        let virtual_disk = virtual_disk.unwrap();
        assert_eq!((virtual_disk.model, virtual_disk.vendor), (None, None));
        let nvme = disk("nvme0n1", &[("device/model", "Fast\n"), ("size", "8\n")]);
        assert!(nvme.unwrap().is_nvme);
        assert_eq!(disk("loop0", &[("size", "8\n")]), None);
        assert_eq!(disk("sr0", &[("device/model", "DVD\n")]), None);
        assert_eq!(disk("mmcblk0boot0", &[("device/name", "x\n")]), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
