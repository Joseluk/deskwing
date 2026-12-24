//! Calls and messages over D-Bus, without async code around them.

use std::pin::Pin;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use futures_core::Stream;
use zbus::connection::Builder;
use zbus::{Connection, DynamicType, Message, MessageStream, block_on};

use crate::Result;
use crate::x11::OrOther;

/// Opens a connection of its own to the session bus, or to the bus at `address`.
pub(crate) fn open(address: Option<&str>) -> Result<Connection> {
    // The services of the desktop answer in milliseconds, but the first call may start one. On
    // the other bus the applications answer, and one that hangs must not hang the rest.
    let (builder, patience) = match address {
        Some(address) => (Builder::address(address), Duration::from_millis(500)),
        None => (Builder::session(), Duration::from_secs(5)),
    };
    block_on(builder.method_timeout(patience).build()).or_other()
}

/// The connection to the session bus that single questions share.
pub(crate) fn session() -> Result<Connection> {
    static SHARED: Mutex<Option<Connection>> = Mutex::new(None);
    shared(&SHARED, || open(None))
}

/// Returns the connection in `place`, and opens it when there is none or it broke.
pub(crate) fn shared(
    place: &Mutex<Option<Connection>>,
    open: impl FnOnce() -> Result<Connection>,
) -> Result<Connection> {
    let mut place = place
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(conn) = place.as_ref().filter(|conn| !conn.is_closed()) {
        return Ok(conn.clone());
    }
    let conn = open()?;
    *place = Some(conn.clone());
    Ok(conn)
}

/// Calls a method and waits for its answer.
pub(crate) fn call<B>(
    conn: &Connection,
    service: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<Message>
where
    B: serde::Serialize + DynamicType,
{
    block_on(conn.call_method(Some(service), path, Some(interface), method, body))
}

/// Reads a property.
#[cfg(feature = "windows")]
pub(crate) fn property(
    conn: &Connection,
    service: &str,
    path: &str,
    interface: &str,
    name: &str,
) -> Option<zbus::OwnedVariant> {
    let properties = "org.freedesktop.DBus.Properties";
    let body = &(interface, name);
    let reply = call(conn, service, path, properties, "Get", body).ok()?;
    reply.body().deserialize::<zbus::OwnedVariant>().ok()
}

/// Whether someone on the bus answers to `name`.
#[cfg(feature = "windows")]
pub(crate) fn has_owner(conn: &Connection, name: &str) -> bool {
    let bus = "org.freedesktop.DBus";
    call(
        conn,
        bus,
        "/org/freedesktop/DBus",
        bus,
        "NameHasOwner",
        &name,
    )
    .and_then(|reply| reply.body().deserialize::<bool>())
    .unwrap_or(false)
}

/// A connection whose incoming messages go to a function, on a thread of their own. It closes
/// when dropped.
pub(crate) struct Inbox {
    pub conn: Connection,
}

impl Inbox {
    pub fn open(
        address: Option<&str>,
        mut on_message: impl FnMut(Message) + Send + 'static,
    ) -> Result<Self> {
        let conn = open(address)?;
        // It listens from here on, so nothing is lost between this and the next call.
        let mut messages = MessageStream::from(&conn);
        thread::Builder::new()
            .name("deskwing-bus".into())
            .spawn(move || {
                while let Some(Ok(message)) = block_on(next(&mut messages)) {
                    on_message(message);
                }
            })
            .or_other()?;
        Ok(Self { conn })
    }

    /// Asks the bus for the signals that `rule` describes.
    #[cfg(any(feature = "capture", feature = "events"))]
    pub fn subscribe(&self, rule: &str) -> Result<()> {
        let bus = "org.freedesktop.DBus";
        call(
            &self.conn,
            bus,
            "/org/freedesktop/DBus",
            bus,
            "AddMatch",
            &rule,
        )
        .or_other()?;
        Ok(())
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        let _ = block_on(self.conn.clone().close());
    }
}

async fn next(messages: &mut MessageStream) -> Option<zbus::Result<Message>> {
    std::future::poll_fn(|context| Pin::new(&mut *messages).poll_next(context)).await
}
