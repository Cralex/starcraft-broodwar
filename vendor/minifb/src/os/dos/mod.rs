// scbw (vendor/minifb): the DOS backend. The game is built for wasm32-wasip1, translated to C
// by wasm2c and linked with a DJGPP host (dos/host in the scbw tree) that owns the screen,
// mouse and keyboard. One "window" is the whole 640x480 screen; every window draws to it and
// the input goes to the window drawn last, as in the browser backend.
#![cfg(target_os = "wasi")]

use crate::{
    check_buffer_size, key_handler::KeyHandler, CursorStyle, Icon, InputCallback, Key, KeyRepeat,
    MenuHandle, MenuItem, MenuItemHandle, MouseButton, MouseMode, Result, UnixMenu, UnixMenuItem,
    WindowOptions,
};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WebDisplayHandle, WebWindowHandle, WindowHandle,
};
use std::{cell::RefCell, ffi::c_void, rc::Rc, time::Duration};

#[link(wasm_import_module = "dos")]
unsafe extern "C" {
    /// Shows a 0RGB frame of `w` x `h` pixels.
    fn present(rgb: *const u32, w: u32, h: u32);
    /// Shows an 8-bit frame of `w` x `h` pixels in the palette `pal` (256 x RGB).
    fn present8(idx: *const u8, pal: *const u8, w: u32, h: u32);
    /// Writes x, y (screen pixels) and the button bits (1 left, 2 right, 4 middle).
    fn mouse(out: *mut i32);
    /// The next keyboard event, or -1: a set 1 scancode, +0x100 for an E0 prefix, +0x8000
    /// for a release.
    fn key() -> i32;
    /// Lets the host's sound driver refill its buffer from the game's mixer (also done on
    /// every `present`): loops that wait for sound to play without drawing need it.
    fn audio_pump();
    /// The sound the host has taken from the mixer but not played yet, in frames of the
    /// mixer's rate (its sound driver writes ahead of the card).
    #[link_name = "audio_ahead"]
    fn host_audio_ahead() -> i32;
}

/// The next shown frame as 8-bit pixels and a palette (`set_indexed_frame`).
struct Indexed {
    idx: Vec<u8>,
    pal: [[u8; 3]; 256],
    fresh: bool,
}

/// The frame the next `update_with_buffer` shows, given as the 8-bit pixels and palette its
/// 0RGB buffer would have been made from: the host shows them as they are (a 256-color
/// mode), and the caller can skip the conversion to 0RGB.
pub fn set_indexed_frame(idx: &[u8], pal: &[[u8; 3]; 256]) {
    INDEXED.with(|f| {
        let mut f = f.borrow_mut();
        f.idx.clear();
        f.idx.extend_from_slice(idx);
        f.pal = *pal;
        f.fresh = true;
    });
}

/// Lets the host refill the sound card now: for long work between frames (loading).
pub fn pump_audio() {
    unsafe { audio_pump() };
}

/// `audio_ahead`: how long the sound the mixer gave the host waits before it is heard, in
/// frames of the mixer's rate.
pub fn audio_ahead() -> u32 {
    unsafe { host_audio_ahead() }.max(0) as u32
}

thread_local! {
    static INDEXED: RefCell<Indexed> = const { RefCell::new(Indexed { idx: Vec::new(), pal: [[0; 3]; 256], fresh: false }) };
    static CURRENT: RefCell<Option<Rc<RefCell<KeyHandler>>>> = const { RefCell::new(None) };
    static MODS: RefCell<Mods> = const { RefCell::new(Mods { shift_l: false, shift_r: false, ctrl: false, alt: false, caps: false }) };
}

struct Mods {
    shift_l: bool,
    shift_r: bool,
    ctrl: bool,
    alt: bool,
    caps: bool,
}

/// Set 1 scancode (+0x100 for E0) to key.
fn scan_to_key(sc: u32) -> Key {
    use Key::*;
    match sc {
        0x01 => Escape, 0x02 => Key1, 0x03 => Key2, 0x04 => Key3, 0x05 => Key4, 0x06 => Key5,
        0x07 => Key6, 0x08 => Key7, 0x09 => Key8, 0x0a => Key9, 0x0b => Key0, 0x0c => Minus,
        0x0d => Equal, 0x0e => Backspace, 0x0f => Tab, 0x10 => Q, 0x11 => W, 0x12 => E,
        0x13 => R, 0x14 => T, 0x15 => Y, 0x16 => U, 0x17 => I, 0x18 => O, 0x19 => P,
        0x1a => LeftBracket, 0x1b => RightBracket, 0x1c => Enter, 0x1d => LeftCtrl, 0x1e => A,
        0x1f => S, 0x20 => D, 0x21 => F, 0x22 => G, 0x23 => H, 0x24 => J, 0x25 => K, 0x26 => L,
        0x27 => Semicolon, 0x28 => Apostrophe, 0x29 => Backquote, 0x2a => LeftShift,
        0x2b => Backslash, 0x2c => Z, 0x2d => X, 0x2e => C, 0x2f => V, 0x30 => B, 0x31 => N,
        0x32 => M, 0x33 => Comma, 0x34 => Period, 0x35 => Slash, 0x36 => RightShift,
        0x37 => NumPadAsterisk, 0x38 => LeftAlt, 0x39 => Space, 0x3a => CapsLock, 0x3b => F1,
        0x3c => F2, 0x3d => F3, 0x3e => F4, 0x3f => F5, 0x40 => F6, 0x41 => F7, 0x42 => F8,
        0x43 => F9, 0x44 => F10, 0x45 => NumLock, 0x46 => ScrollLock, 0x47 => NumPad7,
        0x48 => NumPad8, 0x49 => NumPad9, 0x4a => NumPadMinus, 0x4b => NumPad4, 0x4c => NumPad5,
        0x4d => NumPad6, 0x4e => NumPadPlus, 0x4f => NumPad1, 0x50 => NumPad2, 0x51 => NumPad3,
        0x52 => NumPad0, 0x53 => NumPadDot, 0x57 => F11, 0x58 => F12,
        0x11c => NumPadEnter, 0x11d => RightCtrl, 0x135 => NumPadSlash, 0x138 => RightAlt,
        0x147 => Home, 0x148 => Up, 0x149 => PageUp, 0x14b => Left, 0x14d => Right, 0x14f => End,
        0x150 => Down, 0x151 => PageDown, 0x152 => Insert, 0x153 => Delete, 0x15b => LeftSuper,
        0x15c => RightSuper, 0x15d => Menu,
        _ => Unknown,
    }
}

/// The character a key types on a US keyboard (as Windows' WM_CHAR would), if any.
fn key_char(sc: u32, m: &Mods) -> Option<u32> {
    const LOWER: &[u8; 0x3a] = b"\0\x1b1234567890-=\x08\tqwertyuiop[]\r\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
    const UPPER: &[u8; 0x3a] = b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\r\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";
    if m.alt {
        return None;
    }
    if sc == 0x11c {
        return Some(13);
    }
    if sc == 0x135 {
        return Some('/' as u32);
    }
    let c = *LOWER.get(sc as usize)?;
    if c == 0 {
        return None;
    }
    if m.ctrl {
        return c.is_ascii_alphabetic().then(|| c as u32 & 0x1f);
    }
    let shift = m.shift_l || m.shift_r;
    let upper = if c.is_ascii_alphabetic() { shift != m.caps } else { shift };
    Some(if upper { UPPER[sc as usize] } else { c } as u32)
}

thread_local! {
    /// Releases held back to the next batch: their key went down in the same batch, and
    /// the press must be seen for a frame first.
    static DEFERRED: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

/// Moves the host's queued keyboard events into the current window's key state.
fn pump_keys() {
    let mut pressed_now: Vec<u32> = Vec::new();
    let mut held: Vec<i32> = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    held.reverse();
    loop {
        let ev = match held.pop() {
            Some(ev) => ev,
            None => unsafe { key() },
        };
        if ev < 0 {
            return;
        }
        if ev & 0x8000 != 0 && pressed_now.contains(&((ev & 0x1ff) as u32)) {
            DEFERRED.with(|d| d.borrow_mut().push(ev));
            continue;
        }
        if ev & 0x8000 == 0 {
            pressed_now.push((ev & 0x1ff) as u32);
        }
        let down = ev & 0x8000 == 0;
        let sc = (ev & 0x1ff) as u32;
        let ch = MODS.with(|m| {
            let mut m = m.borrow_mut();
            match sc {
                0x2a => m.shift_l = down,
                0x36 => m.shift_r = down,
                0x1d | 0x11d => m.ctrl = down,
                0x38 | 0x138 => m.alt = down,
                0x3a if down => m.caps = !m.caps,
                _ => {}
            }
            if down { key_char(sc, &m) } else { None }
        });
        let Some(kh) = CURRENT.with(|c| c.borrow().clone()) else { continue };
        let mut kh = kh.borrow_mut();
        kh.set_key_state(scan_to_key(sc), down);
        if let (Some(c), Some(cb)) = (ch, kh.key_callback.as_mut()) {
            cb.add_char(c);
        }
    }
}

fn mouse_state() -> (i32, i32, i32) {
    let mut m = [0i32; 3];
    unsafe { mouse(m.as_mut_ptr()) };
    (m[0], m[1], m[2])
}

pub struct Window {
    width: u32,
    height: u32,
    key_handler: Rc<RefCell<KeyHandler>>,
    menu_counter: MenuHandle,
    menus: Vec<UnixMenu>,
}

impl Window {
    pub fn new(_name: &str, width: usize, height: usize, _opts: WindowOptions) -> Result<Window> {
        let key_handler = Rc::new(RefCell::new(KeyHandler::new()));
        CURRENT.with(|c| *c.borrow_mut() = Some(key_handler.clone()));
        Ok(Window { width: width as u32, height: height as u32, key_handler, menu_counter: MenuHandle(0), menus: Vec::new() })
    }

    pub fn set_title(&mut self, _title: &str) {}
    pub fn set_rate(&mut self, _rate: Option<Duration>) {}
    pub fn get_delta_time(&self) -> Option<Duration> {
        None
    }
    pub fn update_rate(&mut self) {}
    pub fn get_window_handle(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn topmost(&self, _topmost: bool) {}
    pub fn set_background_color(&mut self, _bg_color: u32) {}
    pub fn set_cursor_visibility(&mut self, _visibility: bool) {}

    pub fn update_with_buffer_stride(&mut self, buffer: &[u32], buf_width: usize, buf_height: usize, buf_stride: usize) -> Result<()> {
        check_buffer_size(buffer, buf_width, buf_height, buf_stride)?;
        self.update_with_buffer(buffer)
    }

    pub fn update_with_buffer(&mut self, buffer: &[u32]) -> Result<()> {
        check_buffer_size(buffer, self.width as usize, self.height as usize, self.width as usize)?;
        let (w, h) = (self.width, self.height);
        let indexed = INDEXED.with(|f| {
            let mut f = f.borrow_mut();
            let ok = f.fresh && f.idx.len() == (w * h) as usize;
            if ok {
                unsafe { present8(f.idx.as_ptr(), f.pal.as_ptr() as *const u8, w, h) };
            }
            f.fresh = false;
            ok
        });
        if !indexed {
            unsafe { present(buffer.as_ptr(), w, h) };
        }
        self.update();
        Ok(())
    }

    pub fn update(&mut self) {
        // The window drawn last gets the input.
        CURRENT.with(|c| *c.borrow_mut() = Some(self.key_handler.clone()));
        // Previous levels before this batch of events, durations after it (key_handler.rs).
        self.key_handler.borrow_mut().snapshot_prev();
        pump_keys();
        self.key_handler.borrow_mut().advance_durations();
        unsafe { audio_pump() };
    }

    pub fn set_icon(&mut self, _icon: Icon) {}
    pub fn set_position(&mut self, _x: isize, _y: isize) {}
    pub fn get_position(&self) -> (isize, isize) {
        (0, 0)
    }
    pub fn get_size(&self) -> (usize, usize) {
        (self.width as usize, self.height as usize)
    }

    pub fn get_mouse_pos(&self, mode: MouseMode) -> Option<(f32, f32)> {
        let (x, y, _) = mouse_state();
        mode.get_pos(x as f32, y as f32, 1.0, self.width as f32, self.height as f32)
    }

    pub fn get_unscaled_mouse_pos(&self, mode: MouseMode) -> Option<(f32, f32)> {
        self.get_mouse_pos(mode)
    }

    pub fn get_mouse_down(&self, button: MouseButton) -> bool {
        let (_, _, b) = mouse_state();
        match button {
            MouseButton::Left => b & 1 != 0,
            MouseButton::Right => b & 2 != 0,
            MouseButton::Middle => b & 4 != 0,
            _ => false,
        }
    }

    pub fn get_scroll_wheel(&self) -> Option<(f32, f32)> {
        None
    }
    pub fn set_cursor_style(&mut self, _cursor: CursorStyle) {}
    pub fn get_keys(&self) -> Vec<Key> {
        self.key_handler.borrow().get_keys()
    }
    pub fn get_keys_pressed(&self, repeat: KeyRepeat) -> Vec<Key> {
        self.key_handler.borrow().get_keys_pressed(repeat)
    }
    pub fn is_key_down(&self, key: Key) -> bool {
        self.key_handler.borrow().is_key_down(key)
    }
    pub fn set_key_repeat_delay(&mut self, delay: f32) {
        self.key_handler.borrow_mut().set_key_repeat_delay(delay)
    }
    pub fn set_key_repeat_rate(&mut self, rate: f32) {
        self.key_handler.borrow_mut().set_key_repeat_rate(rate)
    }
    pub fn is_key_pressed(&self, key: Key, repeat: KeyRepeat) -> bool {
        self.key_handler.borrow().is_key_pressed(key, repeat)
    }
    pub fn is_key_released(&self, key: Key) -> bool {
        self.key_handler.borrow().is_key_released(key)
    }
    pub fn set_input_callback(&mut self, callback: Box<dyn InputCallback>) {
        self.key_handler.borrow_mut().set_input_callback(callback)
    }
    pub fn is_open(&self) -> bool {
        true
    }
    pub fn get_keys_released(&self) -> Vec<Key> {
        self.key_handler.borrow().get_keys_released()
    }
    pub fn is_active(&self) -> bool {
        true
    }

    fn next_menu_handle(&mut self) -> MenuHandle {
        let handle = self.menu_counter;
        self.menu_counter.0 += 1;
        handle
    }
    pub fn add_menu(&mut self, menu: &Menu) -> MenuHandle {
        let handle = self.next_menu_handle();
        let mut menu = menu.internal.clone();
        menu.handle = handle;
        self.menus.push(menu);
        handle
    }
    pub fn remove_menu(&mut self, handle: MenuHandle) {
        self.menus.retain(|menu| menu.handle != handle);
    }
    pub fn is_menu_pressed(&mut self) -> Option<usize> {
        None
    }
}

pub struct Menu {
    pub internal: UnixMenu,
}

impl Menu {
    pub fn new(name: &str) -> Result<Menu> {
        Ok(Menu { internal: UnixMenu { handle: MenuHandle(0), item_counter: MenuItemHandle(0), name: name.to_owned(), items: Vec::new() } })
    }
    pub fn add_sub_menu(&mut self, _name: &str, _sub_menu: &Menu) {}
    pub fn add_menu_item(&mut self, item: &MenuItem) -> MenuItemHandle {
        let handle = self.internal.item_counter;
        self.internal.item_counter.0 += 1;
        self.internal.items.push(UnixMenuItem {
            sub_menu: None,
            handle,
            id: item.id,
            label: item.label.clone(),
            enabled: item.enabled,
            key: item.key,
            modifier: item.modifier,
        });
        handle
    }
    pub fn remove_item(&mut self, _handle: &MenuItemHandle) {}
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Web(WebWindowHandle::new(0));
        unsafe { Ok(WindowHandle::borrow_raw(raw)) }
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Web(WebDisplayHandle::new());
        unsafe { Ok(DisplayHandle::borrow_raw(raw)) }
    }
}
