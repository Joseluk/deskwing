//! Reports shortcuts, clipboard changes and the active window for a while.
//!
//! ```sh
//! cargo run --example watch -- 30
//! ```
//!
//! The argument is how many seconds to watch for. Copy something, switch windows or press
//! a paste or screenshot shortcut to see events.

use std::time::Duration;

use deskwing::events::{self, Event};
use deskwing::input::{self, Shortcut};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|text| text.parse().ok())
        .unwrap_or(30);

    let shortcuts: Vec<Shortcut> = ["CmdOrCtrl+V", "CmdOrCtrl+C", "Meta+Shift+S", "PrintScreen"]
        .iter()
        .map(|text| text.parse())
        .collect::<Result<_, _>>()?;

    let keys = input::on_shortcut(shortcuts, |shortcut, _index| {
        println!("shortcut  {shortcut}")
    })?;
    let desktop = events::listen(events::Options::default(), |event| match event {
        Event::Clipboard(content) => println!(
            "clipboard text={} image={} files={}",
            content.text, content.image, content.files
        ),
        Event::ActiveWindow(window) => {
            println!("window    {} - {}", window.process_name, window.title);
        }
        _ => {}
    })?;

    println!("watching for {seconds} s");
    std::thread::sleep(Duration::from_secs(seconds));
    keys.stop();
    desktop.stop();
    Ok(())
}
