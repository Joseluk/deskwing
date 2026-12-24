//! Windows on GNOME, told by the extension that comes with deskwing, for those who installed it.

use serde_json::Value;
use zbus::Connection;

use super::super::Window;
use super::kwin::describe;
use crate::Result;
use crate::wayland::bus;
use crate::x11::OrOther;

const SERVICE: &str = "io.github.joseluk.Deskwing";
const PATH: &str = "/io/github/joseluk/Deskwing";
const INTERFACE: &str = "io.github.joseluk.Deskwing.Windows";

/// Whether the extension is installed and on. GNOME stops it while the screen is locked.
pub fn is_running(session: &Connection) -> bool {
    bus::has_owner(session, SERVICE)
}

fn ask() -> Result<Value> {
    let reply = bus::call(&bus::session()?, SERVICE, PATH, INTERFACE, "List", &()).or_other()?;
    let body = reply.body();
    serde_json::from_str(body.deserialize().or_other()?).or_other()
}

pub fn active() -> Result<Option<Window>> {
    Ok(describe(&ask()?["active"]))
}

pub fn open() -> Result<Vec<Window>> {
    let answer = ask()?;
    let windows = answer["open"].as_array().into_iter().flatten();
    Ok(windows.filter_map(describe).collect())
}

#[cfg(feature = "events")]
pub fn watch(mut report: impl FnMut(Option<Window>) + Send + 'static) -> Result<crate::Listener> {
    use std::sync::mpsc;

    let (sender, news) = mpsc::channel();
    let changes = sender.clone();
    let inbox = bus::Inbox::open(None, move |message| {
        let ours = message.message_type() == zbus::message::Type::Signal
            && message
                .header()
                .member()
                .is_some_and(|name| *name == "Changed");
        if ours
            && let Ok(text) = message.body().deserialize::<&str>()
            && let Ok(active) = serde_json::from_str::<Value>(text)
        {
            let _ = changes.send(Some(describe(&active)));
        }
    })?;
    inbox.subscribe(&format!(
        "type='signal',sender='{SERVICE}',interface='{INTERFACE}',member='Changed'"
    ))?;
    // It subscribed before it asks, so that nothing is lost in between.
    let _ = sender.send(Some(active()?));

    crate::Listener::spawn("deskwing-windows", move |ready| {
        let stop: crate::listener::Stop = Box::new(move || {
            let _ = sender.send(None);
        });
        if ready.send(Ok(stop)).is_ok() {
            while let Ok(Some(window)) = news.recv() {
                report(window);
            }
        }
        drop(inbox);
    })
}
