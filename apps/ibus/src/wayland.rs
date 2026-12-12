//! Follows the keymap of a Wayland compositor: it gives one to every client
//! that asks for the keyboard, and again each time it changes, whether or
//! not the client has the focus.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, PoisonError};

use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{ConnectError, Connection, Dispatch, Proxy, QueueHandle, WEnum};

use crate::keymap::Codes;

/// The newest `wl_seat` whose events are handled here.
const SEAT_VERSION: u32 = 7;
/// The first `wl_keyboard` a client can release.
const RELEASE_VERSION: u32 = 3;

/// Keeps `codes` to the compositor's keymap, on a thread of its own, while
/// the session is a Wayland one. Elsewhere `codes` stays as it is.
pub fn follow(codes: Arc<Mutex<Codes>>) {
    let connection = match Connection::connect_to_env() {
        Ok(connection) => connection,
        Err(ConnectError::NoCompositor) => {
            tracing::debug!("no Wayland compositor; keys are sent by the usual layout");
            return;
        }
        Err(error) => {
            tracing::warn!(%error, "Wayland not reached; keys are sent by the usual layout");
            return;
        }
    };
    std::thread::spawn(move || {
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut keyboard = Keyboard {
            codes,
            seat: None,
            keyboard: None,
        };
        loop {
            if let Err(error) = queue.blocking_dispatch(&mut keyboard) {
                tracing::warn!(%error, "the keymap is no longer followed");
                return;
            }
        }
    });
}

struct Keyboard {
    codes: Arc<Mutex<Codes>>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Keyboard {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "wl_seat"
            && state.seat.is_none()
        {
            state.seat = Some(registry.bind(name, version.min(SEAT_VERSION), queue, ()));
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Keyboard {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        // A keyboard gone takes its object with it: the compositor sends
        // nothing more there, so the one asked for when a keyboard comes
        // back is a new one.
        if capabilities.contains(wl_seat::Capability::Keyboard) {
            if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(queue, ()));
            }
        } else if let Some(keyboard) = state.keyboard.take()
            && keyboard.version() >= RELEASE_VERSION
        {
            keyboard.release();
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Keyboard {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } = event
        else {
            return;
        };
        match read(fd, size) {
            Ok(keymap) => {
                let codes = Codes::read(&keymap);
                tracing::info!(?codes, "keymap read");
                *state.codes.lock().unwrap_or_else(PoisonError::into_inner) = codes;
            }
            Err(error) => tracing::warn!(%error, "keymap not read"),
        }
    }
}

/// The keymap text in `fd`, read from its start: the compositor may hand
/// every client the same file, whose offset reading would move.
fn read(fd: OwnedFd, size: u32) -> std::io::Result<String> {
    let mut text = vec![0; size as usize];
    File::from(fd).read_exact_at(&mut text, 0)?;
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    text.truncate(end);
    String::from_utf8(text).map_err(std::io::Error::other)
}
