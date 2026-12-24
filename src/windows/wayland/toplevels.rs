//! The protocol that task bars use on wlroots compositors. It gives the title and the
//! application of each window, but neither its process nor where it is.

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use super::super::Window;
use super::{number_of, window};
use crate::wayland::connect;
use crate::x11::OrOther;
use crate::{Error, Result};

struct Toplevel {
    id: ObjectId,
    title: String,
    app_id: String,
    activated: bool,
}

#[derive(Default)]
struct State {
    toplevels: Vec<Toplevel>,
}

impl State {
    fn describe(toplevel: &Toplevel) -> Window {
        let app_name = Some(toplevel.app_id.clone());
        window(number_of(&toplevel.id), toplevel.title.clone(), 0, app_name)
    }

    fn active(&self) -> Option<Window> {
        let active = self.toplevels.iter().find(|toplevel| toplevel.activated);
        active.map(Self::describe)
    }
}

fn start() -> Result<(Connection, EventQueue<State>, State)> {
    let conn = connect()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).or_other()?;
    let _manager: ZwlrForeignToplevelManagerV1 = globals
        .bind(&queue.handle(), 1..=3, ())
        .map_err(|_| Error::Unsupported("this compositor does not list its windows"))?;
    let mut state = State::default();
    // The first round trip announces the windows, and the second one describes them.
    queue.roundtrip(&mut state).or_other()?;
    queue.roundtrip(&mut state).or_other()?;
    Ok((conn, queue, state))
}

pub fn is_available() -> bool {
    start().is_ok()
}

pub fn active() -> Result<Option<Window>> {
    Ok(start()?.2.active())
}

pub fn open() -> Result<Vec<Window>> {
    let mut toplevels = start()?.2.toplevels;
    // The order is that in which they were opened. All that is known is which one is in front.
    toplevels.sort_by_key(|toplevel| !toplevel.activated);
    Ok(toplevels.iter().map(State::describe).collect())
}

#[cfg(feature = "events")]
pub fn watch(mut report: impl FnMut(Option<Window>) + Send + 'static) -> Result<crate::Listener> {
    use std::io::Write;

    let (conn, mut queue, mut state) = start()?;
    let (wake, mut waker) = std::io::pipe().map_err(super::broken)?;
    crate::Listener::spawn("deskwing-windows", move |ready| {
        let stop: crate::listener::Stop = Box::new(move || {
            let _ = waker.write_all(&[1]);
        });
        if ready.send(Ok(stop)).is_ok() {
            let _ = crate::wayland::pump(&conn, &mut queue, &mut state, &wake, |state| {
                report(state.active());
            });
        }
    })
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.toplevels.push(Toplevel {
                id: toplevel.id(),
                title: String::new(),
                app_id: String::new(),
                activated: false,
            });
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::{Event, State as Is};
        let id = handle.id();
        if let Event::Closed = event {
            state.toplevels.retain(|toplevel| toplevel.id != id);
            handle.destroy();
            return;
        }
        let found = state
            .toplevels
            .iter_mut()
            .find(|toplevel| toplevel.id == id);
        let Some(toplevel) = found else { return };
        match event {
            Event::Title { title } => toplevel.title = title,
            Event::AppId { app_id } => toplevel.app_id = app_id,
            // An array of numbers of four bytes.
            Event::State { state } => {
                toplevel.activated = state
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|value| u32::from_ne_bytes(*value) == Is::Activated as u32);
            }
            _ => {}
        }
    }
}
