//! Deterministic X11 test fixture (spec §12.1): prints every input event as one JSON line on
//! stdout and renders a palette background plus a marker at the last click.
//!
//! With `--adapter` it also speaks the Debug Protocol (see `adapter.rs` for its flags, such as
//! `--adapter-nodes N`, `--adapter-odd-nodes` and `--adapter-ext`). With `--adapter-ext` the
//! adapter hands out the frame of window 0 (the same pixels as `draw`) and the events of
//! `Input.dispatchEvent`; a dispatched event is printed as `{"event":"dispatched",...}` and a
//! `pointer_down` acts like a press of the X button on window 0, without the `button_press` line.
//! It also logs through the adapter: `echo started`, one entry per X button press (`button_press
//! <button> <x> <y>`), per X key press (`key_press 0x<keysym>`) and per dispatched event
//! (`dispatched <type>`); `--adapter-log-burst N` logs N more debug entries (`burst <i>`) at
//! start and `--adapter-log-rate N` logs N debug entries (`tick <frame> <i>`) every frame.
mod adapter;

use adapter::{AppView, Bounds, Node};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::process::exit;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const PALETTE: [u32; 4] = [0x1E1E1E, 0x2E7D32, 0x1565C0, 0xC62828];
const ANIM: [u32; 2] = [0x101010, 0xF0F0F0];
const MARKER: u32 = 0xFFEB3B;
const ANIM_PERIOD: Duration = Duration::from_millis(50);
/// Frame period of the adapter loop (`--adapter`); without it the loop sleeps 2 ms.
const FRAME_PERIOD: Duration = Duration::from_millis(16);

struct Opts {
    title: String,
    width: u16,
    height: u16,
    x: i16,
    y: i16,
    delay_ms: u64,
    exit_before_window: Option<i32>,
    exit_after_ms: Option<u64>,
    exit_code: i32,
    animate: bool,
    print_env: bool,
    second_window: bool,
    popup: bool,
    ignore_sigterm: bool,
    adapter: bool,
    adapter_cfg: adapter::Config,
    adapter_nodes: u32,
    /// `--adapter-odd-nodes`: nodes whose bounds a node-targeted input cannot use.
    adapter_odd_nodes: bool,
    /// `--adapter-log-burst N`: N debug entries right after `echo started`.
    adapter_log_burst: u32,
    /// `--adapter-log-rate N`: N debug entries every frame.
    adapter_log_rate: u32,
    /// An `--adapter-*` flag was given (they all require `--adapter`).
    adapter_flag: bool,
}

/// Report `msg` on stderr and exit with `code`; the only exit path of the fixture.
#[expect(
    clippy::print_stderr,
    clippy::disallowed_methods,
    reason = "fixture behaviour (spec §12.1): diagnostics on stderr and chosen exit codes"
)]
fn exit_with(code: i32, msg: impl std::fmt::Display) -> ! {
    eprintln!("scryport-echo: {msg}");
    exit(code);
}

fn usage_exit(msg: String) -> ! {
    exit_with(2, msg)
}

fn parse_args() -> Opts {
    let mut o = Opts {
        title: "scryport-echo".into(),
        width: 640,
        height: 480,
        x: 0,
        y: 0,
        delay_ms: 0,
        exit_before_window: None,
        exit_after_ms: None,
        exit_code: 0,
        animate: false,
        print_env: false,
        second_window: false,
        popup: false,
        ignore_sigterm: false,
        adapter: false,
        adapter_cfg: adapter::Config::default(),
        adapter_nodes: 0,
        adapter_odd_nodes: false,
        adapter_log_burst: 0,
        adapter_log_rate: 0,
        adapter_flag: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .unwrap_or_else(|| usage_exit(format!("missing value for {name}")))
        };
        fn num<T: std::str::FromStr>(name: &str, v: String) -> T {
            v.parse()
                .unwrap_or_else(|_| usage_exit(format!("invalid value '{v}' for {name}")))
        }
        match a.as_str() {
            "--title" => o.title = value("--title"),
            "--width" => o.width = num("--width", value("--width")),
            "--height" => o.height = num("--height", value("--height")),
            "--x" => o.x = num("--x", value("--x")),
            "--y" => o.y = num("--y", value("--y")),
            "--delay-ms" => o.delay_ms = num("--delay-ms", value("--delay-ms")),
            "--exit-before-window" => {
                o.exit_before_window =
                    Some(num("--exit-before-window", value("--exit-before-window")))
            }
            "--exit-after-ms" => {
                o.exit_after_ms = Some(num("--exit-after-ms", value("--exit-after-ms")))
            }
            "--exit-code" => o.exit_code = num("--exit-code", value("--exit-code")),
            "--animate" => o.animate = true,
            "--print-env" => o.print_env = true,
            "--second-window" => o.second_window = true,
            "--popup" => o.popup = true,
            "--ignore-sigterm" => o.ignore_sigterm = true,
            "--adapter" => o.adapter = true,
            "--adapter-protocol" => {
                o.adapter_flag = true;
                o.adapter_cfg.protocol = num("--adapter-protocol", value("--adapter-protocol"));
            }
            "--adapter-hide" => {
                o.adapter_flag = true;
                let m = adapter::parse_hidden(&value("--adapter-hide"))
                    .unwrap_or_else(|e| usage_exit(e));
                o.adapter_cfg.hidden.push(m);
            }
            "--adapter-fault" => {
                o.adapter_flag = true;
                let f = adapter::parse_fault(&value("--adapter-fault"))
                    .unwrap_or_else(|e| usage_exit(e));
                o.adapter_cfg.faults.push(f);
            }
            "--adapter-nodes" => {
                o.adapter_flag = true;
                o.adapter_nodes = num("--adapter-nodes", value("--adapter-nodes"));
            }
            "--adapter-odd-nodes" => {
                o.adapter_flag = true;
                o.adapter_odd_nodes = true;
            }
            "--adapter-log-burst" => {
                o.adapter_flag = true;
                o.adapter_log_burst = num("--adapter-log-burst", value("--adapter-log-burst"));
            }
            "--adapter-log-rate" => {
                o.adapter_flag = true;
                o.adapter_log_rate = num("--adapter-log-rate", value("--adapter-log-rate"));
            }
            "--adapter-ext" => {
                o.adapter_flag = true;
                o.adapter_cfg.ext = true;
            }
            other => usage_exit(format!("unknown flag '{other}'")),
        }
    }
    if o.adapter_flag && !o.adapter {
        usage_exit("--adapter-* flags require --adapter".into());
    }
    o
}

/// Print one JSON object per line and flush.
#[expect(
    clippy::disallowed_methods,
    reason = "the event log on stdout is the fixture's interface (spec §12.1)"
)]
fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

struct Win {
    id: u32,
    index: u32,
    gc: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    click: Option<(i16, i16)>,
    ready: bool,
}

struct App {
    conn: RustConnection,
    wins: Vec<Win>,
    color_index: usize,
    anim_on: bool,
    animate: bool,
    /// `--adapter`: also report node clicks on stdout.
    adapter_mode: bool,
    adapter_nodes: u32,
    adapter_odd_nodes: bool,
    title: String,
    /// Input events (key, button, motion) handled so far.
    event_count: u64,
    last_clicked_node: Option<String>,
    /// Log entries (level, message) for the adapter, handed over before each poll; only filled
    /// with `--adapter-ext`.
    logs: Vec<(&'static str, String)>,
    log_enabled: bool,
    keysyms: Vec<u32>,
    per_keycode: usize,
    min_keycode: u8,
}

/// The `--adapter-odd-nodes` nodes, children of `window`: nodes a node-targeted input cannot use
/// (no bounds, hidden, empty, off the screen, malformed) and one with fractional bounds. They
/// carry raw bounds JSON (or none), so `hit_node` never finds them for a real press.
fn odd_nodes() -> Vec<Node> {
    let odd = |id: &str, visible: bool, bounds_json: Option<Value>| Node {
        id: id.into(),
        kind: "odd".into(),
        parent: Some("window".into()),
        label: Some(id.into()),
        visible,
        bounds: None,
        bounds_json,
        props: None,
    };
    let rect = |x: i64, y: i64, w: i64, h: i64| json!({"x": x, "y": y, "width": w, "height": h});
    vec![
        odd("odd-nobounds", true, None),
        odd("odd-hidden", false, Some(rect(100, 100, 20, 20))),
        odd("odd-empty", true, Some(rect(120, 120, 0, 10))),
        odd("odd-offscreen", true, Some(rect(-1000, -1000, 20, 20))),
        odd(
            "odd-float",
            true,
            Some(json!({"x": 10.5, "y": 20.25, "width": 21, "height": 9.5})),
        ),
        odd(
            "odd-bad",
            true,
            Some(json!({"x": "a", "y": 0, "width": 10, "height": 10})),
        ),
    ]
}

/// Bounds of the marker that follows the last click: 9x9, centred on the click.
fn marker_bounds((x, y): (i16, i16)) -> Bounds {
    Bounds {
        x: i32::from(x) - 4,
        y: i32::from(y) - 4,
        width: 9,
        height: 9,
    }
}

/// Bounds of `item-<i>` of `n`: a grid of non-overlapping cells over the `w` x `h` window,
/// with a 4 px margin inside each cell (none when the cell is tiny).
fn item_bounds(i: u32, n: u32, w: i32, h: i32) -> Bounds {
    let cols = (f64::from(n).sqrt().ceil() as u32).max(1);
    let rows = n.div_ceil(cols).max(1);
    let (cw, ch) = (w / cols as i32, h / rows as i32);
    let pad = if cw > 16 && ch > 16 { 4 } else { 0 };
    Bounds {
        x: (i % cols) as i32 * cw + pad,
        y: (i / cols) as i32 * ch + pad,
        width: (cw - 2 * pad).max(1),
        height: (ch - 2 * pad).max(1),
    }
}

fn contains(b: &Bounds, x: i16, y: i16) -> bool {
    (b.x..b.x + b.width).contains(&i32::from(x)) && (b.y..b.y + b.height).contains(&i32::from(y))
}

fn event_mask() -> EventMask {
    EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::FOCUS_CHANGE
}

impl App {
    fn background(&self) -> u32 {
        if self.animate {
            ANIM[usize::from(self.anim_on)]
        } else {
            PALETTE[self.color_index]
        }
    }

    fn fail(msg: impl std::fmt::Display) -> ! {
        exit_with(1, msg)
    }

    /// The scene exposed through the adapter: the main window, the click marker (after the
    /// first click), `--adapter-nodes` items and `--adapter-odd-nodes` nodes, in that order.
    fn scene(&self) -> Vec<Node> {
        let w = &self.wins[0];
        let (width, height) = (i32::from(w.width), i32::from(w.height));
        let mut nodes = vec![Node {
            id: "window".into(),
            kind: "window".into(),
            parent: None,
            label: Some(self.title.clone()),
            visible: true,
            bounds: Some(Bounds {
                x: 0,
                y: 0,
                width,
                height,
            }),
            bounds_json: None,
            props: None,
        }];
        if let Some(c) = w.click {
            nodes.push(Node {
                id: "marker".into(),
                kind: "marker".into(),
                parent: Some("window".into()),
                label: Some("marker".into()),
                visible: true,
                bounds: Some(marker_bounds(c)),
                bounds_json: None,
                props: None,
            });
        }
        for i in 0..self.adapter_nodes {
            nodes.push(Node {
                id: format!("item-{i}"),
                kind: "item".into(),
                parent: Some("window".into()),
                label: Some(format!("item {i}")),
                visible: true,
                bounds: Some(item_bounds(i, self.adapter_nodes, width, height)),
                bounds_json: None,
                props: Some(json!({"index": i})),
            });
        }
        if self.adapter_odd_nodes {
            nodes.extend(odd_nodes());
        }
        nodes
    }

    /// The frame of window 0 as RGBA8, the pixels `draw` puts on the X window: the background
    /// and the 9x9 marker of the last click, clipped to the window.
    fn frame_pixels(&self) -> (u32, u32, Vec<u8>) {
        let w = &self.wins[0];
        let (width, height) = (usize::from(w.width), usize::from(w.height));
        let rgb = |c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255];
        let background = rgb(self.background());
        let marker = rgb(MARKER);
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let in_marker = w.click.is_some_and(|(cx, cy)| {
                    (i64::from(cx) - 4..i64::from(cx) + 5).contains(&(x as i64))
                        && (i64::from(cy) - 4..i64::from(cy) + 5).contains(&(y as i64))
                });
                pixels.extend_from_slice(if in_marker { &marker } else { &background });
            }
        }
        (u32::from(w.width), u32::from(w.height), pixels)
    }

    /// An event of `Input.dispatchEvent`: printed as a `dispatched` line; a `pointer_down` also
    /// presses at its point on window 0 like an X button press of buttons 1-3 (the node hit
    /// before the marker moves, the click marker, a redraw, the event count and the
    /// `node_click` line), but prints no `button_press` line.
    fn handle_dispatched(&mut self, ev: &Value) -> Result<(), Box<dyn std::error::Error>> {
        let kind = ev.get("type").and_then(Value::as_str).unwrap_or("?");
        self.log("info", format!("dispatched {kind}"));
        let mut line = Map::new();
        line.insert("event".into(), json!("dispatched"));
        if let Some(fields) = ev.as_object() {
            line.extend(fields.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        emit(Value::Object(line));
        if ev.get("type").and_then(Value::as_str) != Some("pointer_down") {
            return Ok(());
        }
        let clamp = |key: &str| {
            let n = ev.get(key).and_then(Value::as_i64).unwrap_or(0);
            n.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16
        };
        let (x, y) = (clamp("x"), clamp("y"));
        self.event_count += 1;
        // before the marker moves
        let hit = self.hit_node(x, y);
        self.last_clicked_node.clone_from(&hit);
        self.wins[0].click = Some((x, y));
        self.draw(&self.wins[0])?;
        self.conn.flush()?;
        if self.adapter_mode
            && let Some(id) = hit
        {
            emit(json!({"event": "node_click", "id": id}));
        }
        Ok(())
    }

    /// Queue a log entry for the adapter (a no-op without `--adapter-ext`).
    fn log(&mut self, level: &'static str, message: String) {
        if self.log_enabled {
            self.logs.push((level, message));
        }
    }

    /// The node under a press at window coordinates: the marker (drawn on top) before the items.
    fn hit_node(&self, x: i16, y: i16) -> Option<String> {
        self.scene()
            .into_iter()
            .skip(1)
            .find(|n| n.bounds.is_some_and(|b| contains(&b, x, y)))
            .map(|n| n.id)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "window geometry, title and override-redirect are independent fixture knobs"
    )]
    fn create_window(
        &mut self,
        index: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        title: &str,
        override_redirect: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let screen = &self.conn.setup().roots[0];
        let (root, visual) = (screen.root, screen.root_visual);
        let id = self.conn.generate_id()?;
        let aux = CreateWindowAux::new()
            .background_pixel(PALETTE[0])
            .event_mask(event_mask())
            .override_redirect(u32::from(override_redirect));
        self.conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            id,
            root,
            x,
            y,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &aux,
        )?;
        let net_wm_name = self.conn.intern_atom(false, b"_NET_WM_NAME")?.reply()?.atom;
        let utf8 = self.conn.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
        self.conn.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )?;
        self.conn
            .change_property8(PropMode::REPLACE, id, net_wm_name, utf8, title.as_bytes())?;
        self.conn.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"scryport-echo\0ScryportEcho\0",
        )?;
        let gc = self.conn.generate_id()?;
        self.conn
            .create_gc(gc, id, &CreateGCAux::new().foreground(PALETTE[0]))?;
        self.wins.push(Win {
            id,
            index,
            gc,
            x,
            y,
            width,
            height,
            click: None,
            ready: false,
        });
        Ok(())
    }

    fn map(&self, index: u32) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(w) = self.wins.iter().find(|w| w.index == index) {
            self.conn.map_window(w.id)?;
        }
        Ok(())
    }

    fn draw(&self, w: &Win) -> Result<(), Box<dyn std::error::Error>> {
        self.conn
            .change_gc(w.gc, &ChangeGCAux::new().foreground(self.background()))?;
        self.conn.poly_fill_rectangle(
            w.id,
            w.gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: w.width,
                height: w.height,
            }],
        )?;
        if let Some((cx, cy)) = w.click {
            self.conn
                .change_gc(w.gc, &ChangeGCAux::new().foreground(MARKER))?;
            self.conn.poly_fill_rectangle(
                w.id,
                w.gc,
                &[Rectangle {
                    x: cx - 4,
                    y: cy - 4,
                    width: 9,
                    height: 9,
                }],
            )?;
        }
        Ok(())
    }

    fn redraw_all(&self) -> Result<(), Box<dyn std::error::Error>> {
        for w in &self.wins {
            if w.ready {
                self.draw(w)?;
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    fn index_of(&self, id: u32) -> Option<usize> {
        self.wins.iter().position(|w| w.id == id)
    }

    fn keysym(&self, keycode: u8, state: u16) -> u32 {
        let base = usize::from(keycode.saturating_sub(self.min_keycode)) * self.per_keycode;
        let col = |c: usize| self.keysyms.get(base + c).copied().unwrap_or(0);
        let shift = state & u16::from(KeyButMask::SHIFT) != 0;
        if shift && self.per_keycode > 1 && col(1) != 0 {
            col(1)
        } else {
            col(0)
        }
    }

    fn handle(&mut self, ev: Event) -> Result<(), Box<dyn std::error::Error>> {
        match ev {
            Event::Expose(e) => {
                if let Some(i) = self.index_of(e.window)
                    && e.count == 0
                {
                    let first = !self.wins[i].ready;
                    self.wins[i].ready = true;
                    self.draw(&self.wins[i])?;
                    self.conn.flush()?;
                    if first {
                        let w = &self.wins[i];
                        emit(json!({"event": "ready", "win": w.index,
                            "id": format!("0x{:x}", w.id),
                            "width": w.width, "height": w.height}));
                    }
                }
            }
            Event::ConfigureNotify(e) => {
                if let Some(i) = self.index_of(e.window) {
                    let w = &mut self.wins[i];
                    let changed = (w.x, w.y, w.width, w.height) != (e.x, e.y, e.width, e.height);
                    (w.x, w.y, w.width, w.height) = (e.x, e.y, e.width, e.height);
                    if changed {
                        emit(json!({"event": "configure", "win": w.index,
                            "x": e.x, "y": e.y, "width": e.width, "height": e.height}));
                    }
                    if w.ready {
                        self.draw(&self.wins[i])?;
                        self.conn.flush()?;
                    }
                }
            }
            Event::ButtonPress(e) | Event::ButtonRelease(e) => {
                let press = matches!(ev, Event::ButtonPress(_));
                if let Some(i) = self.index_of(e.event) {
                    let win = self.wins[i].index;
                    self.event_count += 1;
                    if press {
                        self.log(
                            "info",
                            format!("button_press {} {} {}", e.detail, e.event_x, e.event_y),
                        );
                    }
                    let mut hit = None;
                    if press && (1..=3).contains(&e.detail) {
                        if i == 0 {
                            // before the marker moves
                            hit = self.hit_node(e.event_x, e.event_y);
                            self.last_clicked_node.clone_from(&hit);
                        }
                        self.wins[i].click = Some((e.event_x, e.event_y));
                        self.draw(&self.wins[i])?;
                        self.conn.flush()?;
                    }
                    emit(json!({
                        "event": if press { "button_press" } else { "button_release" },
                        "win": win, "button": e.detail, "x": e.event_x, "y": e.event_y,
                        "root_x": e.root_x, "root_y": e.root_y,
                        "state": u16::from(e.state), "time": e.time,
                    }));
                    if self.adapter_mode
                        && let Some(id) = hit
                    {
                        emit(json!({"event": "node_click", "id": id}));
                    }
                }
            }
            Event::MotionNotify(e) => {
                if let Some(i) = self.index_of(e.event) {
                    self.event_count += 1;
                    emit(json!({"event": "motion", "win": self.wins[i].index,
                        "x": e.event_x, "y": e.event_y,
                        "root_x": e.root_x, "root_y": e.root_y,
                        "state": u16::from(e.state), "time": e.time}));
                }
            }
            Event::KeyPress(e) | Event::KeyRelease(e) => {
                let press = matches!(ev, Event::KeyPress(_));
                if let Some(i) = self.index_of(e.event) {
                    self.event_count += 1;
                    let state = u16::from(e.state);
                    let sym = self.keysym(e.detail, state);
                    if press {
                        self.log("info", format!("key_press 0x{sym:x}"));
                    }
                    let ch = (0x20..=0x7E)
                        .contains(&sym)
                        .then(|| char::from(sym as u8).to_string());
                    emit(json!({
                        "event": if press { "key_press" } else { "key_release" },
                        "win": self.wins[i].index, "keycode": e.detail,
                        "keysym": format!("0x{sym:x}"), "char": ch,
                        "state": state, "time": e.time,
                    }));
                    if press {
                        self.color_index = (self.color_index + 1) % PALETTE.len();
                        self.redraw_all()?;
                    }
                }
            }
            Event::FocusIn(e) | Event::FocusOut(e) => {
                if e.mode == NotifyMode::NORMAL
                    && let Some(i) = self.index_of(e.event)
                {
                    let name = if matches!(ev, Event::FocusIn(_)) {
                        "focus_in"
                    } else {
                        "focus_out"
                    };
                    emit(json!({"event": name, "win": self.wins[i].index}));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl AppView for App {
    fn state(&self) -> Value {
        json!({
            "background": format!("#{:06x}", self.background()),
            "last_click": self.wins[0].click.map(|(x, y)| json!({"x": x, "y": y})),
            "event_count": self.event_count,
            "last_clicked_node": self.last_clicked_node,
        })
    }

    fn nodes(&self) -> Vec<Node> {
        self.scene()
    }

    fn frame(&self) -> Option<(u32, u32, Vec<u8>)> {
        Some(self.frame_pixels())
    }
}

fn run(o: Opts) -> Result<(), Box<dyn std::error::Error>> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the fixture is an ordinary X11 client and must follow the DISPLAY scryport sets"
    )]
    let (conn, _screen) = RustConnection::connect(None)?;
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
    let mut app = App {
        conn,
        wins: Vec::new(),
        color_index: 0,
        anim_on: false,
        animate: o.animate,
        adapter_mode: o.adapter,
        adapter_nodes: o.adapter_nodes,
        adapter_odd_nodes: o.adapter_odd_nodes,
        title: o.title.clone(),
        event_count: 0,
        last_clicked_node: None,
        logs: Vec::new(),
        log_enabled: o.adapter && o.adapter_cfg.ext,
        keysyms: map.keysyms,
        per_keycode: usize::from(map.keysyms_per_keycode),
        min_keycode: min,
    };
    app.create_window(0, o.x, o.y, o.width, o.height, &o.title, false)?;
    if o.second_window {
        let x2 = i16::try_from(i32::from(o.x) + i32::from(o.width) + 10)?;
        app.create_window(1, x2, o.y, 320, 240, &format!("{}-2", o.title), false)?;
    }
    if o.popup {
        app.create_window(2, 50, 50, 100, 50, "popup", true)?;
    }
    app.conn.flush()?;

    if o.delay_ms > 0 {
        std::thread::sleep(Duration::from_millis(o.delay_ms));
    }
    app.map(0)?;
    let mapped_at = Instant::now();
    if o.second_window {
        app.map(1)?;
    }
    if o.popup {
        app.map(2)?;
    }
    app.conn.flush()?;

    // Connects once, or not at all (SCRYPORT_DEBUG_SOCKET unset or empty, connect failed).
    let mut adapter = if o.adapter {
        adapter::Adapter::connect_from_env(o.adapter_cfg)
    } else {
        None
    };
    if let Some(a) = adapter.as_mut()
        && app.log_enabled
    {
        // The handshake happens in a later poll, so these are queued before the subscription.
        a.log("info", "echo started");
        for i in 0..o.adapter_log_burst {
            a.log("debug", &format!("burst {i}"));
        }
    }
    let mut next_anim = Instant::now() + ANIM_PERIOD;
    let mut next_frame = Instant::now();
    let mut loop_frame: u64 = 0;
    loop {
        while let Some(ev) = app.conn.poll_for_event()? {
            app.handle(ev)?;
        }
        let now = Instant::now();
        if let Some(ms) = o.exit_after_ms
            && now.duration_since(mapped_at) >= Duration::from_millis(ms)
        {
            exit_with(o.exit_code, format_args!("exiting with {}", o.exit_code));
        }
        if app.animate && now >= next_anim {
            app.anim_on = !app.anim_on;
            next_anim = now + ANIM_PERIOD;
            app.redraw_all()?;
        }
        if o.adapter {
            // 16 ms frame loop: events, animation, then one adapter poll per frame
            loop_frame += 1;
            if let Some(a) = adapter.as_mut() {
                for (level, message) in app.logs.drain(..) {
                    a.log(level, &message);
                }
                for i in 0..o.adapter_log_rate {
                    a.log("debug", &format!("tick {loop_frame} {i}"));
                }
            }
            if adapter.is_none() {
                // Started outside scryport: logs never pile up (doc/phase5.md §6.4).
                app.logs.clear();
            }
            let events = adapter.as_mut().map(|a| a.poll(&app)).unwrap_or_default();
            for ev in &events {
                app.handle_dispatched(ev)?;
            }
            next_frame += FRAME_PERIOD;
            let now = Instant::now();
            if next_frame > now {
                std::thread::sleep(next_frame - now);
            } else {
                next_frame = now;
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn main() {
    let o = parse_args();
    if o.ignore_sigterm {
        // SAFETY: installing SIG_IGN for SIGTERM has no preconditions.
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    }
    if let Some(code) = o.exit_before_window {
        exit_with(code, "exiting before window");
    }
    if o.print_env {
        let vars: Map<String, Value> = std::env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    Value::String(v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        emit(json!({"event": "env", "vars": vars}));
    }
    if let Err(e) = run(o) {
        App::fail(e);
    }
}
