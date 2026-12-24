//! Clipboard and active-window changes in a Wayland session.
//!
//! Compositors such as Sway and KWin have a protocol for clipboard managers. GNOME has none, but
//! it keeps the clipboard of XWayland equal to its own, and that one can be watched.

use std::collections::HashMap;
use std::io::Write;
use std::sync::mpsc::{self, Sender};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
};

use super::platform::{add_format, run_on};
use super::{ClipboardContent, Event, Handler, Options};
use crate::listener::{Ready, Stop};
use crate::wayland::{connect, pump};
use crate::windows::Window;
use crate::windows::platform::Desktop as XDesktop;
use crate::x11::{OrOther, connect_any};
use crate::{Error, Listener, Result};

enum News {
    Clipboard(ClipboardContent),
    Front(Option<Window>),
    Stop,
}

pub fn run(options: Options, mut handler: Handler, ready: Ready) {
    let (sender, news) = mpsc::channel();
    // The clipboard and the windows come from different places, each with a thread of its own.
    // They stop when this function returns.
    let mut sources = Vec::new();
    let mut start = || -> Result<()> {
        if options.clipboard {
            sources.push(watch_clipboard(&sender)?);
        }
        if options.active_window {
            let sender = sender.clone();
            sources.push(crate::windows::wayland::watch(move |window| {
                let _ = sender.send(News::Front(window));
            })?);
        }
        Ok(())
    };
    if let Err(error) = start() {
        let _ = ready.send(Err(error));
        return;
    }

    // The first answer is the window that is in front already, and is not a change.
    let mut last: Option<(u64, String)> = None;
    let mut known = !options.active_window;
    let mut early = Vec::new();
    while !known {
        match news.recv() {
            Ok(News::Front(window)) => {
                last = window.map(|window| (window.id, window.title));
                known = true;
            }
            Ok(other) => early.push(other),
            Err(_) => break,
        }
    }

    let stop: Stop = Box::new(move || {
        let _ = sender.send(News::Stop);
    });
    if ready.send(Ok(stop)).is_err() {
        return;
    }
    for news in early.into_iter().chain(news) {
        match news {
            News::Clipboard(content) => handler(Event::Clipboard(content)),
            News::Front(Some(window)) => {
                let current = Some((window.id, window.title.clone()));
                if last != current {
                    last = current;
                    handler(Event::ActiveWindow(window));
                }
            }
            News::Front(None) => {}
            News::Stop => return,
        }
    }
}

fn watch_clipboard(sender: &Sender<News>) -> Result<Listener> {
    let send = {
        let sender = sender.clone();
        move |content| {
            let _ = sender.send(News::Clipboard(content));
        }
    };
    if let Some(watching) = Watching::start()? {
        return watching.listen(send);
    }
    let options = Options {
        clipboard: true,
        active_window: false,
    };
    Listener::spawn("deskwing-clipboard", move |ready| {
        let desktop = xwayland();
        let handler = Box::new(move |event| {
            if let Event::Clipboard(content) = event {
                send(content);
            }
        });
        run_on(desktop, options, handler, ready);
    })
}

/// Connects to XWayland. It ends when nobody uses it and starts again when someone does, and in
/// between it may refuse.
fn xwayland() -> Result<XDesktop> {
    let mut tries = 1;
    loop {
        match connect_any().and_then(XDesktop::on) {
            Err(Error::Unsupported(_)) => {
                return Err(Error::Unsupported(
                    "this desktop has neither a protocol for clipboard managers nor XWayland",
                ));
            }
            Err(_) if tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            answer => return answer,
        }
    }
}

/// What a clipboard manager knows.
#[derive(Default)]
struct State {
    /// What each offer holds, as its formats arrive.
    offers: HashMap<ObjectId, ClipboardContent>,
    /// What was copied since the last time that someone looked.
    changes: Vec<ClipboardContent>,
}

impl State {
    fn selected(&mut self, offer: Option<ObjectId>) {
        // The offers before this one are not valid any more.
        let content = offer.and_then(|id| self.offers.remove(&id));
        self.changes.push(content.unwrap_or_default());
    }
}

struct Watching {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
}

impl Watching {
    /// Starts to follow the clipboard, or returns `None` if the compositor has no protocol for it.
    fn start() -> Result<Option<Self>> {
        let conn = connect()?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).or_other()?;
        let handle = queue.handle();
        let seat: WlSeat = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| Error::Unsupported("this session has no keyboard and no mouse"))?;
        if let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(&handle, 1..=1, ()) {
            manager.get_data_device(&seat, &handle, ());
        } else if let Ok(manager) =
            globals.bind::<ZwlrDataControlManagerV1, _, _>(&handle, 1..=1, ())
        {
            manager.get_data_device(&seat, &handle, ());
        } else {
            return Ok(None);
        }
        // The compositor tells what is in the clipboard already. That is not a change.
        let mut state = State::default();
        queue.roundtrip(&mut state).or_other()?;
        state.changes.clear();
        Ok(Some(Self { conn, queue, state }))
    }

    fn listen(self, mut send: impl FnMut(ClipboardContent) + Send + 'static) -> Result<Listener> {
        let Self {
            conn,
            mut queue,
            mut state,
        } = self;
        let (wake, mut waker) = std::io::pipe().map_err(|source| Error::Os {
            context: "create the pipe that stops the listener",
            source,
        })?;
        Listener::spawn("deskwing-clipboard", move |ready| {
            let stop: Stop = Box::new(move || {
                let _ = waker.write_all(&[1]);
            });
            if ready.send(Ok(stop)).is_ok() {
                let _ = pump(&conn, &mut queue, &mut state, &wake, |state| {
                    state.changes.drain(..).for_each(&mut send);
                });
            }
        })
    }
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

/// The two protocols are the same, with other names: `ext` is what `wlr` became.
macro_rules! follow {
    ($device:ident, $device_events:ident, $offer:ident, $offer_events:ident) => {
        impl Dispatch<$device, ()> for State {
            fn event(
                state: &mut Self,
                _: &$device,
                event: $device_events::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                use $device_events::Event;
                match event {
                    Event::DataOffer { id } => {
                        state.offers.insert(id.id(), ClipboardContent::default());
                    }
                    Event::Selection { id } => {
                        state.selected(id.as_ref().map(Proxy::id));
                        if let Some(offer) = id {
                            offer.destroy();
                        }
                    }
                    // What is selected with the mouse is not the clipboard.
                    Event::PrimarySelection { id: Some(offer) } => {
                        state.offers.remove(&offer.id());
                        offer.destroy();
                    }
                    _ => {}
                }
            }

            event_created_child!(State, $device, [
                $device_events::EVT_DATA_OFFER_OPCODE => ($offer, ()),
            ]);
        }

        impl Dispatch<$offer, ()> for State {
            fn event(
                state: &mut Self,
                offer: &$offer,
                event: $offer_events::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $offer_events::Event::Offer { mime_type } = event
                    && let Some(content) = state.offers.get_mut(&offer.id())
                {
                    add_format(content, &mime_type);
                }
            }
        }
    };
}

follow!(
    ExtDataControlDeviceV1,
    ext_data_control_device_v1,
    ExtDataControlOfferV1,
    ext_data_control_offer_v1
);
follow!(
    ZwlrDataControlDeviceV1,
    zwlr_data_control_device_v1,
    ZwlrDataControlOfferV1,
    zwlr_data_control_offer_v1
);
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ExtDataControlManagerV1);
delegate_noop!(State: ZwlrDataControlManagerV1);
