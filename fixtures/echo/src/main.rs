//! Deterministic X11 test fixture (spec §12.1): prints every input event as one JSON line on
//! stdout and renders a palette background plus a marker at the last click.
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
            other => usage_exit(format!("unknown flag '{other}'")),
        }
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
    keysyms: Vec<u32>,
    per_keycode: usize,
    min_keycode: u8,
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
                    if press && (1..=3).contains(&e.detail) {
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
                }
            }
            Event::MotionNotify(e) => {
                if let Some(i) = self.index_of(e.event) {
                    emit(json!({"event": "motion", "win": self.wins[i].index,
                        "x": e.event_x, "y": e.event_y,
                        "root_x": e.root_x, "root_y": e.root_y,
                        "state": u16::from(e.state), "time": e.time}));
                }
            }
            Event::KeyPress(e) | Event::KeyRelease(e) => {
                let press = matches!(ev, Event::KeyPress(_));
                if let Some(i) = self.index_of(e.event) {
                    let state = u16::from(e.state);
                    let sym = self.keysym(e.detail, state);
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

    let mut next_anim = Instant::now() + ANIM_PERIOD;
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
        std::thread::sleep(Duration::from_millis(2));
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
