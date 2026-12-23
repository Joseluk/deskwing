//! Saves one JPEG of the whole desktop.
//!
//! ```sh
//! cargo run --release --example screenshot -- desktop.jpg
//! ```

use std::time::Instant;

use deskwing::capture;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "desktop.jpg".to_owned());

    let start = Instant::now();
    let frames = capture::capture_all()?;
    let captured = start.elapsed();

    let desktop = capture::stitch(&frames)?.fit_width(1920)?;
    let jpeg = desktop.encode_jpeg(85)?;
    let total = start.elapsed();

    std::fs::write(&path, &jpeg)?;
    println!(
        "{} monitor(s) -> {}x{}, {} KiB, in {:.1?} (capture {:.1?})",
        frames.len(),
        desktop.width(),
        desktop.height(),
        jpeg.len() / 1024,
        total,
        captured
    );
    println!("saved {path}");
    Ok(())
}
