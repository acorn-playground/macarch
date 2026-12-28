//! Boots a Classic: waits for the desktop, types its start at the command
//! line, then watches for the game asking for another of its discs and puts
//! it in. It's stepped every so often by whoever runs the machine: the app,
//! or a test.

use crate::arm::clock;
use crate::keyboard::key_named;
use crate::machine::{InputAction, InputEvent, Machine};
use arc_media::classics::{Game, new_icon_bar_icon, requested_disc};
use arc_media::floppy::SharedFloppy;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LaunchEvent {
    /// The command's been typed.
    Started,
    /// The game asked for the disc of this index, and it's gone in.
    Inserted(usize),
    /// Its icon on the icon bar's been clicked.
    ClickedIconBar,
}

/// Clicking the game's icon on the icon bar.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Click {
    /// For it to appear (when it did, and since when the discs have been
    /// quiet, in seconds).
    Waiting {
        icon_since: Option<f64>,
        quiet_since: Option<f64>,
    },
    /// Steering the pointer to it.
    Steering((i64, i64)),
    Done,
}

pub struct ClassicLauncher {
    pub game: Game,
    /// The floppies, in the game's order (drive 0 has the first).
    floppies: Vec<SharedFloppy>,
    pub current_disc: usize,
    pub started: bool,
    desktop_at: Option<f64>,
    text_mark: u64,
    /// Recent text the game has printed, to find prompts across steps.
    window: String,
    /// A swap under way: the disc to go in, and when.
    swap: Option<(usize, f64)>,
    risc_os_2: bool,
    click: Click,
}

impl ClassicLauncher {
    /// The machine must have been made for the game, with the first
    /// floppy in (or the hard disc fitted).
    pub fn new(game: Game, floppies: Vec<SharedFloppy>, m: &Machine) -> Self {
        let version = &m.rom.version_string;
        let risc_os_2 = version.starts_with("RISC OS 2") || version.starts_with("Arthur");
        // (RISC OS 3's icon bar: RISC OS 2's lays out differently, and its
        // player is told to click.)
        let clicks = game.click_icon_bar == Some(true) && !risc_os_2;
        ClassicLauncher {
            game,
            floppies,
            current_disc: 0,
            started: false,
            desktop_at: None,
            text_mark: m.bus.swis.text.total_appended,
            window: String::new(),
            swap: None,
            risc_os_2,
            click: if clicks { Click::Waiting { icon_since: None, quiet_since: None } } else { Click::Done },
        }
    }

    /// Advances the launch; returns what happened, if anything.
    pub fn step(&mut self, m: &mut Machine) -> Option<LaunchEvent> {
        if !self.started {
            return self.start_when_ready(m);
        }
        if let Some((index, due)) = self.swap {
            if m.seconds() < due {
                return None;
            }
            m.insert_floppy(self.floppies[index].clone(), 0);
            self.current_disc = index;
            self.swap = None;
            return Some(LaunchEvent::Inserted(index));
        }
        if let Some(event) = self.click_icon_bar(m) {
            return Some(event);
        }
        self.read_new_text(m);
        if self.floppies.len() > 1
            && let Some(wanted) = requested_disc(&self.window, self.game.floppies())
            && wanted != self.current_disc
            && wanted < self.floppies.len()
        {
            self.window.clear();
            self.insert(wanted, m);
        }
        None
    }

    /// Puts another of the game's discs in (out, a moment, then in, as a
    /// person would); `step` finishes it.
    pub fn insert(&mut self, index: usize, m: &mut Machine) {
        if index < self.floppies.len() {
            m.eject_floppy(0);
            self.swap = Some((index, m.seconds() + 1.0));
        }
    }

    fn click_icon_bar(&mut self, m: &mut Machine) -> Option<LaunchEvent> {
        let (now, f) = (m.seconds(), m.current_frame());
        match self.click {
            Click::Waiting { icon_since, quiet_since } => {
                // Clicked once it's finished loading: the disc quiet a while
                // (or, for a game that keeps its drive going, after a while).
                let Some((x, y)) = new_icon_bar_icon(&f.pixels, f.width, f.height) else {
                    self.click = Click::Waiting { icon_since: None, quiet_since: None };
                    return None;
                };
                let icon = icon_since.unwrap_or(now);
                let quiet = (!m.discs_busy()).then(|| quiet_since.unwrap_or(now));
                self.click = if quiet.is_some_and(|since| now - since >= 4.0) || now - icon >= 20.0 {
                    Click::Steering((x as i64, y as i64))
                } else {
                    Click::Waiting { icon_since: Some(icon), quiet_since: quiet }
                };
                None
            }
            Click::Steering((x, y)) => {
                let scale_y = f.scale_y;
                let p = m.bus.vidc.pointer_hotspot(&m.bus.memc);
                let (ex, ey) = (x - p.0, y - p.1);
                if ex.abs() <= 1 && ey.abs() <= 1 {
                    let select = key_named("select")?;
                    let tick = m.ticks();
                    m.schedule(InputEvent { tick, action: InputAction::KeyDown(select) });
                    let tick = tick + clock::milliseconds(80);
                    m.schedule(InputEvent { tick, action: InputAction::KeyUp(select) });
                    self.click = Click::Done;
                    return Some(LaunchEvent::ClickedIconBar);
                }
                // About a count a pixel across; down, a count an OS unit.
                m.mouse_move(ex.clamp(-60, 60), (-ey * scale_y).clamp(-60, 60));
                None
            }
            Click::Done => None,
        }
    }

    fn start_when_ready(&mut self, m: &mut Machine) -> Option<LaunchEvent> {
        let Some(at) = self.desktop_at else {
            self.read_new_text(m);
            // RISC OS 3 puts its Apps icon on the icon bar last; RISC OS 2
            // has none, but labels the floppy ":0" (after its sprite, "D").
            // A slow start is given up waiting for after 60 seconds.
            let ready = self.window.contains(if self.risc_os_2 { "D:0" } else { "Apps" });
            if ready || m.seconds() > 60.0 {
                self.desktop_at = Some(m.seconds());
            }
            return None;
        };
        if m.seconds() < at + if self.risc_os_2 { 3.0 } else { 1.0 } {
            return None;
        }
        const F12: u8 = 0x0C;
        let now = m.ticks();
        m.schedule(InputEvent { tick: now, action: InputAction::KeyDown(F12) });
        m.schedule(InputEvent { tick: now + clock::milliseconds(120), action: InputAction::KeyUp(F12) });
        m.schedule_typing(&self.game.command_line(self.risc_os_2), Some(now + clock::milliseconds(900)), 50);
        self.started = true;
        self.window.clear();
        self.text_mark = m.bus.swis.text.total_appended;
        Some(LaunchEvent::Started)
    }

    fn read_new_text(&mut self, m: &Machine) {
        let text = &m.bus.swis.text;
        let total = text.total_appended;
        let fresh = total.wrapping_sub(self.text_mark).min(text.len() as u64) as usize;
        self.text_mark = total;
        for &b in text.last(fresh) {
            match b {
                b'\n' | b'\r' => self.window.push(' '),
                b' '..=b'~' => self.window.push(b as char),
                _ => {}
            }
        }
        // (It's all ASCII.)
        self.window.drain(..self.window.len().saturating_sub(400));
    }
}
