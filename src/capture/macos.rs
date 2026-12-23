//! Screen capture through xcap, which uses the capture frameworks of macOS.

use super::{Frame, Monitor};
use crate::{Error, Result};

pub fn monitors() -> Result<Vec<Monitor>> {
    xcap::Monitor::all()
        .map_err(Error::other)?
        .iter()
        .map(describe)
        .collect()
}

fn describe(monitor: &xcap::Monitor) -> Result<Monitor> {
    let read = || -> xcap::XCapResult<Monitor> {
        let scale_factor = monitor.scale_factor()?;
        // The system gives sizes in points. A capture has one pixel per point times the scale.
        let pixels = |points: u32| (points as f32 * scale_factor).round() as u32;
        Ok(Monitor {
            id: 0,
            name: monitor.name()?,
            x: monitor.x()?,
            y: monitor.y()?,
            width: pixels(monitor.width()?),
            height: pixels(monitor.height()?),
            scale_factor,
            is_primary: monitor.is_primary()?,
        })
    };
    read().map_err(Error::other)
}

pub fn capture(monitor: &Monitor) -> Result<Frame> {
    let all = xcap::Monitor::all().map_err(Error::other)?;
    let found = all
        .iter()
        .find(|candidate| {
            candidate.name().is_ok_and(|name| name == monitor.name)
                && candidate.x().is_ok_and(|x| x == monitor.x)
                && candidate.y().is_ok_and(|y| y == monitor.y)
        })
        .ok_or_else(|| Error::Other("the monitor is no longer connected".into()))?;

    let image = found.capture_image().map_err(Error::other)?;
    Frame::from_rgba(image.width(), image.height(), image.into_raw())
}
