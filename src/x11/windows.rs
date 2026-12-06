//! Top-level window tracking (spec §8.1, §8.3).
//!
//! A dedicated thread consumes the connection's events (root SUBSTRUCTURE_NOTIFY) and keeps a
//! [`Table`] in the supervisor's shared state. The main window is the oldest mapped
//! non-override-redirect window; the first time one exists, and whenever the window we focused
//! disappears, it receives the keyboard focus. The tracker never moves or resizes anything.
use super::conn::X;
use crate::cli::error::CliError;
use crate::supervisor::state::{Phase, Shared, WindowInfo};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

/// Upper bound for one wait step so property changes without events are still noticed.
/// `PointerRoot` as returned by GetInputFocus.
const POINTER_ROOT_FOCUS: u32 = 1;
const WAIT_STEP: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy)]
pub struct Atoms {
    pub net_wm_name: u32,
    pub utf8_string: u32,
}

/// A direct child of the root window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Win {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub override_redirect: bool,
    pub input_only: bool,
    pub mapped: bool,
    created: u64,
    first_mapped: Option<u64>,
}

impl Win {
    pub fn new(id: u32, rect: (i32, i32, u32, u32), override_redirect: bool, mapped: bool) -> Win {
        Win {
            id,
            x: rect.0,
            y: rect.1,
            width: rect.2,
            height: rect.3,
            override_redirect,
            input_only: false,
            mapped,
            created: 0,
            first_mapped: None,
        }
    }

    pub fn info(&self) -> WindowInfo {
        WindowInfo {
            id: self.id,
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }
}

/// What a change of the table requires of the supervisor.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refresh {
    /// Window that must now receive the input focus.
    pub focus: Option<u32>,
}

/// The tracked windows plus the bookkeeping for main window and focus.
#[derive(Default)]
pub struct Table {
    wins: Vec<Win>,
    created_ctr: u64,
    map_ctr: u64,
    main_id: Option<u32>,
    /// The window we last gave the focus to.
    pub focused: Option<u32>,
    /// Bumped on every change; waiters compare it.
    pub gen_: u64,
    pub atoms: Option<Atoms>,
}

impl Table {
    fn find(&mut self, id: u32) -> Option<&mut Win> {
        self.wins.iter_mut().find(|w| w.id == id)
    }

    pub fn contains(&self, id: u32) -> bool {
        self.wins.iter().any(|w| w.id == id)
    }

    pub fn get(&self, id: u32) -> Option<&Win> {
        self.wins.iter().find(|w| w.id == id)
    }

    /// Windows in creation order, InputOnly ones excluded.
    pub fn list(&self) -> Vec<Win> {
        self.wins
            .iter()
            .filter(|w| !w.input_only)
            .cloned()
            .collect()
    }

    pub fn main(&self) -> Option<&Win> {
        self.main_id.and_then(|id| self.get(id))
    }

    /// Add a window, or refresh the static attributes and geometry of a known one.
    pub fn upsert(&mut self, mut win: Win) {
        if let Some(w) = self.find(win.id) {
            (w.x, w.y, w.width, w.height) = (win.x, win.y, win.width, win.height);
            w.override_redirect = win.override_redirect;
            w.input_only = win.input_only;
            return;
        }
        self.created_ctr += 1;
        win.created = self.created_ctr;
        if win.mapped {
            self.map_ctr += 1;
            win.first_mapped = Some(self.map_ctr);
        }
        self.wins.push(win);
    }

    pub fn set_mapped(&mut self, id: u32, mapped: bool) {
        let next = self.map_ctr + 1;
        let Some(w) = self.wins.iter_mut().find(|w| w.id == id) else {
            return;
        };
        if mapped {
            if !w.mapped {
                w.first_mapped = Some(next);
                self.map_ctr = next;
            }
        } else {
            w.first_mapped = None;
        }
        w.mapped = mapped;
    }

    pub fn set_override_redirect(&mut self, id: u32, override_redirect: bool) {
        if let Some(w) = self.find(id) {
            w.override_redirect = override_redirect;
        }
    }

    pub fn configure(&mut self, id: u32, rect: (i32, i32, u32, u32), override_redirect: bool) {
        if let Some(w) = self.find(id) {
            (w.x, w.y, w.width, w.height) = rect;
            w.override_redirect = override_redirect;
        }
    }

    pub fn remove(&mut self, id: u32) {
        self.wins.retain(|w| w.id != id);
    }

    /// Mapped, normal window with the smallest first-mapped order.
    fn compute_main(&self) -> Option<u32> {
        self.wins
            .iter()
            .filter(|w| w.mapped && !w.override_redirect && !w.input_only)
            .min_by_key(|w| w.first_mapped.unwrap_or(u64::MAX))
            .map(|w| w.id)
    }

    /// Re-evaluate the main window and decide who gets the focus (§8.3, rules 1 and 3).
    pub fn refresh(&mut self) -> Refresh {
        self.gen_ += 1;
        let new_main = self.compute_main();
        let first_main = self.main_id.is_none() && new_main.is_some();
        self.main_id = new_main;
        let focused_gone = self
            .focused
            .is_some_and(|f| !self.wins.iter().any(|w| w.id == f && w.mapped));
        if focused_gone {
            self.focused = None;
        }
        let focus = if first_main || (focused_gone && new_main.is_some()) {
            new_main
        } else {
            None
        };
        if focus.is_some() {
            self.focused = focus;
        }
        Refresh { focus }
    }
}

/// Everything `windows` reports about one window.
#[derive(Debug, Clone)]
pub struct WindowDetail {
    pub win: Win,
    pub title: String,
    pub class: String,
    pub instance: String,
    pub focused: bool,
    pub main: bool,
}

impl WindowDetail {
    pub fn to_json(&self) -> Value {
        json!({
            "id": format!("0x{:x}", self.win.id),
            "title": self.title,
            "class": self.class,
            "instance": self.instance,
            "x": self.win.x, "y": self.win.y,
            "width": self.win.width, "height": self.win.height,
            "visible": self.win.mapped,
            "focused": self.focused,
            "main": self.main,
            "override_redirect": self.win.override_redirect,
        })
    }
}

fn lost(shared: &Shared) {
    shared.lock().tracker_lost = true;
    shared.cv.notify_all();
}

/// Mutate the table, republish the main window, wake waiters and apply a focus decision.
fn apply(shared: &Shared, x: &X, f: impl FnOnce(&mut Table)) {
    let focus = {
        let mut g = shared.lock();
        f(&mut g.table);
        let r = g.table.refresh();
        g.main_window = g.table.main().map(Win::info);
        shared.cv.notify_all();
        r.focus
    };
    if let Some(w) = focus {
        let _ = x.conn.set_input_focus(InputFocus::PARENT, w, CURRENT_TIME);
        let _ = x.conn.flush();
    }
}

/// Look up attributes and geometry of `id`; `None` when it is gone. Also subscribes to its
/// property changes (title updates).
fn probe(conn: &RustConnection, id: u32) -> Option<Win> {
    let attrs = conn.get_window_attributes(id).ok()?;
    let geom = conn.get_geometry(id).ok()?;
    let attrs = attrs.reply().ok()?;
    let geom = geom.reply().ok()?;
    let _ = conn.change_window_attributes(
        id,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    );
    let mut w = Win::new(
        id,
        (
            i32::from(geom.x),
            i32::from(geom.y),
            u32::from(geom.width),
            u32::from(geom.height),
        ),
        attrs.override_redirect,
        attrs.map_state != MapState::UNMAPPED,
    );
    w.input_only = attrs.class == WindowClass::INPUT_ONLY;
    Some(w)
}

fn handle_event(shared: &Shared, x: &X, ev: Event) {
    let known = |shared: &Shared, id: u32| shared.lock().table.contains(id);
    match ev {
        Event::CreateNotify(e) if e.parent == x.root => {
            if let Some(mut w) = probe(&x.conn, e.window) {
                // A new window starts unmapped; its MapNotify (in event order) sets the mapped
                // state. Trusting the probe would order windows by probe time, not map time.
                w.mapped = false;
                apply(shared, x, |t| t.upsert(w));
            }
        }
        Event::MapNotify(e) if e.event == x.root => {
            if !known(shared, e.window)
                && let Some(w) = probe(&x.conn, e.window)
            {
                apply(shared, x, |t| t.upsert(w));
            }
            apply(shared, x, |t| {
                t.set_override_redirect(e.window, e.override_redirect);
                t.set_mapped(e.window, true);
            });
        }
        Event::UnmapNotify(e) if e.event == x.root => {
            apply(shared, x, |t| t.set_mapped(e.window, false));
        }
        Event::DestroyNotify(e) if e.event == x.root => {
            apply(shared, x, |t| t.remove(e.window));
        }
        Event::ReparentNotify(e) if e.event == x.root => {
            if e.parent != x.root {
                apply(shared, x, |t| t.remove(e.window));
            } else if let Some(w) = probe(&x.conn, e.window) {
                apply(shared, x, |t| t.upsert(w));
            }
        }
        Event::ConfigureNotify(e) if e.event == x.root => {
            if !known(shared, e.window)
                && let Some(w) = probe(&x.conn, e.window)
            {
                apply(shared, x, |t| t.upsert(w));
            }
            let rect = (
                i32::from(e.x),
                i32::from(e.y),
                u32::from(e.width),
                u32::from(e.height),
            );
            apply(shared, x, |t| {
                t.configure(e.window, rect, e.override_redirect)
            });
        }
        Event::PropertyNotify(_) => apply(shared, x, |_| {}),
        _ => {}
    }
}

/// Subscribe to the root's structure events, load the existing top-levels and start the event
/// thread. Must run before the application is spawned.
pub fn start(shared: &Arc<Shared>) -> Result<(), CliError> {
    let x = shared
        .lock()
        .x
        .clone()
        .ok_or_else(|| CliError::internal("window tracker needs the X connection"))?;
    let fail = |what: &str, e: &dyn std::fmt::Display| {
        CliError::internal(format!("window tracker: {what}: {e}"))
    };
    let atom = |name: &[u8]| -> Result<u32, CliError> {
        Ok(x.conn
            .intern_atom(false, name)
            .map_err(|e| fail("intern_atom", &e))?
            .reply()
            .map_err(|e| fail("intern_atom", &e))?
            .atom)
    };
    let atoms = Atoms {
        net_wm_name: atom(b"_NET_WM_NAME")?,
        utf8_string: atom(b"UTF8_STRING")?,
    };
    shared.lock().table.atoms = Some(atoms);
    x.conn
        .change_window_attributes(
            x.root,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::SUBSTRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE),
        )
        .map_err(|e| fail("select events", &e))?
        .check()
        .map_err(|e| fail("select events", &e))?;
    let tree = x
        .conn
        .query_tree(x.root)
        .map_err(|e| fail("query_tree", &e))?
        .reply()
        .map_err(|e| fail("query_tree", &e))?;
    for child in tree.children {
        if let Some(w) = probe(&x.conn, child) {
            apply(shared, &x, |t| t.upsert(w));
        }
    }
    let shared = shared.clone();
    std::thread::Builder::new()
        .name("x11-tracker".into())
        .spawn(move || {
            loop {
                match x.conn.wait_for_event() {
                    Ok(ev) => handle_event(&shared, &x, ev),
                    Err(e) => {
                        crate::supervisor::diag(format_args!("X11 connection lost: {e}"));
                        lost(&shared);
                        return;
                    }
                }
            }
        })
        .map_err(|e| fail("spawn thread", &e))?;
    Ok(())
}

/// Windows in creation order (InputOnly excluded) with the main window's id.
pub fn snapshot(shared: &Shared) -> (Vec<Win>, Option<u32>) {
    let g = shared.lock();
    (g.table.list(), g.table.main().map(|w| w.id))
}

pub fn get(shared: &Shared, id: u32) -> Option<Win> {
    shared
        .lock()
        .table
        .get(id)
        .filter(|w| !w.input_only)
        .cloned()
}

pub fn main(shared: &Shared) -> Option<WindowInfo> {
    shared.lock().main_window.clone()
}

fn property(x: &X, win: u32, prop: u32, ty: u32) -> Option<Vec<u8>> {
    let r = x
        .conn
        .get_property(false, win, prop, ty, 0, 1024)
        .ok()?
        .reply()
        .ok()?;
    (r.format == 8 && !r.value.is_empty()).then_some(r.value)
}

/// `_NET_WM_NAME` (UTF-8), else `WM_NAME` (lossy), else empty.
pub fn title(shared: &Shared, x: &X, win: u32) -> String {
    let atoms = shared.lock().table.atoms;
    if let Some(a) = atoms
        && let Some(v) = property(x, win, a.net_wm_name, a.utf8_string)
    {
        return String::from_utf8_lossy(&v).into_owned();
    }
    property(x, win, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into())
        .map(|v| String::from_utf8_lossy(&v).into_owned())
        .unwrap_or_default()
}

/// WM_CLASS as (instance, class).
pub fn wm_class(x: &X, win: u32) -> (String, String) {
    let Some(v) = property(x, win, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into()) else {
        return (String::new(), String::new());
    };
    let mut parts = v
        .split(|&b| b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned());
    let instance = parts.next().unwrap_or_default();
    let class = parts.next().unwrap_or_default();
    (instance, class)
}

/// The tracked top-level that currently holds the input focus (according to the server).
fn server_focus(shared: &Shared, x: &X) -> Option<u32> {
    let mut w = x.conn.get_input_focus().ok()?.reply().ok()?.focus;
    for _ in 0..8 {
        if w == NONE || w == POINTER_ROOT_FOCUS || w == x.root {
            return None;
        }
        if shared.lock().table.contains(w) {
            return Some(w);
        }
        w = x.conn.query_tree(w).ok()?.reply().ok()?.parent;
    }
    None
}

/// All top-level windows with titles, classes and focus state.
pub fn details(shared: &Shared, x: &X) -> Vec<WindowDetail> {
    let (wins, main_id) = snapshot(shared);
    let focus = server_focus(shared, x);
    wins.into_iter()
        .map(|win| {
            let (instance, class) = wm_class(x, win.id);
            WindowDetail {
                title: title(shared, x, win.id),
                class,
                instance,
                focused: focus == Some(win.id),
                main: main_id == Some(win.id),
                win,
            }
        })
        .collect()
}

/// Give `win` the keyboard focus and remember it (used by the click logic of later phases).
pub fn focus_window(shared: &Shared, x: &X, win: u32) {
    shared.lock().table.focused = Some(win);
    let _ = x
        .conn
        .set_input_focus(InputFocus::PARENT, win, CURRENT_TIME);
    let _ = x.conn.flush();
}

/// Outcome of [`wait_for`].
#[derive(Debug)]
pub enum Wait<T> {
    Found(T),
    Timeout,
    AppExited {
        exit_code: Option<i32>,
        signal: Option<i32>,
    },
    DisplayLost,
}

/// Evaluate `f(windows, main_id)` on every tracker change, application exit or after at most
/// 100 ms, until it returns `Some`, the application exits or the deadline passes.
pub fn wait_for<T>(
    shared: &Shared,
    deadline: Instant,
    mut f: impl FnMut(&[Win], Option<u32>) -> Option<T>,
) -> Wait<T> {
    loop {
        let (wins, main_id, gen_, phase, lost) = {
            let g = shared.lock();
            (
                g.table.list(),
                g.table.main().map(|w| w.id),
                g.table.gen_,
                g.phase,
                g.tracker_lost,
            )
        };
        match phase {
            Phase::Exited { exit_code, signal } => return Wait::AppExited { exit_code, signal },
            Phase::DisplayLost => return Wait::DisplayLost,
            Phase::Starting | Phase::Running => {}
        }
        if lost {
            return Wait::DisplayLost;
        }
        if let Some(t) = f(&wins, main_id) {
            return Wait::Found(t);
        }
        let now = Instant::now();
        if now >= deadline {
            return Wait::Timeout;
        }
        let step = (deadline - now).min(WAIT_STEP);
        drop(shared.wait_for(shared.lock(), step, |i| {
            i.table.gen_ != gen_
                || i.tracker_lost
                || !matches!(i.phase, Phase::Starting | Phase::Running)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(id: u32, or: bool, mapped: bool) -> Win {
        Win::new(id, (0, 0, 10, 10), or, mapped)
    }

    fn map(t: &mut Table, id: u32) -> Refresh {
        t.set_mapped(id, true);
        t.refresh()
    }

    #[test]
    fn main_is_oldest_mapped_normal_window() {
        let mut t = Table::default();
        t.upsert(win(1, false, false)); // GLFW-style unmapped helper
        t.upsert(win(2, false, false));
        assert_eq!(t.refresh(), Refresh { focus: None });
        assert!(t.main().is_none());
        // popup mapped first: override-redirect is never main
        t.upsert(win(9, true, false));
        assert_eq!(map(&mut t, 9), Refresh { focus: None });
        assert!(t.main().is_none());
        assert_eq!(map(&mut t, 2), Refresh { focus: Some(2) });
        assert_eq!(t.main().unwrap().id, 2);
        // a second window does not steal main or focus
        assert_eq!(map(&mut t, 1), Refresh { focus: None });
        assert_eq!(t.main().unwrap().id, 2);
        // main disappears -> next oldest mapped; focus follows because it was on the main
        t.remove(2);
        assert_eq!(t.refresh(), Refresh { focus: Some(1) });
        assert_eq!(t.main().unwrap().id, 1);
        t.remove(1);
        assert_eq!(t.refresh(), Refresh { focus: None });
        assert!(t.main().is_none());
        // a later window becomes main and is focused (first main again)
        t.upsert(win(3, false, true));
        assert_eq!(t.refresh(), Refresh { focus: Some(3) });
    }

    #[test]
    fn focus_returns_to_main_when_focused_window_goes() {
        let mut t = Table::default();
        t.upsert(win(1, false, true));
        t.upsert(win(2, false, true));
        assert_eq!(t.refresh().focus, Some(1));
        t.focused = Some(2); // e.g. a click moved the focus
        assert_eq!(t.refresh().focus, None);
        t.remove(2);
        assert_eq!(t.refresh().focus, Some(1));
        assert_eq!(t.focused, Some(1));
    }

    #[test]
    fn input_only_windows_are_not_listed_or_main() {
        let mut t = Table::default();
        let mut w = win(5, false, true);
        w.input_only = true;
        t.upsert(w);
        t.refresh();
        assert!(t.list().is_empty());
        assert!(t.main().is_none());
    }

    #[test]
    fn unmap_resets_order() {
        let mut t = Table::default();
        t.upsert(win(1, false, true));
        t.upsert(win(2, false, true));
        t.refresh();
        t.set_mapped(1, false);
        t.refresh();
        assert_eq!(t.main().unwrap().id, 2);
        map(&mut t, 1);
        assert_eq!(t.main().unwrap().id, 2);
    }
}
