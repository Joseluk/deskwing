//! Prints what deskwing can tell about this machine and its desktop.
//!
//! ```sh
//! cargo run --example overview
//! ```

use deskwing::{capture, system, windows};

fn main() -> deskwing::Result<()> {
    let os = system::os()?;
    let cpu = system::cpu()?;
    let memory = system::memory()?;
    let machine = system::machine()?;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    println!("system    {} ({})", os.long_version, os.arch);
    println!(
        "processor {} ({} logical cores)",
        cpu.brand, cpu.logical_cores
    );
    println!(
        "memory    {:.1} of {:.1} GiB in use",
        memory.used as f64 / GIB,
        memory.total as f64 / GIB
    );
    println!(
        "machine   {} {}{}",
        machine.manufacturer.as_deref().unwrap_or("unknown"),
        machine.model.as_deref().unwrap_or(""),
        if machine.is_virtual { " (virtual)" } else { "" }
    );
    for disk in system::physical_disks()? {
        println!(
            "disk      {} ({:?}, {:.0} GiB)",
            disk.model.as_deref().unwrap_or("unknown"),
            disk.kind,
            disk.size as f64 / GIB
        );
    }
    println!("processes {}", system::processes()?.len());
    for used in system::camera_and_microphone_use()? {
        let who = used.process_name.as_deref().unwrap_or("someone");
        println!("in use    {:?} by {who} {:?}", used.device, used.pids);
    }
    println!("remote    {:?}", system::is_remote_session());
    for tool in system::remote_tools()? {
        println!("remote    {} {:?}", tool.name, tool.pids);
    }

    for monitor in capture::monitors()? {
        println!(
            "monitor   {} {}x{} at {},{} (x{})",
            monitor.name, monitor.width, monitor.height, monitor.x, monitor.y, monitor.scale_factor
        );
    }

    match windows::active()? {
        Some(window) => println!("in front  {} - {}", window.process_name, window.title),
        None => println!("in front  nothing"),
    }
    for window in windows::open()? {
        println!(
            "window    {:>6} {} - {}",
            window.pid, window.process_name, window.title
        );
    }
    for window in windows::hidden_from_capture().unwrap_or_default() {
        println!(
            "hidden    {:>6} {} - {} {:?}",
            window.pid, window.process_name, window.title, window.bounds
        );
    }
    Ok(())
}
