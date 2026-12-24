//! Windows on GNOME, and on any other desktop that does not tell which there are.
//!
//! Two sources together see them. XWayland knows the windows of the applications that use X11.
//! The others describe themselves to the accessibility service, AT-SPI, which is there for
//! screen readers. GTK applications always do. Browsers, Electron and Qt only do while the
//! accessibility of the desktop is switched on.

use std::sync::Mutex;

use zbus::{Connection, OwnedObjectPath, OwnedVariant, block_on};

use super::super::Window;
use super::super::platform::Desktop as XDesktop;
use super::{number_of, window};
use crate::Result;
use crate::wayland::bus;
use crate::x11::{OrOther, connect_any};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

/// What the service calls the windows that the user switches to: alerts, choosers of colors,
/// dialogs, choosers of files and fonts, and frames. Menus and tooltips have other names.
const WINDOW_ROLES: [u32; 6] = [2, 9, 16, 19, 22, 23];
/// The bit of the state of the window that has the keyboard.
const ACTIVE: u32 = 1 << 1;

/// Programs that describe windows that are not theirs, or that are part of the desktop.
const NOT_APPLICATIONS: [&str; 3] = ["gnome-shell", "mutter-x11-frames", "gjs"];

/// Something that the service describes: who has it, and where.
type Object = (String, OwnedObjectPath);

fn status(session: &Connection) -> Option<bool> {
    let service = "org.a11y.Bus";
    let interface = "org.a11y.Status";
    let value = bus::property(session, service, "/org/a11y/bus", interface, "IsEnabled")?;
    bool::try_from(value).ok()
}

/// Whether every application describes itself.
pub fn is_enabled() -> bool {
    bus::session().is_ok_and(|session| status(&session) == Some(true))
}

/// Switches the accessibility of the desktop on.
pub fn enable() -> bool {
    let Ok(session) = bus::session() else {
        return false;
    };
    let properties = "org.freedesktop.DBus.Properties";
    let on = zbus::Variant::from(true);
    let body = &("org.a11y.Status", "IsEnabled", on);
    let path = "/org/a11y/bus";
    let _ = bus::call(&session, "org.a11y.Bus", path, properties, "Set", body);
    status(&session) == Some(true)
}

/// Where the bus of the accessibility service listens.
fn address() -> Result<String> {
    let name = "org.a11y.Bus";
    bus::call(
        &bus::session()?,
        name,
        "/org/a11y/bus",
        name,
        "GetAddress",
        &(),
    )
    .and_then(|reply| reply.body().deserialize::<String>())
    .or_other()
}

fn service() -> Result<Connection> {
    static SHARED: Mutex<Option<Connection>> = Mutex::new(None);
    bus::shared(&SHARED, || bus::open(Some(&address()?)))
}

/// A window that an application describes.
struct Described {
    object: Object,
    active: bool,
    app_name: Option<String>,
    pid: u32,
}

impl Described {
    fn title(&self, conn: &Connection) -> String {
        name_of(conn, &self.object).unwrap_or_default()
    }

    fn window(&self, conn: &Connection) -> Window {
        let id = number_of((&self.object.0, self.object.1.as_str()));
        window(id, self.title(conn), self.pid, self.app_name.clone())
    }

    /// Whether it still has the keyboard.
    #[cfg(feature = "events")]
    fn is_active(&self, conn: &Connection) -> bool {
        state_of(conn, &self.object) & ACTIVE != 0
    }
}

fn name_of(conn: &Connection, (owner, path): &Object) -> Option<String> {
    let name: OwnedVariant = bus::property(conn, owner, path.as_str(), ACCESSIBLE, "Name")?;
    String::try_from(name).ok()
}

#[cfg(feature = "events")]
fn state_of(conn: &Connection, (owner, path): &Object) -> u32 {
    bus::call(conn, owner, path.as_str(), ACCESSIBLE, "GetState", &())
        .and_then(|reply| reply.body().deserialize::<Vec<u32>>())
        .ok()
        .and_then(|words| words.first().copied())
        .unwrap_or(0)
}

/// The windows that applications describe.
///
/// Applications answer from the thread that draws. If this program called from its own, it would
/// wait for itself, so it leaves its windows out unless `own` says that this is another thread.
fn described(conn: &Connection, own: bool) -> Result<Vec<Described>> {
    let applications: Vec<Object> = bus::call(conn, REGISTRY, ROOT, ACCESSIBLE, "GetChildren", &())
        .and_then(|reply| reply.body().deserialize())
        .or_other()?;
    // Every application is asked at once, so that a slow one delays the answer, but only once.
    let asked = applications
        .iter()
        .map(|application| ask(conn, application, own));
    Ok(block_on(together(asked.collect()))
        .into_iter()
        .flatten()
        .collect())
}

/// Asks one application about its windows. An application that fails has none.
async fn ask(conn: &Connection, (owner, root): &Object, own: bool) -> Vec<Described> {
    let found = async {
        let bus = "org.freedesktop.DBus";
        let pid: u32 = conn
            .call_method(
                Some(bus),
                "/org/freedesktop/DBus",
                Some(bus),
                "GetConnectionUnixProcessID",
                &owner,
            )
            .await?
            .body()
            .deserialize()?;
        if pid == std::process::id() && !own {
            return zbus::Result::Ok(Vec::new());
        }
        let executable = super::process(pid).0.unwrap_or_default();
        if NOT_APPLICATIONS.contains(&executable.as_str()) {
            return Ok(Vec::new());
        }

        let call = async |object: &str, method: &str| {
            conn.call_method(Some(owner.as_str()), object, Some(ACCESSIBLE), method, &())
                .await
        };
        let children: Vec<Object> = call(root.as_str(), "GetChildren")
            .await?
            .body()
            .deserialize()?;
        let mut windows = Vec::new();
        for child in children {
            let path = child.1.as_str();
            let role: u32 = call(path, "GetRole").await?.body().deserialize()?;
            if !WINDOW_ROLES.contains(&role) {
                continue;
            }
            let state: Vec<u32> = call(path, "GetState").await?.body().deserialize()?;
            windows.push(Described {
                object: child,
                active: state.first().is_some_and(|word| word & ACTIVE != 0),
                app_name: None,
                pid,
            });
        }
        if !windows.is_empty() {
            let properties = Some("org.freedesktop.DBus.Properties");
            let name = conn
                .call_method(
                    Some(owner.as_str()),
                    root.as_str(),
                    properties,
                    "Get",
                    &(ACCESSIBLE, "Name"),
                )
                .await?;
            let name = String::try_from(name.body().deserialize::<OwnedVariant>()?).ok();
            for window in &mut windows {
                window.app_name.clone_from(&name);
            }
        }
        Ok(windows)
    };
    found.await.unwrap_or_default()
}

/// Waits for all of `pending`, which advance at the same time.
async fn together<F: Future>(pending: Vec<F>) -> Vec<F::Output> {
    let mut pending: Vec<_> = pending.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = pending.iter().map(|_| None).collect();
    std::future::poll_fn(move |context| {
        let mut waiting = false;
        for (future, done) in pending.iter_mut().zip(&mut done) {
            if done.is_none() {
                match future.as_mut().poll(context) {
                    std::task::Poll::Ready(output) => *done = Some(output),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            return std::task::Poll::Pending;
        }
        std::task::Poll::Ready(done.iter_mut().filter_map(Option::take).collect())
    })
    .await
}

fn xwayland() -> Option<XDesktop> {
    XDesktop::on(connect_any().ok()?).ok()
}

/// The X11 window in front, if there is one. While a Wayland window is in front, the desktop
/// names none, or one of its own that is not in the list.
fn active_x11(desktop: &XDesktop) -> Option<Window> {
    let id = desktop.active_id()?;
    desktop
        .managed()
        .contains(&id)
        .then(|| desktop.describe(id))
}

pub fn active() -> Result<Option<Window>> {
    if let Some(window) = xwayland().as_ref().and_then(active_x11) {
        return Ok(Some(window));
    }
    let conn = service()?;
    let active = described(&conn, false)?
        .into_iter()
        .find(|window| window.active);
    Ok(active.map(|window| window.window(&conn)))
}

pub fn open() -> Result<Vec<Window>> {
    let desktop = xwayland();
    let front = desktop.as_ref().and_then(active_x11);
    let x11: Vec<Window> = desktop
        .iter()
        .flat_map(|desktop| {
            desktop
                .managed()
                .into_iter()
                .filter(|&id| desktop.is_open(id))
                .map(|id| desktop.describe(id))
        })
        .collect();

    let conn = service()?;
    let mut wayland: Vec<(bool, Window)> = described(&conn, false)?
        .iter()
        .map(|described| (described.active, described.window(&conn)))
        .collect();
    // An application that uses X11 may describe the same windows.
    wayland.retain(|(_, window)| {
        !x11.iter()
            .any(|other| other.pid == window.pid && other.title == window.title)
    });
    wayland.sort_by_key(|(active, _)| !active);
    let wayland = wayland.into_iter().map(|(_, window)| window);
    // Nobody knows the order between the two kinds, except for which one is in front.
    Ok(if front.is_some() {
        x11.into_iter().chain(wayland).collect()
    } else {
        wayland.chain(x11).collect()
    })
}

/// How often to look at the title of the window in front, and for a change that no
/// application told.
#[cfg(feature = "events")]
const PACE: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(feature = "events")]
pub fn watch(mut report: impl FnMut(Option<Window>) + Send + 'static) -> Result<crate::Listener> {
    use std::sync::mpsc::{self, RecvTimeoutError};

    enum News {
        Changed,
        Stop,
    }

    // Applications tell when one of their windows comes to the front, once someone wants to know.
    let (sender, news) = mpsc::channel();
    let changes = sender.clone();
    let inbox = bus::Inbox::open(Some(&address()?), move |message| {
        if message
            .header()
            .member()
            .is_some_and(|name| *name == "Activate")
        {
            let _ = changes.send(News::Changed);
        }
    })?;
    inbox.subscribe("type='signal',interface='org.a11y.atspi.Event.Window',member='Activate'")?;
    let registry = "/org/a11y/atspi/registry";
    let event = "window:activate";
    // The number of arguments depends on the version.
    let nothing: &[&str] = &[];
    let _ = bus::call(
        &inbox.conn,
        REGISTRY,
        registry,
        REGISTRY,
        "RegisterEvent",
        &(event, nothing, ""),
    )
    .or_else(|_| {
        bus::call(
            &inbox.conn,
            REGISTRY,
            registry,
            REGISTRY,
            "RegisterEvent",
            &event,
        )
    });

    crate::Listener::spawn("deskwing-windows", move |ready| {
        let stop: crate::listener::Stop = Box::new(move || {
            let _ = sender.send(News::Stop);
        });
        if ready.send(Ok(stop)).is_err() {
            return;
        }
        let conn = &inbox.conn;
        let mut desktop = xwayland();
        // The Wayland window in front, as long as it is.
        let mut front: Option<Described> = None;
        let mut look_again = true;
        loop {
            if let Some(window) = desktop.as_ref().and_then(active_x11) {
                front = None;
                look_again = true;
                report(Some(window));
            } else if !look_again && front.as_ref().is_some_and(|front| front.is_active(conn)) {
                report(front.as_ref().map(|front| front.window(conn)));
            } else {
                front = described(conn, true)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|window| window.active);
                look_again = false;
                report(front.as_ref().map(|front| front.window(conn)));
            }

            match news.recv_timeout(PACE) {
                Ok(News::Changed) => look_again = true,
                Ok(News::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            // XWayland may start later, or end when nobody uses it.
            if desktop.as_ref().is_none_or(|desktop| !desktop.is_alive()) {
                desktop = xwayland();
            }
        }
    })
}
