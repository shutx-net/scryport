//! XTEST input primitives (spec §9). Every primitive flushes, so timing between calls is real.
use super::conn::X;
use crate::cli::error::{CliError, ErrorCode};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::fake_input;
use x11rb::wrapper::ConnectionExt as _;

fn send(x: &X, kind: u8, detail: u8, px: i16, py: i16) -> Result<(), CliError> {
    fake_input(&*x.conn, kind, detail, 0, x.root, px, py, 0)
        .map_err(|e| CliError::internal(format!("XTEST request failed: {e}")))?;
    x.conn
        .flush()
        .map_err(|e| CliError::internal(format!("X11 flush failed: {e}")))
}

/// Move the pointer to absolute root coordinates.
pub fn motion(x: &X, px: i32, py: i32) -> Result<(), CliError> {
    let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    send(x, MOTION_NOTIFY_EVENT, 0, clamp(px), clamp(py))
}

pub fn button(x: &X, btn: u8, down: bool) -> Result<(), CliError> {
    let kind = if down {
        BUTTON_PRESS_EVENT
    } else {
        BUTTON_RELEASE_EVENT
    };
    send(x, kind, btn, 0, 0)
}

pub fn key(x: &X, keycode: u8, down: bool) -> Result<(), CliError> {
    let kind = if down {
        KEY_PRESS_EVENT
    } else {
        KEY_RELEASE_EVENT
    };
    send(x, kind, keycode, 0, 0)
}

/// Round trip: returns once the server has processed everything sent before.
pub fn sync(x: &X) {
    let _ = x.conn.sync();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pressed {
    Key(u8),
    Button(u8),
}

/// One input sequence: tracks what is currently pressed and releases it, in reverse order, when
/// dropped. Errors, timeouts and panics therefore never leave a key or button pressed.
pub struct PressedGuard<'a> {
    x: &'a X,
    deadline: Instant,
    pressed: Vec<Pressed>,
}

impl<'a> PressedGuard<'a> {
    pub fn new(x: &'a X, deadline: Instant) -> Self {
        PressedGuard {
            x,
            deadline,
            pressed: Vec::new(),
        }
    }

    pub fn motion(&self, px: i32, py: i32) -> Result<(), CliError> {
        motion(self.x, px, py)
    }

    pub fn key_down(&mut self, keycode: u8) -> Result<(), CliError> {
        // Record first: if the request was partially sent, dropping must still release it.
        self.pressed.push(Pressed::Key(keycode));
        key(self.x, keycode, true)
    }

    pub fn key_up(&mut self, keycode: u8) -> Result<(), CliError> {
        self.forget(Pressed::Key(keycode));
        key(self.x, keycode, false)
    }

    pub fn button_down(&mut self, btn: u8) -> Result<(), CliError> {
        self.pressed.push(Pressed::Button(btn));
        button(self.x, btn, true)
    }

    pub fn button_up(&mut self, btn: u8) -> Result<(), CliError> {
        self.forget(Pressed::Button(btn));
        button(self.x, btn, false)
    }

    fn forget(&mut self, p: Pressed) {
        if let Some(i) = self.pressed.iter().rposition(|q| *q == p) {
            self.pressed.remove(i);
        }
    }

    /// Sleep `d`, or fail with `timeout` (releasing everything on drop) if the request deadline
    /// would pass first.
    pub fn pause(&self, d: Duration) -> Result<(), CliError> {
        let now = Instant::now();
        if now + d > self.deadline {
            return Err(CliError::new(
                ErrorCode::Timeout,
                "the input sequence did not finish before the timeout",
            )
            .hint("increase --timeout or shorten the input sequence"));
        }
        std::thread::sleep(d);
        Ok(())
    }

    /// Release everything still pressed (reverse order) and wait for the server to process it.
    pub fn release_all(&mut self) {
        while let Some(p) = self.pressed.pop() {
            let _ = match p {
                Pressed::Key(k) => key(self.x, k, false),
                Pressed::Button(b) => button(self.x, b, false),
            };
        }
        sync(self.x);
    }
}

impl Drop for PressedGuard<'_> {
    fn drop(&mut self) {
        if !self.pressed.is_empty() {
            self.release_all();
        }
    }
}
