//! Playable map viewer on the faithful engine (`bw::State`): terrain, fog of war,
//! sprites, selection, the console HUD and player commands.

use crate::bw::{self, list::NIL};
use crate::storage::Storage;
use crate::todo_port;
use crate::dat::{self, Dat};
use crate::grp::{Blend, Grp};
use crate::map::{self, Chk, Tileset};
use std::cell::RefCell;
use std::io;

pub fn pcx(d: &[u8]) -> (usize, usize, Vec<u8>) {
    let r16 = |o: usize| u16::from_le_bytes([d[o], d[o + 1]]) as usize;
    let (w, h, bpl) = (r16(8) - r16(4) + 1, r16(10) - r16(6) + 1, r16(66));
    let mut out = Vec::with_capacity(bpl * h);
    let mut p = 128;
    while out.len() < bpl * h && p < d.len() {
        let b = d[p];
        p += 1;
        if b >= 0xC0 {
            let v = d.get(p).copied().unwrap_or(0);
            p += 1;
            out.extend(std::iter::repeat_n(v, (b & 0x3F) as usize));
        } else {
            out.push(b);
        }
    }
    out.resize(bpl * h, 0);
    let px = (0..h).flat_map(|y| out[y * bpl..y * bpl + w].to_vec()).collect();
    (w, h, px)
}

pub struct Assets {
    pub files: Storage,
    /// Engine data (dat tables, iscript, GRP sizes, LO files).
    pub bw: bw::load::Loaded,
    /// The scenario archive (.scm/.scx) of the map being played, if it came from one.
    pub map_mpq: Option<crate::mpq::Mpq>,
    /// `GameSetup::map_dir` of the game being played.
    pub map_dir: Option<String>,
    image_names: Vec<String>,
    grps: RefCell<Vec<Option<Option<std::rc::Rc<Grp>>>>>,
}

impl Assets {
    pub fn load(files: Storage) -> io::Result<Assets> {
        let bw = bw::load::Loaded::load(&files)?;
        let image_names = dat::parse_tbl(&files.read("arr/images.tbl")?);
        Ok(Assets { files, bw, map_mpq: None, map_dir: None, image_names, grps: RefCell::new(vec![None; dat::Images::COUNT]) })
    }

    pub fn dat(&self) -> &Dat {
        &self.bw.dat
    }

    pub fn grp(&self, image: u16) -> Option<std::rc::Rc<Grp>> {
        let mut g = self.grps.borrow_mut();
        let slot = g.get_mut(image as usize)?;
        slot.get_or_insert_with(|| {
            let idx = self.bw.dat.images.grp[image as usize] as usize;
            let name = self.image_names.get(idx.checked_sub(1)?)?;
            self.files.read(&format!("unit/{name}")).ok().map(|d| std::rc::Rc::new(Grp::parse(d)))
        })
        .clone()
    }
}

/// The 1.16.1 minimap for a map, with the tileset's graphics from the install.
pub fn load_minimap(files: &Storage, chk: &Chk) -> std::io::Result<bw::minimap::Minimap> {
    let name = map::TILESETS[chk.tileset()];
    let rd = |p: String| files.read(&p);
    let wpe = rd(format!("tileset/{name}.wpe"))?;
    let mut pal = [[0u8; 3]; 256];
    for (i, p) in pal.iter_mut().enumerate() {
        p.copy_from_slice(&wpe[i * 4..i * 4 + 3]);
    }
    let dark = pcx(&rd(format!("tileset/{name}/dark.pcx"))?).2;
    let vx4 = rd(format!("tileset/{name}.vx4"))?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let vr4 = rd(format!("tileset/{name}.vr4"))?;
    let tm = pcx(&rd("game/tminimap.pcx".into())?).2;
    let mut colors = [0u8; 12];
    colors.copy_from_slice(&tm[..12]);
    let (w, h) = chk.dims();
    let mut mm = bw::minimap::Minimap::new(w as u16, h as u16, chk.tileset() as u16, &pal, &dark, vx4, vr4, colors);
    mm.set_blink(crate::grp::Grp::parse(rd("game/blink.grp".into())?), pcx(&rd("game/tblink.pcx".into())?).2);
    Ok(mm)
}

/// Run `f` with the engine's `Data` view over `a`.
pub(crate) fn with_data<R>(a: &Assets, f: impl FnOnce(&bw::Data) -> R) -> R {
    let g = |i: u16| a.bw.grp_size(i);
    let d = bw::load::data(&a.bw, &g);
    f(&d)
}

/// The globals of 0x47f0e0 (screen scrolling by mouse edge, keys and trigger moves).
#[derive(Default, Clone, Copy)]
pub struct ScrollState {
    /// 0x6d63dc: acceleration step 0..6, the column of the speed table 0x513b68.
    counter: usize,
    /// 0x6d5c1c: the keys scrolled; edge scrolling waits until the mouse moves (0x4d12a0).
    key_hold: bool,
    /// 0x51a3e0 / 0x51a3dc: the mouse position 0x4d12a0 saw last.
    mouse: (i32, i32),
    /// 0x6d7574 / 0x6d7570: the last direction (x, y).
    dir: (i32, i32),
    /// 0x658ac0, 0x658abc / 0x658aa0: the scroll-to target (0x47eb70) while it holds.
    pub target: Option<(i32, i32)>,
    /// 0x658aa4: the callback (the trigger wait end 0x4894a0) pending for the target.
    pending: bool,
}

/// 0x513b68: pixels per step by scroll speed (setting 0..6) and acceleration step 0..6.
/// Row 6 (0x513b92) is also the distance table of 0x47eab0.
const SCROLL_STEP: [[u8; 7]; 7] = [
    [0, 0, 8, 8, 16, 16, 16],
    [0, 0, 8, 8, 16, 16, 24],
    [0, 8, 8, 16, 16, 24, 24],
    [0, 8, 8, 16, 24, 24, 32],
    [0, 8, 16, 16, 24, 32, 40],
    [0, 8, 16, 24, 32, 40, 48],
    [0, 8, 24, 32, 40, 56, 64],
];

pub struct Scene<'a> {
    pub st: bw::State,
    /// The map pixels before the fog shading of the last `draw`, kept while `keep_pre` (screen.rs).
    pub pre_fog: std::cell::RefCell<Vec<u8>>,
    pub keep_pre: std::cell::Cell<bool>,
    /// screen.rs: 0 a whole frame, 1 only the terrain, 2 only the sprites (gated by `gate`) up to the fog.
    pub native_stage: std::cell::Cell<u8>,
    /// 0x497ce0's test in stage 2: the flagged cells (30 rows x 40) and every image's screen rectangle.
    pub gate: std::cell::RefCell<Option<(Vec<u8>, Vec<[i16; 4]>)>>,
    /// The globals of the screen scroll 0x47f0e0.
    pub scroll: ScrollState,
    /// 0x6d0c64: the tileset's creep edge pieces (`Tileset\<name>.grp`, 0x414100).
    creep_grp: Option<crate::grp::Grp>,
    /// Unit voices (selection and acknowledgement lines).
    pub voices: crate::voices::Voices,
    /// The console portrait's video (UI state).
    pub portrait: std::cell::RefCell<crate::portrait::Player>,
    /// 0x68ac4c-ish: ms left of a unit's talk (0x45efe0) holding the console portrait.
    talk_left: u32,
    /// The portrait control's unit (0x68ac98 +0x26) while a unit talks; None for a
    /// transmission or none.
    talk_unit: Option<u32>,
    /// 0x45edd0: ms left on the real-time transmission timer (0x45e610).
    trans_left: Option<u32>,
    /// 0x59724c: the selection last sent to the simulation as select commands.
    sent_selection: Vec<u32>,
    /// 0x57f090 turns in flight (Storm's queue): the local turns sent, not yet dispatched.
    turns: std::collections::VecDeque<Vec<u8>>,
    /// Command card submenu (button set index) opened by a Menu button, e.g. SCV "Build".
    pub card_menu: Option<u16>,
    /// Building type being placed, and whether the spot under the cursor is valid.
    pub placing: Option<(u8, u16)>,
    /// The command card button held down (its slot): drawn pressed (control flag
    /// 0x40000000) while the mouse stays on it; released on it, it acts (0x4e19f0).
    pub card_held: Option<usize>,
    /// The status panel button held down under the mouse (flag 0x40000000: its pressed frame).
    pub stat_held: Option<i16>,
    /// Targeting mode: orders for a ground / unit / fog click (0x641691..3).
    pub targeting: Option<(u8, u8, u8)>,
    /// Last refused button or click (stat_txt message id, 0 for none), put on the
    /// error line by text_tick.
    pub error: u16,
    /// The message lines, timed by `clock_ms` (GetTickCount in the game).
    pub msgs: crate::msgs::Messages,
    pub clock_ms: u32,
    /// 0x6d5bc8 / 0x6d5bcc / 0x59cc7c: the real-time game timer (`clock_ms` for
    /// GetTickCount): running, the seconds so far (less the paused ones), the start.
    timer_running: bool,
    timer_base: u32,
    timer_start: u32,
    /// 0x6d121c (-> 0x6d5a68): the game was started from a saved game.
    pub from_save: bool,
    /// The options' gamma (0x656190, 60..=140; 100 leaves the palette as it is).
    pub gamma: i16,
    /// 0x6509c8: `clock_ms` when the game was paused; 0x6d5be8: the replay's pause flag
    /// (0x6d11b0) then.
    pub pause_tick: u32,
    pub pause_replay_saved: bool,
    /// The chat line (0x4f32d0).
    pub chat: crate::chat::Chat,
    pub place_ok: bool,
    /// 0x640890: the placement tile under the cursor (set by check_placement).
    pub place_tile: (i16, i16),
    /// 0x640958: the placement check result at `place_tile` (0 = free).
    pub place_err: u8,
    /// Screen-space drag rectangle while box-selecting.
    pub drag_box: Option<(i32, i32, i32, i32)>,
    pub a: &'a Assets,
    pub chk: Chk,
    pub ts: Tileset,
    pub terrain: (usize, usize, Vec<u8>),
    pub player_colors: [[u8; 8]; 12],
    /// The tunit.pcx row of each player (after COLR).
    colors: [u8; 8],
    /// Test hook SCBW_END_AT=<frame>[d]: at that frame the local player gets the victory
    /// (defeat with `d`) cheat flag 0x6d5a6c & 0x80 (0x40), settled by 0x48a200.
    end_at: Option<(u32, u32)>,
    pub minimap: bw::minimap::Minimap,
    /// The minimap dialog's timers (0x6d5ebc entries of dialog 0x59cc60).
    pub minimap_timers: crate::dlg::DlgTimers<()>,
    pub local: u8,
    shadow: [u8; 256],
    /// The tileset's dark.pcx: 32 darkness levels x 256 colors (0x5973a0).
    dark: Vec<u8>,
    fog: crate::fog::Fog,
    /// 0x47f2c0: parallax\star.spk, read at every game init (0x4bd6f0).
    parallax: Option<std::cell::RefCell<crate::parallax::Parallax>>,
    /// game/tselect.pcx: selection circle colors, 8 per color (0x5240b8).
    tselect: Vec<u8>,
    /// game/thpbar.pcx: health bar colors (0x66fbe4).
    thpbar: [u8; 19],
    remaps: [Vec<u8>; 7],
    /// A live network game drives this scene (phase 3b): menus do not pause it.
    pub live_net: bool,
}

/// A networked game for `frame_loop_end` (phase 3b, src/net/live.rs): the rollback session
/// and transport behind one object. Handed over with `set_net_driver` before the loop starts.
pub trait NetDriver {
    /// Run without a window (SCBW_NET_HEADLESS): `pump_headless` is the whole loop.
    fn headless(&self) -> bool;
    /// One game frame: the UI's queued commands are the local turn, sent; the remote turns
    /// are taken; the session steps (or rolls back). `None` when it did not step (stalled).
    fn frame(&mut self, scene: &mut Scene<'_>) -> Option<Vec<(u16, i32, i32)>>;
    /// One pass of the headless loop; false once the game is over.
    fn pump_headless(&mut self, scene: &mut Scene<'_>) -> bool;
    /// The game cannot go on (the host left): why. The loop ends it as a quit.
    fn over(&self) -> Option<String> {
        None
    }
    /// The players the game is waiting for (0x4a3380 runs while turns are missing).
    fn waiting(&self) -> Vec<u8> {
        Vec::new()
    }
    /// 0x4a3010 (Drop Players): drop the players waited for.
    fn drop_waiting(&mut self) {}
    /// Tests: leave the game now (the frame the peer was told to quit at came).
    fn quit_now(&self) -> bool {
        false
    }
}

thread_local! {
    static NET_DRIVER: std::cell::RefCell<Option<Box<dyn NetDriver>>> = const { std::cell::RefCell::new(None) };
}

/// The next `frame_loop_end` plays through this networked game.
pub fn set_net_driver(d: Box<dyn NetDriver>) {
    NET_DRIVER.with(|n| *n.borrow_mut() = Some(d));
}

/// Melee maps: only start locations and neutral units.
pub fn is_melee_map(chk: &Chk) -> bool {
    chk.section(b"UNIT").unwrap_or(&[]).chunks_exact(36).all(|r| r[16] >= 8 || u16::from_le_bytes([r[8], r[9]]) == 214)
}

impl<'a> Scene<'a> {
    /// (Call `prepare_map` on the assets first.)
    pub fn new(a: &'a Assets, chk: Chk) -> io::Result<Scene<'a>> {
        Scene::start(a, chk, None, None, None)
    }

    /// The game the glue menus set up (0x4e0710). (Call `prepare_setup` on the assets first.)
    pub fn from_setup(a: &'a Assets, g: &GameSetup) -> io::Result<Scene<'a>> {
        Scene::start(a, Chk::parse(&g.chk), None, Some(g), None)
    }

    /// `from_setup`, or `from_save` when the glue chose a saved game.
    pub fn for_setup(a: &'a Assets, g: &GameSetup) -> io::Result<Scene<'a>> {
        let s = match &g.save {
            Some(f) => Scene::from_save(a, f),
            None => Scene::from_setup(a, g),
        }?;
        // 0x4ce280: a new game records its commands.
        crate::replay_rec::set_storm_ids([0; 12]);
        crate::replay_rec::start(None);
        crate::replay_rec::capture_header(&s.st);
        Ok(s)
    }

    /// The game a replay recorded, set up as the replay's header says.
    /// (Call `prepare_replay` on the assets first.)
    pub fn from_replay(a: &'a Assets, r: &crate::replay::Replay) -> io::Result<Scene<'a>> {
        let mut s = Scene::start(a, Chk::parse(&r.chk), Some(&r.header), None, None)?;
        s.st.replay_frames = r.header.frames;
        Ok(s)
    }

    /// A saved game (the file 0x4cf8e0 opened): 0x4cf5f0 reads the head, then game init
    /// 0x4ef100 runs with the file set, skipping the map's own units (0x49b060, 0x4cc110)
    /// and reading the state (0x4eed10 -> 0x4cfef0). Here a first pass over a scratch state
    /// finds the map file (kept in the save) and the color slots, then the game of that map
    /// starts and the whole save is read over it.
    pub fn from_save(a: &'a Assets, file: &[u8]) -> io::Result<Scene<'a>> {
        Scene::from_save_steps(a, file, true)
    }

    /// `from_save`, without 0x4d9530's two steps when `steps` is false (tests).
    pub fn from_save_steps(a: &'a Assets, file: &[u8], steps: bool) -> io::Result<Scene<'a>> {
        // The map size 0x57f1d4 and tileset 0x57f1dc from the game data block.
        let dims = (|| {
            let mut i = bw::save::In::new(file);
            while i.bytes(1)?[0] != 0x1a {}
            crate::saveload::read_header(&mut i)?;
            i.packed(0x1b0)?;
            let g = i.packed(96000)?;
            let u16_at = |a: usize| u16::from_le_bytes([g[a - 0x57f0f0], g[a - 0x57f0f0 + 1]]);
            Some(((u16_at(0x57f1d4) as usize, u16_at(0x57f1d6) as usize), u16_at(0x57f1dc)))
        })();
        let Some((wh, tileset)) = dims else { return Err(io::Error::other("bad saved game (its game data)")) };
        // Brood War or not as the save is (1.16.1's glue refuses the other kind; ours opens
        // what an enhanced game's host sends, either kind).
        let mut tmp = bw::State::new(wh, tileset, 1700);
        if !load_save(a, &mut tmp, file) {
            tmp = bw::State::new(wh, tileset, 1700);
            tmp.is_expansion = false;
            if !load_save(a, &mut tmp, file) {
                return Err(io::Error::other("bad saved game (its state)"));
            }
        }
        SAVE_EXPANSION.with(|e| e.set(tmp.is_expansion));
        let slots = std::array::from_fn(|p| tmp.color_slot[p] as u8);
        let chk = Chk::parse(&std::mem::take(&mut tmp.chk));
        let seed = tmp.rng.seed;
        drop(tmp);
        Scene::start(a, chk, None, None, Some((file, slots, seed, steps)))
    }

    /// 0x49b500: game/tunit.pcx and tminimap.pcx read (inline here).
    /// 0x49b060: each player's tunit.pcx row remap 0x581d76 (`player_colors`, inline here).
    fn start(a: &'a Assets, chk: Chk, rep: Option<&crate::replay::Header>, gs: Option<&GameSetup>, save: Option<(&[u8], [u8; 8], u32, bool)>) -> io::Result<Scene<'a>> {
        let ts = Tileset::load(&a.files, chk.tileset())?;
        let terrain = map::render_terrain(&chk, &ts);
        let (tw, _, tunit) = pcx(&a.files.read("game/tunit.pcx")?);
        // The map's COLR: the tunit.pcx row of each color slot.
        let map_colr = chk.section(b"COLR").unwrap_or(&[0, 1, 2, 3, 4, 5, 6, 7]).to_vec();
        let via_colr = |c: u8| map_colr.get(c as usize).copied().unwrap_or(c);
        let colr: Vec<u8> = match rep {
            // A replay's header keeps each player's color slot 0x57f21c as the game dealt
            // it (0x4de950); the remap 0x581d76 takes the row COLR[slot] (checked against
            // the running game: tl1313's player 0, slot 6 -> row 10).
            Some(h) => h.slots.iter().take(8).map(|s| via_colr(s.color as u8)).collect(),
            None => match (gs, save.map(|s| s.1)) {
                // 0x57f21c: the colors 0x49b360 dealt (or a saved game's), through COLR the
                // same way.
                (Some(g), _) => g.colors.iter().map(|&c| via_colr(c)).collect(),
                (None, Some(c)) => c.iter().map(|&c| via_colr(c)).collect(),
                (None, None) => map_colr.clone(),
            },
        };
        let mut player_colors = [[0u8; 8]; 12];
        for (p, pc) in player_colors.iter_mut().enumerate() {
            let c = if p < 8 { colr.get(p).copied().unwrap_or(p as u8) as usize } else { p };
            for k in 0..8 {
                pc[k] = tunit.get((c * 8 + k) % tw.max(1)).copied().unwrap_or(0);
            }
        }
        let tsname = map::TILESETS[chk.tileset()];
        let tbl = |n: &str| a.files.read(&format!("tileset/{tsname}/{n}.pcx")).map(|d| pcx(&d).2).unwrap_or_default();
        // Shadows (draw function 10, 0x40b6f0) use 0x5985a0: dark.pcx (loaded at
        // 0x5973a0 by 0x4bddd0) row 0x12.
        let dark = tbl("dark");
        let mut shadow = [0u8; 256];
        for (i, s) in shadow.iter_mut().enumerate() {
            let row = std::env::var("SCBW_SHADOW_ROW").ok().and_then(|v| v.parse().ok()).unwrap_or(0x12usize);
            *s = dark.get(row * 256 + i).copied().unwrap_or(i as u8);
        }
        // images.dat remapping ids 1..=7
        let remaps = ["ofire", "gfire", "bfire", "bexpl", "trans50", "red", "green"].map(tbl);
        let tselect = pcx(&a.files.read("game/tselect.pcx")?).2;
        let mut thpbar = [0u8; 19];
        for (t, &c) in thpbar.iter_mut().zip(pcx(&a.files.read("game/thpbar.pcx")?).2.iter()) {
            *t = c;
        }
        let mut st = new_game(a, &chk, rep, gs, save.map(|s| s.2))?;
        st.chk = chk.raw.clone();
        // 0x4dbea0 / 0x4a8590: 0x57f1e3 = the glue's campaign-continues flag.
        if let Some(g) = gs {
            st.camp_cont = g.camp_cont as u8;
            st.mission = g.mission;
            // 0x57f21c: the dealt colors, so a save of this game (an enhanced game's late
            // join) gives the joiner the same ones.
            st.color_slot = g.colors.map(u32::from);
        }
        if let Some((f, _, _, _)) = save {
            st.is_expansion = SAVE_EXPANSION.with(|e| e.get());
            if !load_save(a, &mut st, f) {
                return Err(io::Error::other("bad saved game"));
            }
        }
        let local = st.local_player;
        // 0x4ef100: a game that is not multiplayer starts the timer (0x4a2bf0); its seconds
        // start from the saved game's 0x57f240 when one is loaded.
        let timer_running = !st.multiplayer;
        let timer_base = st.game_secs;
        let mut minimap = load_minimap(&a.files, &chk)?;
        // 0x581dd6: each player's minimap color is the tminimap.pcx entry of its color.
        let tm = pcx(&a.files.read("game/tminimap.pcx")?).2;
        for p in 0..12 {
            let c = if p < 8 { colr.get(p).copied().unwrap_or(p as u8) as usize } else { p };
            minimap.player_colors[p] = tm.get(c).copied().unwrap_or(0);
        }
        st.interface_colors = minimap.colors;
        with_data(a, |d| {
            // 0x4d9950 -> 0x4d9530: the game steps twice before the frame loop counts.
            // 0x4d9950 first sets the 100-frame counter 0x51ce98 to 1, so the first step is a
            // 100th frame (vision reset) and the resets come every 100 steps from there.
            st.counter_100 = 1;
            if !save.is_some_and(|s| !s.3) {
                st.take_start_selection();
                st.game_step(d);
                st.game_step(d);
                st.game_start_selection(d);
            }
            minimap.refresh(d, &mut st);
            minimap.box_tile = st.screen_tile;
        });
        let parallax = a.files.read("parallax/star.spk").ok().and_then(|f| crate::parallax::Parallax::load(&f)).map(std::cell::RefCell::new);
        let creep_grp = a.files.read(&format!("tileset/{}.grp", map::TILESETS[chk.tileset()])).ok().map(crate::grp::Grp::parse);
        let mut minimap_timers = crate::dlg::DlgTimers::default();
        for (id, ms) in bw::minimap::Minimap::TIMERS {
            minimap_timers.set(0, 0, id, ms, None);
        }
        // 0x4bed70 sets 0x597288 := 1 when it creates the leaderboard dialog.
        crate::leaderboard::reset_rows();
        let mut scene = Scene { st, pre_fog: Default::default(), keep_pre: Default::default(), native_stage: Default::default(), gate: Default::default(), scroll: ScrollState::default(), creep_grp, minimap, minimap_timers, voices: crate::voices::Voices::new(), portrait: Default::default(), talk_left: 0, talk_unit: None, trans_left: None, sent_selection: Vec::new(), turns: Default::default(), card_menu: None, placing: None, card_held: None, stat_held: None, targeting: None, error: 0, msgs: Default::default(), chat: Default::default(), clock_ms: 0, timer_running: false, timer_base: 0, timer_start: 0, from_save: false, gamma: 100, pause_tick: 0, pause_replay_saved: false, place_ok: false, place_tile: (0, 0), place_err: 0, drag_box: None, a, chk, ts, terrain, player_colors, colors: std::array::from_fn(|p| colr.get(p).copied().unwrap_or(p as u8)), end_at: std::env::var("SCBW_END_AT").ok().and_then(|v| Some((v.trim_end_matches('d').parse().ok()?, if v.ends_with('d') { 0x40 } else { 0x80 }))), local, shadow, dark, fog: crate::fog::Fog::new(), parallax, tselect, thpbar, remaps, live_net: false };
        scene.timer_running = timer_running;
        if let Ok(d) = scene.a.files.read(&format!("rez/{}textbox.bin", ["z", "t", "p"][scene.local_race()])) {
            scene.chat.load(crate::dlg::Dialog::parse(&d));
        }
        scene.timer_base = timer_base;
        scene.from_save = save.is_some();
        if !scene.from_save {
            scene.chat.game_start(&scene.st);
        }
        Ok(scene)
    }

    /// An enhanced game's join frame (bw/enhanced.rs): the game goes through a save and a load
    /// of itself, as the joiner's did; what the save does not hold is kept. False when either
    /// failed (the game goes on as it was: the joiner will not match).
    pub fn reload_through_save(&mut self) -> bool {
        let keep = bw::enhanced::Extras::of(&self.st);
        let human = self.st.local_human;
        let Some(f) = self.save_file(b"enhanced", true) else { return false };
        let Ok(s) = Scene::from_save_steps(self.a, &f, false) else { return false };
        self.st.restore_sim(&s.st);
        keep.apply(&mut self.st);
        self.st.local_human = human;
        true
    }

    /// 0x4d02d0 after the header: the player table and game data (`save_head`), then the
    /// game state (`save_state`); None when a part failed.
    pub fn save_state(&mut self) -> Option<Vec<u8>> {
        let mut o = bw::save::Out::default();
        let st = &mut self.st;
        with_data(self.a, |d| st.save_head(d, &mut o) && st.save_state(d, &mut o)).then_some(o.buf)
    }

    /// 0x4d9950's start of the game loop: the 100-frame counter 0x51ce98 = 1, then
    /// 0x4d9530's two steps (no frame advance). `start` does the same.
    pub fn init_steps(&mut self) {
        let st = &mut self.st;
        st.counter_100 = 1;
        with_data(self.a, |d| {
            st.take_start_selection();
            st.game_step(d);
            st.game_step(d);
            st.game_start_selection(d);
        });
    }

    /// 0x4a2ca0: the game's elapsed seconds (the timer is never stopped while the scene runs,
    /// so the 0x59cc88 end tick is the clock).
    pub fn elapsed_seconds(&self) -> u32 {
        self.timer_base.wrapping_add(self.clock_ms.wrapping_sub(self.timer_start) / 1000)
    }

    /// 0x4d02d0: the whole saved game `name`: the text (0x4ce950), the header (0x4cf160),
    /// then `save_state`'s parts. None when the game would not save.
    pub fn save_file(&mut self, name: &[u8], multi: bool) -> Option<Vec<u8>> {
        // 0x4d02d0: 0x57f240 = (now - 0x59cc7c) / 1000 + 0x6d5bcc, before the game data.
        self.st.game_secs = self.elapsed_seconds();
        let table = self.st.player_table();
        let slots: Vec<[u8; 0x24]> = table.chunks_exact(0x24).map(|c| c.try_into().unwrap()).collect();
        // not kept: the map's title (0x596845) and path (0x57fd3c), the game type name
        // (0x4aad40) and the game info 0x5967f8 (zeros but the template and what 0x4cf160
        // sets).
        // Ours: an enhanced game whose armies are all the AI's (a campaign match) saves too;
        // 0x4d02d0 refuses a game with no human slot, but that check only feeds the
        // header's "Players:" text, so the computers are listed there instead.
        let mut text_slots = slots.clone();
        if self.st.enhanced && !slots.iter().take(8).any(|s| s[8] == 2) {
            for s in text_slots.iter_mut().take(8).filter(|s| s[8] == 1) {
                s[8] = 2;
            }
        }
        let mut f = crate::saveload::save_text(name, multi, &text_slots, None, b"", b"")?;
        let mut o = bw::save::Out::default();
        let mut info = [0u8; 0x8d];
        // 0x596865: the game template, +0x6d of the game info.
        info[0x6d..0x8d].copy_from_slice(&self.st.template);
        todo_port!("0x4c40f0", "the two network values of the save header");
        let ok = crate::saveload::save_header(&mut o, &mut info, 0, 0, 0, &slots, self.st.rng.seed);
        f.extend_from_slice(&o.buf);
        let body = self.save_state()?;
        f.extend_from_slice(&body);
        ok.then_some(f)
    }

    /// 0x4cf5f0 then 0x4cfef0 over this scene's state.
    pub fn load_state(&mut self, f: &[u8]) -> bool {
        let st = &mut self.st;
        let mut i = bw::save::In::new(f);
        with_data(self.a, |d| st.load_head(d, &mut i) && st.load_state(d, &mut i))
    }

    /// 0x4ee8c0 (after every game, quit too) -> 0x4dfab0 with 1: the recorded game becomes
    /// LastReplay.rep.
    /// The recorded game as a replay file's bytes (headless net games: SCBW_NET_REPLAY).
    pub fn replay_file(&self) -> Option<Vec<u8>> {
        crate::replay_rec::replay_bytes(&self.st, &self.chk.raw)
    }

    pub fn write_last_replay(&self) {
        let exe = crate::menu::save_env().exe_dir;
        if crate::replay_rec::recording() && !exe.is_empty() {
            crate::replay_rec::write_replay(&exe, "LastReplay", true, &self.st, &self.chk.raw);
        }
    }

    /// The finished game for the score screen (the glue's 0x4de200 state 6 / 7).
    /// 0x4913d0 (the vision button) + 0x490e90 (the dialog's init) in a replay: 0x63ff74 = the
    /// shown players 0x6d0f18; the rows follow 0x490000's shuffled order.
    pub fn init_vision_menu(&mut self, m: &mut crate::menu::Menu, replay: bool) {
        let order = self.st.vision_player_order();
        let mut names: [Vec<u8>; 12] = Default::default();
        for (n, s) in names.iter_mut().zip(self.st.player_names.iter()) {
            *n = s.as_bytes().to_vec();
        }
        let glu = self.a.files.read("rez/gluAll.tbl").unwrap_or_default();
        let mask = self.st.local_vision_mask as u16;
        // 0x4913d0 outside a replay: 0x63ff64 = the local player's alliances, 0x63ff74 its
        // shared vision (0x57f1ec).
        let st = &self.st;
        let local = st.local_player as usize;
        let rows = (!replay).then(|| crate::menu::AllyRows {
            local,
            types: st.player_types,
            forces: std::array::from_fn(|i| st.player_force.get(i).copied().unwrap_or(0)),
            ally: st.alliances[local],
            template: st.template,
            team: bw::players::is_team_game(st.multiplayer, &st.template),
            members: std::array::from_fn(|i| st.player_types[i] == 2 && st.player_left[i] == 0),
            member_names: std::array::from_fn(|i| st.player_names[i].as_bytes().to_vec()),
        });
        let mask = if replay { mask } else { (st.player_vision[local] & 0xff) as u16 };
        m.vision_init(&order, &names, &self.minimap.player_colors, mask, replay, &glu, rows.as_ref());
    }

    pub fn game_end(&self) -> GameEnd {
        let st = &self.st;
        self.write_last_replay();
        GameEnd {
            players: st.players.clone(),
            results: st.player_left,
            types: st.player_types,
            races: st.player_races,
            names: st.player_names.clone(),
            colors: self.colors,
            local: st.local_player,
            frames: st.frame,
            elapsed_ms: self.clock_ms,
            objectives: st.trig.objectives,
            next_scenario: st.next_scenario.clone(),
            camp_cont: st.camp_cont != 0,
            from_save: self.from_save,
        }
    }

    /// Send the local selection to the simulation (0x4c0860): the select commands join the
    /// local turn (0x485bd0).
    fn sim_selection(&mut self) {
        let mut sent = std::mem::take(&mut self.sent_selection);
        let pkts = self.st.selection_packets(&mut sent, &self.st.selected);
        self.sent_selection = sent;
        for p in &pkts {
            self.st.send_command(p);
        }
    }

    /// The single-player turn exchange runs this many turns behind the sending
    /// (0x57f090 = 1 turn in flight): measured in 1.16.1 (agent/areas/net.md), a command
    /// sent at frame counter f runs from 0x4865d0 at f + 1.
    const LOCAL_TURNS: usize = 1;

    /// 0x487070 / 0x485aa0 / 0x486f50 once per game frame, before its commands and the step:
    /// the local turn 0x654880 is sent (queued), and the oldest turns beyond `LOCAL_TURNS` in
    /// flight are dispatched: each command runs as the local player (0x512678) with that
    /// player's selection (0x4865d0), as `replay_command` does.
    pub fn turn_tick(&mut self) {
        self.turns.push_back(std::mem::take(&mut self.st.turn_out));
        while self.turns.len() > Self::LOCAL_TURNS {
            let turn = self.turns.pop_front().unwrap();
            for c in crate::replay::split_commands(&turn) {
                self.human_command(self.st.local_human, c);
            }
        }
    }

    /// A command from the UI joins the local turn (0x485bd0), after the selection commands.
    pub fn send(&mut self, p: &[u8]) {
        self.sim_selection();
        self.st.send_command(p);
    }

    /// 0x4967e0: the screen position centered on the selected group: the units' mean
    /// position less half the screen (0x140, 0xc8), on 8-pixel steps.
    pub fn group_centre(&self) -> Option<(i32, i32)> {
        let n = self.st.selected.len() as i32;
        if n == 0 {
            return None;
        }
        let (sx, sy) = self.st.selected.iter().fold((0i32, 0i32), |(ax, ay), &u| {
            let (x, y) = self.st.unit_sprite_pos(u);
            (ax + x as i32, ay + y as i32)
        });
        Some(((sx / n - 0x140) & !7, (sy / n - 0xc8) & !7))
    }

    /// 0x4d9460 (the game loop's paused pass, 0x4d9757): counts the click-flash timer of
    /// every visible unit's sprite (0x4ebbd0) unless the unit is flagged 0x10 (units.dat) or its
    /// sprite hidden. UI-side: sprite timers / flags are not in `state_hash`.
    pub fn paused_selection_flash(&mut self) {
        let st = &mut self.st;
        with_data(self.a, |d| {
            let mut u = st.visible_units.head;
            while u != bw::list::NIL {
                let un = &st.units[u as usize];
                let (next, ut, s) = (un.link.next, un.unit_type as usize, un.sprite);
                if d.dat.units.flags[ut] & 0x10 == 0 && st.sprites[s as usize].flags & bw::sprite::sflag::HIDDEN == 0 {
                    st.update_selection_flash(s);
                }
                u = next;
            }
        });
    }

    /// 0x4c07b0: send hotkey group command 0x13 (`action` 0 set, 1 select, 2 add; BL = group
    /// `g`); the local selection follows the simulation's. Another action clears the last
    /// group (0x597280 = 0xff, `last` with 0x59727c); a select (which copies the selection
    /// to 0x59724c) of the same group within 500 ms of the last one returns true (native
    /// centers the screen, 0x4967e0, and clears the marker) else records group and `now` ms.
    /// Command 0x13 `action` for group `g` (0 set, 1 select, 2 add). For a select: None when
    /// the group has no unit to select (0x496b40 then does nothing and sends nothing), else
    /// whether it was the second select of `g` within 500 ms (0x4c07b0).
    pub fn hotkey(&mut self, action: u8, g: u8, now: usize, last: &mut (u8, usize)) -> Option<bool> {
        if action != 1 {
            self.send(&[0x13, action, g]);
            last.0 = 0xff;
            return Some(false);
        }
        // 0x496b40: the UI selects the group's units itself (the sim's group table
        // 0x57fe60 as the dispatched commands left it).
        let sel = with_data(self.a, |d| self.st.hotkey_group_units(d, self.local, g));
        if sel.is_empty() {
            return None;
        }
        // Placement (0x48d9a0 / 0x48e310) and targeting (0x48ca10) end first.
        self.set_placing(None);
        self.end_targeting();
        if sel != self.st.selected {
            self.card_menu = None;
        }
        // 0x4c07b0
        self.send(&[0x13, action, g]);
        let lone = (sel.len() == 1).then(|| sel[0]);
        self.set_selected(sel);
        // 0x496b40: a lone own production building shows its rally point (0x468670).
        if let Some(u) = lone {
            let st = &mut self.st;
            with_data(self.a, |d| st.rally_marker_if_own(d, u));
        }
        if g == last.0 && now.saturating_sub(last.1) < 500 {
            last.0 = 0xff;
            return Some(true);
        }
        *last = (g, now);
        Some(false)
    }

    /// 0x49ae40: make `units` the local selection (0x6284b8).
    pub fn set_selected(&mut self, mut units: Vec<u32>) {
        let n = units.len();
        let st = &mut self.st;
        with_data(self.a, |d| st.selection_set(d, &mut units, n));
        // 0x49aef0 with its last argument set: 0x4c0860 sends the select commands at once
        // (not with the next order); a replay's viewer sends none.
        if !self.st.replay {
            self.sim_selection();
        }
    }

    /// 0x46fea0 (left button up after a box started by 0x46ff70): the box from the press
    /// `from` to the release `to` (screen points, the view at `view`) in map pixels, its
    /// bottom clamped to the map (0x6284b4) and nothing when its top is below the map; at
    /// most 4 x 4 it is a click at its top left (0x46fb40, `double` = 0x66ff58), else a box
    /// (0x46fa40). The new selection is set at once (the client selection 0x6284b8).
    pub fn release_select(&mut self, from: (i32, i32), to: (i32, i32), view: (i32, i32), shift: bool, ctrl: bool, double: bool) {
        self.drag_box = None;
        let (vx, vy) = view;
        let (x0, x1) = ((from.0 + vx).min(to.0 + vx), (from.0 + vx).max(to.0 + vx));
        let (y0, mut y1) = ((from.1 + vy).min(to.1 + vy), (from.1 + vy).max(to.1 + vy));
        let h = self.st.map_px.1 as i32;
        if y0 >= h {
            return;
        }
        if y1 >= h {
            y1 = h - 1;
        }
        let cur = self.st.selected.clone();
        let st = &mut self.st;
        let hits = if x1 - x0 <= 4 && y1 - y0 <= 4 {
            let screen = [vx as i16, vy as i16, (vx + 640) as i16, (vy + 400) as i16];
            with_data(self.a, |d| st.click_select(d, (x0 as i16, y0 as i16), shift, ctrl, double, screen, &cur))
        } else {
            let r = [x0 as i16, y0 as i16, x1 as i16, y1 as i16];
            with_data(self.a, |d| st.box_select(d, r, shift, &cur))
        }
        .unwrap_or(cur);
        let changed = self.st.selected != hits;
        if changed {
            self.card_menu = None;
            self.set_placing(None);
        }
        self.set_selected(hits);
        if changed || !self.st.selected.is_empty() {
            self.voice_what();
        }
    }

    /// 0x48ccb0: put stat_txt line `id` (1-based) up for 7 seconds (at the next
    /// text_tick).
    pub fn show_error(&mut self, id: u16) {
        self.error = id;
    }

    /// 0x488800: pause the game (0x6509c4) when it is not.
    pub fn pause_game(&mut self) {
        // A network game never pauses under a menu (0x57f0b4; the pause flag is simulation state).
        if self.st.trig.paused || self.live_net {
            return;
        }
        self.st.trig.paused = true;
        // 0x484cc0 (-> 0x4d2ff0): clears the 0x5968a0 handler table, ClipCursor(0x6cddb0) when
        // 0x6d5dd0, and installs the in-game handlers (0x4846e0 hotkeys, 0x46ff70 / 0x4564e0
        // mouse). scbw reads input directly (no handler tables, no Win32 cursor), so nothing to reset.
        self.pause_tick = self.clock_ms;
        if self.st.replay {
            self.pause_replay_saved = self.st.replay_paused;
            // 0x4deb90: the replay panel refreshes (drawn every frame here).
        }
    }

    /// 0x488790: unpause; `adjust` takes the paused real time off the game-time counter.
    pub fn unpause_game(&mut self, adjust: bool) {
        if !self.st.trig.paused {
            return;
        }
        if adjust && self.timer_running {
            self.timer_base = self.timer_base.wrapping_sub(self.clock_ms.wrapping_sub(self.pause_tick) / 1000);
        }
        self.st.trig.paused = false;
        // 0x4deb90 (replay panel refresh when 0x6d5be8 == 0) is drawn every frame here.
    }

    /// Advance the message clock `ms`: pending errors and trigger texts go up
    /// (`subtitles`: 0x6cdfec 0x400), expired lines go blank (0x48cc70).
    pub fn text_tick(&mut self, ui: &crate::ui::Ui, ms: u32, subtitles: bool) {
        if !self.msgs.ready() {
            self.msgs.reset(&ui.font);
        }
        let now = self.clock_ms;
        let id = std::mem::take(&mut self.error);
        let table = if id & crate::bw::NETWORK_LINE != 0 { &ui.network } else { &ui.stat_txt };
        if let Some(e) = table.get(((id & !crate::bw::NETWORK_LINE) as usize).wrapping_sub(1)) {
            self.msgs.error(e.split('\0').next().unwrap_or("").as_bytes(), now);
        }
        for (id, always, min_ms) in std::mem::take(&mut self.st.shown_text) {
            if let Some(t) = self.chk.string_bytes(id).filter(|_| always || subtitles) {
                self.msgs.trigger_text(&ui.font, t, now, crate::msgs::reading_ms(t).max(min_ms));
            }
        }
        for (fmt, p) in std::mem::take(&mut self.st.notices) {
            // 0x41f1b0 formats the network.tbl line; 0x48d0c0 shows it 7 s.
            // Ours (enhanced games): the computer took an army.
            if fmt == crate::bw::enhanced::NOTICE_JOIN {
                let n = self.st.nation_of(p);
                let owner = self.st.player_names.get(n as usize).map_or("", String::as_str);
                let line = crate::msgs::join_line(self.st.human_name(p), self.colors.get(n as usize).copied().unwrap_or(n), n, owner, p == n);
                self.msgs.print(&ui.font, &line, now, 0, 0x17, &mut self.st.ui_sounds);
                continue;
            }
            if fmt == crate::bw::enhanced::NOTICE_DRAW {
                let t = format!("No kills and no minerals mined: the game is a draw in {p} minute{}.", if p == 1 { "" } else { "s" });
                self.msgs.print(&ui.font, t.as_bytes(), now, 0, 0x17, &mut self.st.ui_sounds);
                continue;
            }
            let f = if fmt == crate::bw::enhanced::NOTICE_AI {
                "%s's army is played by the computer."
            } else {
                let Some(f) = ui.network.get(fmt as usize) else { continue };
                f.split('\0').next().unwrap_or("")
            };
            let name = self.st.human_name(p);
            let t = f.replacen("%s", name, 1).replacen("%d", &(p as u32 + 1).to_string(), 1);
            self.msgs.print(&ui.font, t.as_bytes(), now, 0, 0x17, &mut self.st.ui_sounds);
        }
        for (t, x, y) in std::mem::take(&mut self.st.unplaced) {
            // 0x41f1b0 formats network.tbl line 0x11 with the unit's name; 0x48d140 shows it
            // 7 s in color 3 and plays sound 2.
            let Some(f) = ui.network.get(0x11) else { continue };
            let f = f.split('\0').next().unwrap_or("");
            let name = with_data(self.a, |d| crate::statdata::unit_name(d, &ui.stat_txt, t));
            let line = f.replacen("%s", &name, 1).replacen("%d", &x.to_string(), 1).replacen("%d", &y.to_string(), 1);
            self.msgs.print(&ui.font, line.as_bytes(), now, 0, 2, &mut self.st.ui_sounds);
        }
        for (fmt, p, tail) in std::mem::take(&mut self.chat.notices) {
            // 0x41f1b0 with the player's name, then the text (0x47f7a0 / 0x485d10); 0x48d0c0.
            let Some(f) = ui.network.get(fmt) else { continue };
            let name = self.st.human_name(p);
            let mut t = f.split('\0').next().unwrap_or("").replacen("%s", name, 1).into_bytes();
            t.extend_from_slice(&tail);
            self.msgs.print(&ui.font, &t, now, 0, 0x17, &mut self.st.ui_sounds);
        }
        for (p, text) in std::mem::take(&mut self.st.chat) {
            let st = &self.st;
            let tbl = ui.network.get(0x1a).map_or("", |s| s.split('\0').next().unwrap_or(""));
            let ptype = if p >= 8 && (p as usize) < st.human_nation.len() { 2 } else { st.player_types.get(p as usize).copied().unwrap_or(0) };
            let (line, color) = crate::msgs::chat_line(p, &text, st.local_human, ptype, st.human_name(p), tbl);
            self.msgs.add(&ui.font, &line, color, now.wrapping_add(7000), 0);
            self.st.ui_sounds.push(0x17);
        }
        self.clock_ms = now.wrapping_add(ms);
        self.msgs.expire(self.clock_ms);
    }

    /// The minimap dialog's timers (`Minimap::TIMERS`) at the clock `clock_ms`, as the
    /// message pump's pass 0x415dc0 runs them.
    pub fn run_minimap_timers(&mut self) {
        let mut ids = Vec::new();
        self.minimap_timers.run(self.clock_ms, |_, t| ids.push(t.id));
        for id in ids {
            self.minimap_timer(id);
        }
    }

    /// One minimap timer firing (`Minimap::timer`).
    pub fn minimap_timer(&mut self, id: u16) {
        let (mm, st) = (&mut self.minimap, &mut self.st);
        with_data(self.a, |d| mm.timer(id, d, st));
    }

    /// 0x4d12a0: the scroll direction (dx, dy) of the mouse at screen (x, y) with the screen
    /// at (vx, vy): -1 / 1 at the screen edges unless the map ends there. The limits are
    /// 0x628488 = map width - 20 tiles and 0x6284b0 = (map height - 12 tiles) * 32 + 8
    /// (0x49bb90). While the keys scrolled (0x6d5c1c) it gives (0, 0) until the mouse moves.
    fn edge_dir(&mut self, x: i32, y: i32, vx: i32, vy: i32) -> (i32, i32) {
        let s = &mut self.scroll;
        if s.key_hold {
            if s.mouse == (x, y) {
                return (0, 0);
            }
            s.key_hold = false;
        }
        s.mouse = (x, y);
        let (mw, mh) = (self.st.map_px.0 as i32, self.st.map_px.1 as i32);
        let dx = if x < 2 && vx != 0 { -1 } else if x < 0x27e || vx >= mw - SCREEN_W { 0 } else { 1 };
        let dy = if y < 2 && vy != 0 { -1 } else if y < 0x1de || vy >= mh - 384 + 8 { 0 } else { 1 };
        (dx, dy)
    }

    /// 0x47ef80: the scroll direction (dx, dy) of the screen at `v`: toward the scroll-to
    /// target (0x658abc / 0x658aa0) while that holds, else from the key states (virtual
    /// keys 0x21..0x28 = 0x596a39.. and the numpad 0x60..0x69 = 0x596a78..): the diagonals
    /// (PgUp, PgDn, Home, End and numpad 9, 3, 7, 1) before the arrows and numpad 8, 2, 4, 6.
    fn scroll_dir(&self, v: (i32, i32), key: &dyn Fn(minifb::Key) -> bool) -> (i32, i32) {
        use minifb::Key::*;
        if let Some((tx, ty)) = self.scroll.target {
            return ((tx > v.0) as i32 - (tx < v.0) as i32, (ty > v.1) as i32 - (ty < v.1) as i32);
        }
        let k = |a, b| key(a) || key(b);
        if k(NumPad3, PageDown) {
            return (1, 1);
        }
        if k(NumPad1, End) {
            return (-1, 1);
        }
        if k(NumPad7, Home) {
            return (-1, -1);
        }
        if k(NumPad9, PageUp) {
            return (1, -1);
        }
        let dy = if k(NumPad2, Down) { 1 } else if k(NumPad8, Up) { -1 } else { 0 };
        let dx = if k(NumPad6, Right) { 1 } else if k(NumPad4, Left) { -1 } else { 0 };
        (dx, dy)
    }

    /// 0x47eb70: scroll the screen to the top-left (x, y) & !7 over the next frames
    /// (0x47f0e0); a move still running ends first (its callback). The callback is the trigger
    /// wait end (0x4894a0), called on arrival. 0x47eb30 (`State::center_view_end`) ends the mode.
    fn scroll_to(&mut self, x: i32, y: i32) {
        if std::mem::take(&mut self.scroll.pending) {
            self.st.trigger_wait_end();
        }
        self.scroll.target = Some((x & !7, y & !7));
        self.scroll.pending = true;
    }

    /// 0x47f0e0 (once per loop pass, after the cursor update 0x4d14d0): scroll the screen
    /// `v` by the mouse at the edges (0x4d12a0), the keys (0x47ef80) or toward the target
    /// (0x47eab0), accelerating over 6 passes through the speed table 0x513b68 with the
    /// speed setting (`mouse`, `keys`: 0x6cdfd8 / 0x6cdfdc; multiplayer uses the copies
    /// 0x6cdff0 / 0x6cdff4, which scbw does not keep apart). The caller has checked the gates
    /// (window active, not paused, no dialog or box drag). 0x49c0c0 / 0x49c1a0 / 0x49c280 /
    /// 0x49c360 move the position by the step, stopped at the limits (0 and 0x628488 /
    /// 0x6284b0, as `edge_dir`); their terrain-cache scroll and the redraw request 0x4bd350 are
    /// not needed here, the screen is drawn whole each frame.
    pub fn scroll_step(&mut self, v: &mut (i32, i32), mouse: (i32, i32), mouse_speed: i16, key_speed: i16, key: &dyn Fn(minifb::Key) -> bool) {
        let (mw, mh) = (self.st.map_px.0 as i32, self.st.map_px.1 as i32);
        let mut speed = key_speed;
        let (mut dx, mut dy) = self.scroll_dir(*v, key);
        // The counter rises while a direction holds, and falls to 0 when none does.
        let moved = if dx != 0 || dy != 0 {
            self.scroll.key_hold = true;
            true
        } else {
            (dx, dy) = self.edge_dir(mouse.0, mouse.1, v.0, v.1);
            speed = mouse_speed;
            dx != 0 || dy != 0
        };
        let s = &mut self.scroll;
        s.counter = if moved { (s.counter + 1).min(6) } else { 0 };
        if let Some((tx, ty)) = s.target {
            // 0x47eab0: the step falls while the distance is under the row 6 entry.
            speed = 6;
            for d in [(tx - v.0).unsigned_abs(), (ty - v.1).unsigned_abs()] {
                if d != 0 {
                    while s.counter > 0 && d < SCROLL_STEP[6][s.counter] as u32 {
                        s.counter -= 1;
                    }
                }
            }
        }
        if moved {
            s.dir = (dx, dy);
        }
        if s.counter != 0 {
            let amt = SCROLL_STEP[speed.clamp(0, 6) as usize][s.counter] as i32;
            let (maxx, maxy) = ((mw - SCREEN_W).max(0), (mh - 384 + 8).max(0));
            v.1 = (v.1 + s.dir.1 * amt).clamp(0, maxy);
            v.0 = (v.0 + s.dir.0 * amt).clamp(0, maxx);
        }
        if s.target == Some(*v) {
            if std::mem::take(&mut s.pending) {
                self.st.trigger_wait_end();
            }
        }
    }

    /// 0x4d14d0, 0x4d1460: which cursor shows with the mouse at screen (x, y): scrolling at the
    /// screen edges (0x4d12a0), else over the minimap (0x6556fc) or the map (0x4d1460),
    /// where units under it pick a magnifier or target color (0x4d13e0: 0 while placing,
    /// 0x640880 = 1 from 0x48e730 to 0x48e310).
    pub fn cursor_kind(&mut self, ui: Option<&crate::ui::Ui>, x: i32, y: i32, vx: i32, vy: i32, dragging: bool) -> usize {
        let (dx, dy) = self.edge_dir(x, y, vx, vy);
        if dx != 0 || dy != 0 {
            // 0x51275c, indexed by dx + 3 * dy.
            const SCROLL: [usize; 9] = [18, 11, 12, 17, 0, 13, 16, 15, 14];
            return SCROLL[(dx + 1 + (dy + 1) * 3) as usize];
        }
        if on_minimap_pt(x, y) {
            return if self.targeting.is_some() { 2 } else { 0 };
        }
        // 0x4d1460: the console (0x4d1140) is no map, then the map rect 0x5993b0.
        if ui.is_some_and(|u| u.hud_hit(x, y)) || !(0..SCREEN_W).contains(&x) || !(0..400).contains(&y) {
            return 0;
        }
        if dragging {
            return 9;
        }
        if self.placing.is_some() {
            return 0;
        }
        let u = self.unit_at(x + vx, y + vy);
        let enemy = |st: &bw::State, u: u32| st.alliances[st.local_player as usize][st.units[u as usize].player as usize] == 0 && !st.replay;
        match (self.targeting.is_some(), u) {
            (true, None) => 5,
            (true, Some(u)) if self.st.units[u as usize].player == 11 => 2,
            (true, Some(u)) => if enemy(&self.st, u) { 3 } else { 4 },
            (false, Some(u)) if self.st.units[u as usize].player == 11 => 8,
            (false, Some(u)) => 6 + enemy(&self.st, u) as usize,
            (false, None) => 0,
        }
    }

    /// Advance one frame; returns sounds (sfx id, x, y) requested this frame.
    pub fn step(&mut self) -> Vec<(u16, i32, i32)> {
        let st = &mut self.st;
        with_data(self.a, |d| {
            // 0x4d9670: the frame counter advances before each step.
            st.frame += 1;
            if let Some((_, flag)) = self.end_at.filter(|&(f, _)| f == st.frame) {
                st.game_options |= flag;
            }
            st.game_step(d);
            // 0x4d9670: then the triggers, with the RNG on, given the frame time of the
            // game speed (0x5124d8).
            st.rng.enabled = true;
            st.run_triggers(d, bw::triggers::FRAME_MS[st.replay_speed.min(6) as usize]);
            st.rng.enabled = false;
            // Ours: a campaign match's draw timer (bw/enhanced.rs).
            st.campaign_tick();
            self.minimap.take_pings(st);
        });
        // 0x4bd580: the game screen is drawn every frame, its visible tiles refreshed
        // from MTXM first (creep).
        self.st.refresh_screen_tiles();
        self.st.alert_tick();
        self.voices.tick();
        if self.st.shown_error != 0 {
            let e = std::mem::take(&mut self.st.shown_error);
            self.show_error(e);
        }
        // 0x49f7a0 / 0x4ed000 emptied the selection: placement and targeting end (0x48d9a0,
        // 0x48e310, 0x48ca10: the button set goes back to 0xe4).
        if std::mem::take(&mut self.st.selection_emptied) && (self.placing.is_some() || self.targeting.is_some()) {
            self.set_placing(None);
            self.targeting = None;
            self.card_menu = None;
        }
        self.st.sounds.drain(..).map(|(id, x, y)| (id, x as i32, y as i32)).collect()
    }

    /// Create a finished unit (debug spawning).
    pub fn spawn(&mut self, kind: u16, owner: u8, x: i16, y: i16) -> Option<u32> {
        let st = &mut self.st;
        with_data(self.a, |d| {
            let u = st.create_unit(d, kind, x, y, owner)?;
            st.finish_unit_pre(d, u);
            if st.place_unit(d, u) {
                st.finish_unit_post(d, u);
            }
            Some(u)
        })
    }

    pub fn local_player(&self) -> u8 {
        self.local
    }

    /// Building placement starts (0x48e730) or ends (0x48e310). Starting: the highlights of
    /// geysers / addon spots (0x48e430 / 0x48e490 via 0x48e6e0) and, when the builder (the
    /// status unit 0x597248) is Protoss (units.dat group flags 0x6637a0: not 1, 4), the psi
    /// fields (0x493640). Ending: the highlights go (0x4d5b60) and the fields hide (0x494100).
    pub fn set_placing(&mut self, p: Option<(u8, u16)>) {
        if self.placing == p {
            return;
        }
        let was = self.placing.take();
        let st = &mut self.st;
        with_data(self.a, |d| {
            if was.is_some() {
                if st.psi.hl_flag {
                    st.free_ui_images();
                    st.psi.hl_flag = false;
                }
                if st.psi.shown {
                    st.psi_hide_fields(d);
                }
            }
            if let Some((_, t)) = p {
                let active = st.selected.first().copied().unwrap_or(NIL);
                let terran = d.dat.units.staredit_group_flags[t as usize] & 2 != 0;
                st.placebox_refresh(d, t, active, false, terran);
                if active != NIL {
                    let g = d.dat.units.staredit_group_flags[st.units[active as usize].unit_type as usize];
                    if g & 1 == 0 && g & 4 != 0 {
                        st.psi_show_fields(d);
                    }
                }
            }
        });
        self.placing = p;
    }

    /// Local player's race (0 zerg, 1 terran, 2 protoss): 0x57f1e2, which 0x4ee180 sets
    /// to terran (1) when watching a replay (dialog graphics dlgs\terran.grp, the music).
    pub fn local_race(&self) -> usize {
        if self.st.replay {
            return 1;
        }
        (self.st.player_races[self.local as usize] as usize).min(2)
    }

    /// (used, max) supply in whole units, for the HUD.
    pub fn supply(&self, player: u8, race: usize) -> (u32, u32) {
        let p = &self.st.players;
        let (used, max, prov) = (p.supply_used[race][player as usize], p.supply_max[race][player as usize], p.supply_provided[race][player as usize]);
        ((used.max(0) as u32).div_ceil(2), (prov.min(max).max(0) / 2) as u32)
    }

    /// 0x4bd580 on the persistent screen `scr` (screen.rs): the flagged cells get the terrain,
    /// the images are drawn over the screen as 0x497ce0 decides, and the flagged cells are
    /// shaded. Returns the flagged cells.
    pub fn native_frame(&mut self, scr: &mut crate::screen::Screen, vx: i32, vy: i32) -> [u8; 40 * 30] {
        let scrolled = scr.is_scroll(vx, vy);
        let marks = self.sprite_marks(scr, vx, vy, scrolled);
        let levels = crate::fog::Fog::levels(&self.st, vx, vy);
        let dirty = scr.flags(vx, vy, &levels, &marks);
        let mut terrain = vec![0u8; 640 * 400];
        self.native_stage.set(1);
        self.draw(vx, vy, 640, 400, &mut terrain);
        scr.copy_terrain(&dirty, &terrain);
        self.native_stage.set(2);
        *self.gate.borrow_mut() = Some((dirty.to_vec(), scr.rects.clone()));
        let mut pix = std::mem::take(&mut scr.pix);
        self.draw(vx, vy, 640, 400, &mut pix);
        scr.pix = pix;
        self.native_stage.set(0);
        *self.gate.borrow_mut() = None;
        let mut shaded = scr.pix.clone();
        self.shade_buffer(vx, vy, &mut shaded);
        scr.copy_shaded(&dirty, &shaded);
        self.clear_redraw(scr);
        dirty
    }

    /// 0x4bd580's sprite pass (0x498cb0 / 0x498cf0, 0x4983a0, 0x4d57b0, 0x42d280) for a draw at
    /// (`vx`, `vy`): every image of the sprites in the rows from the screen's top (0x5993a4 =
    /// tile row - 4) down gets its screen rectangle (`scr.rects`) recomputed; on a scroll that is
    /// all (0x498cf0, the whole screen is redrawn anyway), else an image with REDRAW flags its
    /// old and new rectangles. The draw pass (0x497ce0) then clears REDRAW on the images of the
    /// sprites it draws, approximated here as the sprites `draw` shows. Returns the flagged cells.
    pub fn sprite_marks(&mut self, scr: &mut crate::screen::Screen, vx: i32, vy: i32, scrolled: bool) -> [u8; 40 * 30] {
        use crate::screen::{clip_rect, mark_rect};
        let mut dirty = [0u8; 40 * 30];
        if scr.rects.len() < self.st.images.len() {
            scr.rects.resize(self.st.images.len(), [0; 4]);
        }
        let first = ((vy >> 5) - 4).max(0) as usize;
        let rows = if scrolled { 0 } else { first };
        let mut clear: Vec<u32> = Vec::new();
        for l in self.st.sprite_rows.iter().skip(rows) {
            let mut s = l.head;
            while s != NIL {
                let sp = &self.st.sprites[s as usize];
                // 0x4982d0: the draw list takes the sprites whose visibility has a bit of the local mask.
                let drawn = sp.visibility & self.st.local_vision_mask != 0;
                let mut i = sp.images.head;
                while i != NIL {
                    let img = &self.st.images[i as usize];
                    let old = scr.rects[i as usize];
                    // 0x4d57b0: the frame's map position and size.
                    let new = match self.a.grp(img.grp).and_then(|g| g.frame(img.frame as usize).map(|f| (g.w, g.h, *f))) {
                        Some((gw, gh, f)) => {
                            let flip = img.flags & bw::sprite::iflag::FLIPPED != 0;
                            let mx = sp.x as i32 + img.x as i32 + if flip { gw / 2 - f.w - f.x } else { f.x - gw / 2 };
                            let my = if img.flags & bw::sprite::iflag::FREEZE_Y != 0 { img.pos_y as i32 } else { sp.y as i32 + img.y as i32 + f.y - gh / 2 };
                            clip_rect(mx, my, f.w, f.h, vx, vy)
                        }
                        None => [0; 4],
                    };
                    if !scrolled && drawn && img.flags & bw::sprite::iflag::REDRAW != 0 {
                        if std::env::var_os("SCBW_MARK_LOG").is_some() {
                            eprintln!("mark f{} sprite {} (id {:#x} vis {:#x} flags {:#x}) image {} id {:#x} flags {:#x} drawn {} old {:?} new {:?}", self.st.frame, s, sp.sprite_id, sp.visibility, sp.flags, i, img.image_id, img.flags, drawn, old, new);
                        }
                        if old[2] > 0 && old[3] > 0 {
                            mark_rect(&mut dirty, old[0] as i32, old[1] as i32, old[2] as i32, old[3] as i32);
                        }
                        if new[2] > 0 && new[3] > 0 {
                            mark_rect(&mut dirty, new[0] as i32, new[1] as i32, new[2] as i32, new[3] as i32);
                        }
                    }
                    if std::env::var_os("SCBW_MARK_LOG2").is_some() && new[2] > 0 && (288..352).contains(&(new[0] as i32 + new[2] as i32 / 2)) && (224..256).contains(&(new[1] as i32 + new[3] as i32 / 2)) {
                        eprintln!("img f{} sprite {} (id {:#x} vis {:#x} flags {:#x}) image {} id {:#x} flags {:#x} anim {} rect {:?} drawn {}", self.st.frame, s, sp.sprite_id, sp.visibility, sp.flags, i, img.image_id, img.flags, img.iscript.anim, new, drawn);
                    }
                    scr.rects[i as usize] = new;
                    if drawn {
                        clear.push(i);
                    }
                    i = img.link.next;
                }
                s = self.st.sprites[s as usize].link.next;
            }
        }
        scr.clear = clear;
        dirty
    }

    /// 0x497ce0's tail: the draw pass clears REDRAW on the images of the sprites it drew.
    pub fn clear_redraw(&mut self, scr: &mut crate::screen::Screen) {
        for i in std::mem::take(&mut scr.clear) {
            self.st.images[i as usize].flags &= !bw::sprite::iflag::REDRAW;
        }
    }

    /// screen.rs: the fog shading (0x4808e0) of the buffer `out` (640 x 400) at (vx, vy).
    pub fn shade_buffer(&self, vx: i32, vy: i32, out: &mut [u8]) {
        self.fog.shade(&self.st, &self.dark, vx, vy, out, 640, 400);
    }

    fn sprite_seen(&self, s: u32) -> bool {
        let sp = &self.st.sprites[s as usize];
        sp.flags & bw::sprite::sflag::HIDDEN == 0 && sp.visibility & self.st.local_vision_mask != 0
    }

    /// (x, y, unit) for every selectable unit the local player can see.
    pub fn unit_positions(&self) -> Vec<(i32, i32, u32)> {
        let flags = &self.a.dat().units.flags;
        let mut v = Vec::new();
        let mut u = self.st.visible_units.head;
        while u != NIL {
            let un = &self.st.units[u as usize];
            if flags[un.unit_type as usize] & 0x10 == 0 && self.st.unit_alive(u) && self.sprite_seen(un.sprite) {
                let s = &self.st.sprites[un.sprite as usize];
                v.push((s.x as i32, s.y as i32, u));
            }
            u = un.link.next;
        }
        v
    }

    /// Units whose units.dat bounds intersect the map-space rectangle.
    pub fn units_in_rect(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<u32> {
        let d = &self.a.dat().units.dimensions;
        self.unit_positions()
            .into_iter()
            .filter(|&(x, y, u)| {
                let dm = d[self.st.units[u as usize].unit_type as usize];
                let (l, t, r, b) = ((dm & 0xFFFF) as i32, (dm >> 16 & 0xFFFF) as i32, (dm >> 32 & 0xFFFF) as i32, (dm >> 48) as i32);
                x - l <= x1.max(x0) && x + r >= x0.min(x1) && y - t <= y1.max(y0) && y + b >= y0.min(y1)
            })
            .map(|(_, _, u)| u)
            .collect()
    }

    /// Draw the view at (vx, vy) into an indexed buffer of vw*vh.
    /// 0x4bd580 between the sprites and the fog: on the space platform (tileset 1,
    /// 0x57f1dc) the parallax stars, moved for the screen position first (0x49c440 ->
    /// 0x49bfd0: clamped to the map, 8-pixel aligned).
    /// screen.rs: the pixels about to be shaded.
    fn keep_pre_fog(&self, out: &[u8]) {
        if self.keep_pre.get() {
            *self.pre_fog.borrow_mut() = out.to_vec();
        }
    }

    fn draw_stars(&self, vx: i32, vy: i32, out: &mut [u8], w: usize) {
        let Some(p) = self.parallax.as_ref().filter(|_| self.st.tileset == 1) else { return };
        let mut p = p.borrow_mut();
        p.scroll_to(vx.max(0) & !7, vy.max(0) & !7);
        p.draw(out, w);
    }

    pub fn draw(&self, vx: i32, vy: i32, vw: i32, vh: i32, out: &mut [u8]) {
        // Terrain from the live megatile map (0x628494), which creep changes update.
        let (tw, th) = (self.terrain.0 as i32, self.terrain.1 as i32);
        let mw = self.st.terrain.width as i32;
        let mut tile = [0u8; 32 * 32];
        let (x0, y0) = (vx.clamp(0, tw - 1) >> 5, vy.clamp(0, th - 1) >> 5);
        let (x1, y1) = ((vx + vw - 1).clamp(0, tw - 1) >> 5, (vy + vh - 1).clamp(0, th - 1) >> 5);
        let stage = self.native_stage.get();
        let (y0, y1) = if stage == 2 { (1, 0) } else { (y0, y1) };
        for ty in y0..=y1 {
            for tx in x0..=x1 {
                let i = (ty * mw + tx) as usize;
                let raw = self.st.terrain.megatiles[i];
                self.ts.draw_megatile(raw as usize & 0x7fff, &mut tile, 32);
                // 0x49b9f0: the 16 minitile draws (0x40c3b0) are `draw_megatile` above; a flagged tile
        // next to creep gets its edge piece (0x40aae0).
                let edge = self.st.terrain.creep_edges[i];
                if raw & 0x8000 != 0 && edge != 0 {
                    if let Some(g) = &self.creep_grp {
                        g.draw(edge as usize - 1, false, 0, 0, &mut tile, 32, 32, crate::grp::Blend::Normal);
                    }
                }
                for py in 0..32 {
                    let oy = ty * 32 + py - vy;
                    if oy < 0 || oy >= vh {
                        continue;
                    }
                    for px in 0..32 {
                        let ox = tx * 32 + px - vx;
                        if ox >= 0 && ox < vw {
                            out[(oy * vw + ox) as usize] = tile[(py * 32 + px) as usize];
                        }
                    }
                }
            }
        }
        if stage == 1 {
            return;
        }
        // Sprites by elevation, then tile row (row lists as the game keeps them).
        let mut order: Vec<u32> = Vec::new();
        for l in &self.st.sprite_rows {
            let mut s = l.head;
            while s != NIL {
                order.push(s);
                s = self.st.sprites[s as usize].link.next;
            }
        }
        order.retain(|&s| {
            let sp = &self.st.sprites[s as usize];
            self.sprite_seen(s) && (sp.x as i32 - vx).abs() < vw + 256 && (sp.y as i32 - vy).abs() < vh + 256
        });
        // 0x42d4c0 keys each sprite, 0x42d400 / 0x42d370 / 0x42d460 heap-sort them and
        // 0x498d40 draws in ascending key order.
        let keys = order.iter().map(|&s| (sprite_draw_key(&self.st.sprites[s as usize], s), s)).collect();
        let mut order = heap_draw_order(keys);
        // 0x4bd580: sprites (0x498d40), then fog of war over terrain and sprites alike
        // (0x4808e0), then the right-click marker (0x488180) unshaded.
        let fogged = order.len();
        // 0x488180: the right-click marker is drawn on top while shown, though its
        // sprite stays hidden.
        if let (true, Some(t)) = (self.st.marker_shown, self.st.marker_thingy) {
            let s = self.st.thingies[t as usize].sprite;
            if s != NIL {
                order.push(s);
            }
        }
        // Selection circles (0x4d7070 / 0x4d6810): image 0x231 + the sprite's circle size,
        // below the sprite, colored from tselect.pcx by 0x581d6a (State::circle_color; own 0, ally 1, enemy 2).
        let sp_dat = &self.a.dat().sprites;
        let circled: std::collections::HashMap<u32, (u8, u32)> = self
            .st
            .selected
            .iter()
            .map(|&u| {
                let un = &self.st.units[u as usize];
                (un.sprite, (self.st.circle_color[un.player as usize], u))
            })
            .collect();
        // A clicked sprite's flash circle (0x4ebbd0, sprite flag 1) is drawn like a selected one.
        let flashed: Vec<(u32, u8)> = order
            .iter()
            .filter(|&&s| self.st.sprites[s as usize].flags & 1 != 0 && self.st.sprites[s as usize].selection_timer != 0)
            .map(|&s| {
                let p = self.st.sprites[s as usize].owner as usize;
                (s, self.st.circle_color[p])
            })
            .collect();
        let total = order.len();
        let lum = crate::grp::luminance(&self.ts.palette);
                for (k, s) in order.into_iter().enumerate() {
            if k == fogged && stage == 2 {
                return;
            }
            if k == fogged {
                self.draw_stars(vx, vy, out, vw as usize);
                self.keep_pre_fog(out);
                self.fog.shade(&self.st, &self.dark, vx, vy, out, vw as usize, vh as usize);
            }
            let sp = &self.st.sprites[s as usize];
            // A teammate's selection (sprite flag bits 1..2, 0x499a10): image 0x23b + the
            // circle size in the owner's circle color (0x4d7070 / 0x4e65c0).
            if (sp.flags >> 1) & 3 != 0 {
                let id = sp.sprite_id as usize;
                if let Some(g) = self.a.grp(0x23b + sp_dat.selection_circle[id] as u16) {
                    let c = self.st.circle_color.get(sp.owner as usize).copied().unwrap_or(0);
                    let mut table = [0u8; 256];
                    for (k, t) in table.iter_mut().enumerate() {
                        *t = if k < 8 { self.tselect.get(c as usize * 8 + k).copied().unwrap_or(k as u8) } else { k as u8 };
                    }
                    let x = sp.x as i32 - g.w / 2 - vx;
                    let y = sp.y as i32 + sp_dat.selection_offset[id] as i32 - g.h / 2 - vy;
                    g.draw(0, false, x, y, out, vw, vh, Blend::Colors(&table));
                }
            }
            if let Some(c) = circled.get(&s).map(|&(c, _)| c).or_else(|| flashed.iter().find(|f| f.0 == s).map(|f| f.1)) {
                let id = sp.sprite_id as usize;
                if let Some(g) = self.a.grp(0x231 + sp_dat.selection_circle[id] as u16) {
                    let mut table = [0u8; 256];
                    for (k, t) in table.iter_mut().enumerate() {
                        *t = if k < 8 { self.tselect.get(c as usize * 8 + k).copied().unwrap_or(k as u8) } else { k as u8 };
                    }
                    let x = sp.x as i32 - g.w / 2 - vx;
                    let y = sp.y as i32 + sp_dat.selection_offset[id] as i32 - g.h / 2 - vy;
                    g.draw(0, false, x, y, out, vw, vh, Blend::Colors(&table));
                }
            }
            let mut i = sp.images.tail;
            while i != NIL {
                let cur = i;
                let img = &self.st.images[i as usize];
                i = img.link.prev;
                if img.flags & bw::sprite::iflag::HIDDEN != 0 {
                    continue;
                }
                // 0x497ce0 (screen.rs, stage 2): an image with a rectangle on the screen is drawn when
                // REDRAW is set or a flagged cell lies under it (0x497000).
                if stage == 2 {
                    if let Some((dirty, rects)) = self.gate.borrow().as_ref() {
                        let r = rects.get(cur as usize).copied().unwrap_or([0; 4]);
                        let (x, y, w, h) = (r[0] as i32, r[1] as i32, r[2] as i32, r[3] as i32);
                        if w <= 0 || h <= 0 {
                            continue;
                        }
                        if img.flags & bw::sprite::iflag::REDRAW == 0 && !(y / 16..=(y + h - 1) / 16).any(|cy| (x / 16..=(x + w - 1) / 16).any(|cx| dirty.get((cy * 40 + cx) as usize).is_some_and(|&c| c != 0))) {
                            continue;
                        }
                    }
                }
                if img.modifier == 0xf {
                    // 0x4d5280: the placement box image, a rectangle outline in color
                    // 0x6ceb32 the size of its one-frame GRP (w | h << 16, 0x4d6740).
                    let (bw, bh) = (img.coloring as u16 as i32, (img.coloring >> 16) as u16 as i32);
                    let (x, y) = (sp.x as i32 + img.x as i32 - bw / 2 - vx, sp.y as i32 + img.y as i32 - bh / 2 - vy);
                    rect(out, vw, vh, (x, y, x + bw - 1, y + bh - 1), self.minimap.colors[0x12]);
                    continue;
                }
                let Some(g) = self.a.grp(img.grp) else { continue };
                let x = sp.x as i32 + img.x as i32 - g.w / 2 - vx;
                // 0x4d57b0: a FREEZE_Y image stays at its kept map y (the frame's top-left).
                let y = if img.flags & bw::sprite::iflag::FREEZE_Y != 0 {
                    img.pos_y as i32 - g.frame(img.frame as usize).map_or(0, |f| f.y) - vy
                } else {
                    sp.y as i32 + img.y as i32 - g.h / 2 - vy
                };
                // 0x4d5cd0 (0x4d5c90 flipped): draw function 12 fills the image's shape with
                // frame `coloring` of image 0xd2's GRP (DAT_0051d218).
                let warp = (img.modifier == 12).then(|| self.a.grp(0xd2).and_then(|t| t.pixels(img.coloring as u32 as usize))).flatten();
                let blend = match img.modifier {
                    12 => match &warp {
                        Some((px, w, h)) => Blend::Texture(px, *w, *h, &self.player_colors[(sp.owner as usize).min(11)]),
                        None => Blend::Normal,
                    },
                    10 => Blend::Remap(&self.shadow),
                    // 0x5125a0 table: cloaking draw functions (2..4 distort, 5..7 translucent).
                    2..=4 => Blend::Cloak(&lum),
                    5..=7 => Blend::CloakTrans(&self.remaps[4], &self.player_colors[(sp.owner as usize).min(11)]),
                    9 => match self.a.dat().images.remapping[img.image_id as usize] {
                        r @ 1..=7 => Blend::Table(&self.remaps[r as usize - 1]),
                        _ => Blend::Normal,
                    },
                    _ => Blend::Player(&self.player_colors[(sp.owner as usize).min(11)]),
                };
                let flip = img.flags & bw::sprite::iflag::FLIPPED != 0;
                // Debug: SCBW_FORCE_FRAME="sprite,frame" draws that sprite's main image at another frame.
                let fr = std::env::var("SCBW_FORCE_FRAME").ok().and_then(|v| { let (a, b) = v.split_once(',')?; (a.parse::<u32>().ok()? == s && img.modifier == 0).then(|| b.parse::<usize>().ok()).flatten() }).unwrap_or(img.frame as usize);
                g.draw(fr, flip, x, y, out, vw, vh, blend);
                if matches!(img.modifier, 2 | 4 | 5 | 7) {
                    // 0x4d55b0 / 0x4d5530: the fade pass, level = the image's +0x30 byte.
                    let pc = &self.player_colors[(sp.owner as usize).min(11)];
                    g.draw(img.frame as usize, flip, x, y, out, vw, vh, Blend::CloakFade(&lum, img.coloring as u8 as i8, pc));
                }
            }
            // Health bar (0x4d6420 / 0x4d6010), above the sprite's images.
            if let Some(&(_, u)) = circled.get(&s) {
                let t = self.st.units[u as usize].unit_type as usize;
                if self.a.dat().units.flags[t] & 0x2000_0000 == 0 {
                    let id = sp.sprite_id as usize;
                    let ch = self.a.grp(0x231 + sp_dat.selection_circle[id] as u16).and_then(|g| g.frame(0).map(|f| f.h)).unwrap_or(0);
                    let st = &self.st;
                    with_data(self.a, |d| {
                        let (w, h, dy) = crate::hpbar::layout(st, d, u, ch);
                        // 0x4d57b0: map position, clipped to the 640x400 game screen.
                        let (mut x, mut y) = (sp.x as i32 - w / 2 - vx, sp.y as i32 + dy - h / 2 - vy);
                        let mut clip = crate::hpbar::Clip { left: 0, top: 0, w, h };
                        if x < 0 {
                            clip.w += x;
                            clip.left = -x;
                            x = 0;
                        }
                        clip.w = clip.w.min(vw - x);
                        if y < 0 {
                            clip.h += y;
                            clip.top = -y;
                            y = 0;
                        }
                        clip.h = clip.h.min(vh.min(400) - y);
                        let mut surf = crate::hpbar::Surface { px: out, w: vw, h: vh };
                        crate::hpbar::draw(&mut surf, &self.thpbar, st, d, u, x, y, clip);
                    });
                }
            }
        }
        if total == fogged && stage != 2 {
            self.draw_stars(vx, vy, out, vw as usize);
            self.keep_pre_fog(out);
            self.fog.shade(&self.st, &self.dark, vx, vy, out, vw as usize, vh as usize);
        }
    }

    pub fn palette(&self) -> &[[u8; 3]; 256] {
        &self.ts.palette
    }

    /// The unit under map point (x, y), if any (0x46f3a0).
    pub fn unit_at(&mut self, x: i32, y: i32) -> Option<u32> {
        let st = &mut self.st;
        let u = with_data(self.a, |d| st.unit_at_point(d, x as i16, y as i16));
        (u != NIL).then_some(u)
    }

    /// 0x4564e0: right-click on the map at map point `p`. Nothing is sent unless the
    /// selection is the local player's and can take orders, nor when the lone selected unit
    /// is clicked (a building with a rally point excepted).
    pub fn map_right_click(&mut self, p: (i32, i32), queued: bool) {
        self.sim_selection();
        let sel = self.client_selection();
        let sent0 = self.sent_selection.first().copied().unwrap_or(NIL);
        let st = &mut self.st;
        let r = with_data(self.a, |d| st.hover_cursor(d, &sel, sent0, p, (0, 0), false, queued));
        if r.is_some_and(|(_, _, ack)| ack) {
            self.voice_yes();
        }
    }

    /// Right-click at map point `p` (0x4c2370).
    pub fn right_click(&mut self, p: (i32, i32), queued: bool) {
        let t = self.unit_at(p.0, p.1).unwrap_or(NIL);
        self.click_feedback(p, t);
        self.sim_selection();
        self.st.command_right_click_packet((p.0 as i16, p.1 as i16), t, 0xe4, queued);
        let (active, selected) = (self.client_selection().active, self.st.selected.clone());
        let st = &mut self.st;
        if with_data(self.a, |d| st.right_click_accepted(d, &selected, active, t)) {
            self.voice_yes();
        }
    }

    /// 0x458d50 (cached by 0x458e90 / 0x459a30): the icon of the card button drawn lit
    /// (0x68c1bc, state 2 in 0x458900): orders.dat highlight of the active unit's order,
    /// or of its subunit's order when that has none (or the former is 0xe5).
    pub fn card_highlight(&self) -> Option<u16> {
        let a = self.client_selection().active;
        if a == NIL {
            return None;
        }
        let un = &self.st.units[a as usize];
        let hl = |o: u8| with_data(self.a, |d| d.dat.orders.highlight[o as usize]);
        let sub = (un.subunit != NIL).then(|| hl(self.st.units[un.subunit as usize].order));
        let s2 = sub.unwrap_or(0xffff);
        let mut s3 = hl(un.order);
        if s3 == 0xffff || (s2 != 0xffff && s3 == 0xe5) {
            s3 = s2;
        }
        (s3 != 0xffff).then_some(s3)
    }

    /// 0x4563a0 / 0x48f4d0: the active unit acknowledges an order.
    pub fn voice_yes(&mut self) {
        let sel = self.client_selection();
        let u = sel.active;
        let (st, v) = (&self.st, &mut self.voices);
        if let Some(id) = with_data(self.a, |d| (crate::voices::order_ack_gate(st, d, &sel)).then(|| v.yes(st, d, u)).flatten()) {
            self.st.ui_sounds.push(id);
            self.st.talked.push((u, id));
        }
    }

    /// 0x49aef0 / 0x48f910: the highest-ranked selected unit (units.dat rank + its
    /// rank increase, 0x49a350) answers a new selection.
    pub fn voice_what(&mut self) {
        let st = &self.st;
        let best = with_data(self.a, |d| {
            self.st.selected.iter().copied().max_by_key(|&u| {
                let un = &st.units[u as usize];
                d.dat.units.rank[un.unit_type as usize] as u32 + un.unknown_8e as u32
            })
        });
        let Some(u) = best else { return };
        let (st, v) = (&self.st, &mut self.voices);
        if let Some(id) = with_data(self.a, |d| v.what(st, d, u)) {
            self.st.ui_sounds.push(id);
            self.st.talked.push((u, id));
        }
    }

    /// The status bar's selection (active unit, count).
    pub fn client_selection(&self) -> bw::buttons::Selection {
        with_data(self.a, |d| self.st.client_selection(d, &self.st.selected))
    }

    /// 0x48ca10: end targeting: the card goes back to the unit's own set (0xe4). Whether it was on.
    /// (The cancel button's state, cursor and dirty rects are drawn from the state each frame.)
    pub fn end_targeting(&mut self) -> bool {
        let was = self.targeting.take().is_some();
        if was {
            self.card_menu = None;
        }
        was
    }

    /// 0x4599a0
    /// 0x458de0: the button set on the card: an open menu, the cancel sets while targeting
    /// (0xe5) or placing (0xe6), else the active unit's set (+0x94).
    pub fn card_set(&self, s: &bw::buttons::Selection) -> Option<usize> {
        // 0x458de0: a replay always shows its controls (0xf8 while paused).
        if self.st.replay {
            return Some(if self.st.replay_paused { 0xf8 } else { 0xf9 });
        }
        if self.targeting.is_some() {
            return Some(0xe5);
        }
        if self.placing.is_some() {
            return Some(0xe6);
        }
        if let Some(m) = self.card_menu {
            return Some(m as usize);
        }
        // 0x4599a0: 0xe4 shows 0x458bc0's set for several units, else the active unit's.
        if s.active == NIL {
            return None;
        }
        let multi = if s.count > 1 { with_data(self.a, |d| self.st.multi_card_set(d, s)) } else { 0xe4 };
        Some(if multi != 0xe4 { multi as usize } else { self.st.units[s.active as usize].button_set as usize })
    }

    /// The command card (0x4591d0).
    pub fn card(&self) -> bw::buttons::Card {
        let s = self.client_selection();
        match self.card_set(&s) {
            Some(set) => with_data(self.a, |d| self.st.command_card(d, set, self.local, &s)),
            None => [None; 9],
        }
    }

    /// Press a command card button.
    pub fn press(&mut self, btn: &bw::buttons::Button, queued: bool) {
        use bw::buttons::ButtonAction::*;
        let s = self.client_selection();
        let act = with_data(self.a, |d| self.st.button_action(d, btn, self.local, &s, queued));
        // 0x423760 (return cargo): 0x48f4d0, the acknowledgement, before the command.
        if btn.act == 0x423760 && matches!(act, Send(_)) {
            self.voice_yes();
        }
        match act {
            None => {}
            Send(p) => {
                self.send(&p);
            }
            Target { ground, unit, fog } => self.targeting = Some((ground, unit, fog)),
            Place { order, unit_type } => self.set_placing(Some((order, unit_type))),
            // 0x459af0 / 0x4599a0: set 0xe4 means the selected unit's own button set.
            Menu(m) => self.card_menu = (m != 0xe4).then_some(m),
            CancelTargeting => {
                self.end_targeting();
            }
            CancelPlacement => self.set_placing(Option::None),
            // 0x423930: no larvae, no change (0x49aef0 only runs with some).
            SelectLarvae(l) if l.is_empty() => {}
            SelectLarvae(l) => self.set_selected(l),
            Error(Option::None) => self.show_error(btn.disabled_str),
            Error(Some((sound, msg))) => {
                self.st.ui_sounds.push(sound);
                self.show_error(msg);
            }
            ReplayPause => self.st.replay_paused = !self.st.replay_paused,
            ReplayFaster => {
                let st = &mut self.st;
                if st.replay_speed < 6 {
                    st.replay_speed += 1;
                } else if st.replay_mult < 16 {
                    st.replay_mult *= 2;
                }
            }
            ReplaySlower => {
                let st = &mut self.st;
                if st.replay_mult > 1 {
                    st.replay_mult /= 2;
                } else if st.replay_speed > 0 {
                    st.replay_speed -= 1;
                }
            }
        }
    }

    /// A map click while targeting (0x46f5b0).
    /// 0x456490: the remembered (fogged) building under the point flashes (0x487a10) and
    /// its type goes with the command, else the clicked unit's selection circle flashes
    /// (sprite +0xf) or the marker shows where the ground was clicked (type 0xe4).
    fn click_feedback(&mut self, p: (i32, i32), t: u32) -> u16 {
        let st = &mut self.st;
        if let Some(fog) = with_data(self.a, |d| st.fog_thingy_at(d, p.0, p.1)) {
            let s = st.fog_thingies[fog as usize].sprite;
            st.sprites[s as usize].selection_timer = 0x1f;
            return st.fog_thingies[fog as usize].hp as u16;
        }
        if t != NIL {
            let s = st.units[t as usize].sprite;
            st.sprites[s as usize].selection_timer = 0x1f;
            return 0xe4;
        }
        with_data(self.a, |d| st.show_marker(d, p.0 as i16, p.1 as i16));
        0xe4
    }

    pub fn target_click(&mut self, p: (i32, i32), queued: bool) {
        let Some(modes) = self.targeting.take() else { return };
        let t = self.unit_at(p.0, p.1).unwrap_or(NIL);
        let ty = self.click_feedback(p, t);
        self.sim_selection();
        let sel = self.st.selected.clone();
        let st = &mut self.st;
        let r = with_data(self.a, |d| st.target_click(d, &sel, modes, (p.0 as i16, p.1 as i16), t, ty, queued));
        if let Err(e) = r {
            self.show_error(e);
        }
        self.card_menu = Option::None;
        self.voice_yes();
    }

    /// 0x48d660: the placement tile (0x640890) and its screen position for the cursor `c`
    /// (screen px) with the screen at `v`: the screen cell under the cursor, counted from
    /// the screen's first tile; a tile left of / above the screen moves on by one.
    /// None outside the 640x400 map view.
    pub fn placement_cursor(c: (i32, i32), v: (i32, i32)) -> Option<((i16, i16), (i32, i32))> {
        if !(0..0x280).contains(&c.0) || !(0..400).contains(&c.1) {
            return None;
        }
        let mut t = ((c.0 >> 5) + (v.0 >> 5), (c.1 >> 5) + (v.1 >> 5));
        let mut p = (t.0 * 32 - v.0, t.1 * 32 - v.1);
        if p.0 < 0 {
            t.0 += 1;
            p.0 += 32;
        }
        if p.1 < 0 {
            t.1 += 1;
            p.1 += 32;
        }
        Some(((t.0 as i16, t.1 as i16), p))
    }

    /// 0x48dce0: the placement check at the cursor tile (grid slot 1, remembered creep and
    /// fog). An addon (units.dat flag 0x2) also needs its parent building's spot, the
    /// addon offset (0x662538) back, free (slot 0); the addon's failure wins.
    fn placement_result(&mut self, t: u16) -> u8 {
        let (tx, ty) = self.place_tile;
        let (u, me) = (self.client_selection().active, self.local);
        let st = &mut self.st;
        with_data(self.a, |d| {
            let r = st.placement_check(d, u, me, tx, ty, t, 1, true, false, false);
            if d.dat.units.flags[t as usize] & 2 == 0 || u == NIL {
                return r;
            }
            let v = d.dat.units.addon_position[t as usize];
            let tile = |p: i32| ((p + ((p >> 31) & 0x1f)) >> 5) as i16;
            let r2 = st.placement_check(d, u, me, tx - tile(v as u16 as i16 as i32), ty - tile((v >> 16) as u16 as i16 as i32), st.units[u as usize].unit_type, 0, true, false, false);
            if r == 0 { r2 } else { r }
        })
    }

    /// 0x48ddc0: update the placement box for the cursor `c` (screen px) with the screen at
    /// `v`: the tile under it (0x48d660) and the check result there (0x48dce0, kept in
    /// `place_err`). With the cursor off the map view the boxes are hidden (0x48d7b0) and
    /// nothing changes.
    pub fn check_placement(&mut self, c: (i32, i32), v: (i32, i32)) {
        let Some(_) = self.placing else { return };
        let Some((tile, _)) = Self::placement_cursor(c, v) else { return };
        self.check_placement_tile(tile);
    }

    /// 0x48dce0 for the placement tile `tile` itself (debug commands).
    pub fn check_placement_tile(&mut self, tile: (i16, i16)) {
        let Some((_, t)) = self.placing else { return };
        self.place_tile = tile;
        self.place_err = self.placement_result(t);
        self.place_ok = self.place_err == 0;
    }

    /// 0x48e5d0: the click while placing: a refused spot (0x48e4e0 with the result in
    /// 0x640958) gets the error voice and line (0x48f7b0) and placing goes on; a free one
    /// the race's placement sound (0x48eff0) and the build command (0x0c) at the tile,
    /// and placing ends (0x48e310).
    /// 0x48e4e0: the placement result: error or placement sound, then the box refresh (inline here).
    pub fn build(&mut self) {
        let Some((order, t)) = self.placing else { return };
        let (tx, ty) = self.place_tile;
        if self.place_err != 0 {
            if order == 0x47 {
                let u = self.client_selection().active;
                let st = &mut self.st;
                if u != NIL {
                    with_data(self.a, |d| st.land_refused_sound(d, u));
                }
            } else {
                let (u, r) = (self.client_selection().active, self.place_err);
                let st = &mut self.st;
                if u != NIL {
                    with_data(self.a, |d| st.placement_blocked_sound(d, u, bw::build::PLACEMENT_ERRORS.get(r as usize).copied().unwrap_or(0)));
                }
            }
            return;
        }
        self.set_placing(None);
        let mut pkt = vec![0x0c, order];
        pkt.extend_from_slice(&(tx as u16).to_le_bytes());
        pkt.extend_from_slice(&(ty as u16).to_le_bytes());
        pkt.extend_from_slice(&t.to_le_bytes());
        // 0x48eff0: the building race's placement sound (sfx 4 + race; neutral = 4 via
        // `supply_race_of`), played at volume 99 (`Audio::play` applies the speech-mute /5 of
        // 0x64086c).
        let race = with_data(self.a, |d| bw::State::supply_race_of(d, t));
        self.st.ui_sounds.push(4 + race);
        self.send(&pkt);
        self.card_menu = Option::None;
    }

    /// The selected building's statdata panel, if it shows one.
    pub fn status_panel(&self, ui: &crate::ui::Ui) -> Option<(crate::statdata::Panel, Vec<(i16, crate::statdata::Show)>)> {
        if self.st.selected.len() > 1 {
            return Some((crate::statdata::Panel::Group, crate::statdata::group_panel(&self.st.selected)));
        }
        let [u] = self.st.selected[..] else { return None };
        let st = &self.st;
        with_data(self.a, |d| {
            if let Some(p) = crate::statdata::transport_panel(st, d, &ui.stat_txt, u) {
                return Some((crate::statdata::Panel::Unit, p));
            }
            if let Some(p) = crate::statdata::morph_panel(st, d, &ui.stat_txt, u) {
                return Some((crate::statdata::Panel::Training, p));
            }
            crate::statdata::building_panel(st, d, &ui.stat_txt, u).or_else(|| Some((crate::statdata::Panel::Unit, crate::statdata::unit_panel(st, d, &ui.stat_txt, u))))
        })
    }

    /// The portrait follows the status unit (the first selected). 0x45efe0: a unit that
    /// talks (`st.talked`) takes it over, talking, for its sound's length (at least 1000 ms,
    /// 0x45ef50) unless a talk runs; then 0x45ec40 restores the selection's. `mode` is the
    /// video option (0 none, 1 still, 2 animating).
    pub fn portrait_tick(&mut self, ui: &crate::ui::Ui, ms: u32, mode: i16) {
        let talked = std::mem::take(&mut self.st.talked);
        let dropped = std::mem::take(&mut self.st.portrait_dropped);
        // A front end with a clock drives the real-time timers of trigger waits (headless
        // runs, and the screenshot mode with ms 0, have none).
        self.st.ui_attached = ms != 0;
        // 0x4c6de0: the run loop moves the camera; front ends without one end the scroll at
        // once (0x4894a0).
        if self.st.center_view.take().is_some() {
            self.st.trigger_wait_end();
        }
        // 0x45edd0: a transmission replaces the running timer (id 4); the talking portrait
        // (timer 3, 0x45ec40) and the trigger wait (0x45e610) end with it.
        let started = std::mem::take(&mut self.st.transmissions);
        if let Some(&(_, len)) = started.last() {
            self.trans_left = Some(len);
        }
        if let Some(left) = self.trans_left {
            if left <= ms {
                self.trans_left = None;
                self.talk_left = 0;
                self.st.trigger_wait_end();
            } else {
                self.trans_left = Some(left - ms);
            }
        }
        let Some(ps) = ui.portraits.as_ref() else { return };
        self.portrait.borrow_mut().animate = mode == 2;
        if let Some(&(t, len)) = started.last() {
            if let Some(p) = Some(crate::portrait::unit_portrait(&self.a.dat().units.portrait, self.st.mission, t)).filter(|&p| p < 110 && mode != 0) {
                self.talk_left = len;
                self.talk_unit = None;
                self.portrait.borrow_mut().show_talking(ps, &self.a.files, 0, p);
            }
        }
        // 0x45ea30: the generic advisor portrait (0x52) takes the unit owner's color.
        let portrait = |s: &Self, u: u32| {
            let p = crate::portrait::unit_portrait(&s.a.dat().units.portrait, s.st.mission, s.st.units[u as usize].unit_type);
            let p = if p == 0x52 { s.st.advisor_portrait(s.st.sprites[s.st.units[u as usize].sprite as usize].owner) } else { p };
            Some(p).filter(|&p| p < 110 && mode != 0)
        };
        let files = &self.a.files;
        let mut pl = self.portrait.borrow_mut();
        if self.talk_left == 0 {
            if let Some(&(u, sfx)) = talked.first() {
                if let Some(p) = portrait(self, u) {
                    let len = crate::audio::duration_ms(files, self.a.dat(), sfx).unwrap_or(0);
                    // ponytail: the callers' duration (EDI) also adds a per-sfx extra
                    // (0x68cd38) that is not read here.
                    self.talk_left = (len / 1000 * 1000).max(1000);
                    self.talk_unit = Some(u);
                    pl.show_talking(ps, files, u + 1, p);
                }
            }
        } else {
            self.talk_left = self.talk_left.saturating_sub(ms);
            if self.talk_left == 0 {
                self.talk_unit = None;
                let active = self.client_selection().active;
                let p = Some(active).filter(|&u| u != NIL).and_then(|u| portrait(self, u));
                pl.end_talk(ps, files, if active == NIL { 0 } else { active + 1 }, p);
            }
        }
        // 0x49eb70: the talking unit died; the portrait hides until the talk timer ends
        // (0x45ec40 event 3 then shows the selection's again). The selection's own
        // portrait goes with the selection update (0x45ebc0).
        if self.talk_left != 0 && self.talk_unit.is_some_and(|u| dropped.contains(&u)) {
            self.talk_unit = None;
            pl.hide();
        }
        if self.talk_left == 0 {
            // 0x45ebc0 with the status unit 0x597248 (index + 1; 0 for none).
            let active = self.client_selection().active;
            let p = Some(active).filter(|&u| u != NIL).and_then(|u| portrait(self, u));
            pl.show_unit(ps, files, if active == NIL { 0 } else { active + 1 }, p);
        }
        pl.tick(ps, files, ms, mode == 2);
    }

    /// A click at screen (x, y) on a status panel button (0x4573a0); true if handled.
    /// The enabled status panel button (a queued unit, the research / upgrade cancel icon,
    /// a group wireframe 33..44 or a passenger 18..32: all type 2) under (x, y): these act
    /// when released on them (0x4e1a70 -> 0x4e19f0 -> event 0xe code 2, e.g. 0x458220),
    /// drawn pressed while held.
    pub fn status_button_at(&self, ui: &crate::ui::Ui, x: i32, y: i32) -> Option<i16> {
        let (_, ctls) = self.status_panel(ui)?;
        ctls.into_iter().find_map(|(id, show)| {
            let (l, t, r, b) = ui.statdata.screen_rect(id)?;
            use crate::statdata::Show;
            let button = matches!(show, Show::Button { .. } | Show::Slot { num: 1.., .. } | Show::GroupWire(_) | Show::Cargo { .. });
            (button && (l..=r).contains(&x) && (t..=b).contains(&y)).then_some(id)
        })
    }

    pub fn status_click(&mut self, ui: &crate::ui::Ui, x: i32, y: i32, shift: bool, ctrl: bool) -> bool {
        let Some((panel, ctls)) = self.status_panel(ui) else { return false };
        for (id, show) in ctls {
            let Some((l, t, r, b)) = ui.statdata.screen_rect(id) else { continue };
            if (l..=r).contains(&x) && (t..=b).contains(&y) {
                let pkt = match show {
                    // A passenger: unload it (command 0x29 with its handle).
                    crate::statdata::Show::Cargo { unit, .. } => {
                        let h = self.st.unit_handle(unit) as u16;
                        Some(vec![0x29, h as u8, (h >> 8) as u8])
                    }
                    // 0x458220, a unit of a multiple selection: shift drops it, ctrl keeps
                    // the shown units of its type, else it alone stays selected.
                    crate::statdata::Show::GroupWire(unit) => {
                        let shown: Vec<u32> = self.st.selected.iter().copied().take(12).collect();
                        let ty = self.st.units[unit as usize].unit_type;
                        let sel = if shift {
                            shown.into_iter().filter(|&u| u != unit).collect()
                        } else if ctrl {
                            shown.into_iter().filter(|&u| self.st.units[u as usize].unit_type == ty).collect()
                        } else {
                            vec![unit]
                        };
                        // 0x458220: with Alt (0x596a2a) a lone result goes to its best recent
                        // group (0x496d30) when it has one, and that group is selected instead.
                        let mut sel = sel;
                        if sel.len() == 1 && self.st.key_alt {
                            let h = self.st.unit_handle(sel[0]);
                            if let Some(g) = self.st.recent_group_of(h) {
                                let grp = with_data(self.a, |d| self.st.select_recent_group(d, g));
                                if !grp.is_empty() {
                                    sel = grp;
                                }
                            }
                        }
                        // 0x49ae40 + 0x4c0860: no voice (0x458220 does not run 0x49aef0).
                        self.set_selected(sel);
                        self.card_menu = None;
                        self.set_placing(None);
                        return true;
                    }
                    // 0x4573a0 control 0x11 (the morphing unit's button): an egg, cocoon or
                    // lurker egg (0x24 / 0x3b / 0x61) cancels its morph (0x423430: command
                    // 0x18) unless disabled (0x4020b0); any other unit cancels its building
                    // morph (0x4232d0: command 0x34). Not in a replay (0x6d0f14).
                    _ if id == 0x11 => {
                        let a = self.client_selection().active;
                        (a != NIL && !self.st.replay).then(|| &self.st.units[a as usize]).and_then(|un| match un.unit_type {
                            0x24 | 0x3b | 0x61 => (!crate::voices::disabled(un)).then(|| vec![0x18]),
                            _ => Some(vec![0x34]),
                        })
                    }
                    _ => crate::statdata::click(panel, id),
                };
                if let Some(pkt) = pkt {
                    self.send(&pkt);
                    return true;
                }
            }
        }
        false
    }

    /// 0x487100: run a replay command from map player `player` with that player's
    /// current selection.
    pub fn replay_command(&mut self, player: u8, p: &[u8]) {
        let sel = bw::select::selection_units(&self.st.selections[player as usize]).to_vec();
        let st = &mut self.st;
        with_data(self.a, |d| st.execute_command(d, player, player, &sel, p));
    }

    /// 0x486f50: run a command of human `h` (0x51267c = 0x57ee7c[id]) with its selection, as
    /// the slot it controls (0x512678 = 0x57eec0[id], `State::nation_of`).
    pub fn human_command(&mut self, h: u8, p: &[u8]) {
        let sel = self.st.selections.get(h as usize).map_or(Vec::new(), |r| bw::select::selection_units(r).to_vec());
        let nation = self.st.nation_of(h);
        let st = &mut self.st;
        with_data(self.a, |d| st.execute_command(d, nation, h, &sel, p));
    }

}

/// What 0x4e0710 hands the game: the glue's game setup (the slot table 0x57eee0 after the
/// races are dealt and the players placed, the template 0x596865, the colors 0x57f21c).
/// What a finished game leaves for the glue's score screen (0x4b4af0 / 0x4b4a30 read the
/// game's globals after it): the score counters 0x581dfc.. (`Players`), each player's
/// result 0x58d700 (`player_left`: 1 dropped, 2 left / defeated, 3 victory, 5 draw), the
/// slot table as it ended (types, races, names), the colors, the local player and the
/// frame count 0x57f23c.
#[derive(Clone)]
pub struct GameEnd {
    pub players: bw::players::Players,
    pub results: [u8; 12],
    pub types: [u8; 12],
    pub races: [u8; 12],
    pub names: [String; 12],
    /// tunit.pcx row per player (after COLR).
    pub colors: [u8; 8],
    pub local: u8,
    pub frames: u32,
    /// The game's wall-clock time (0x4a2ca0's timer; the loop's clock, a script's virtual one).
    pub elapsed_ms: u32,
    /// 0x58d6c4 at the end: the next mission's briefing and game start with it.
    pub objectives: [u32; 8],
    /// 0x57f246 at the end: the next scenario a trigger named (0x4c50e0), empty for none.
    pub next_scenario: Vec<u8>,
    /// 0x57f1e3 at the end (0x51ca1c in the glue: 0x4dbc00 reads it from a loaded game).
    pub camp_cont: bool,
    /// 0x6d5a68 (= 0x6d121c, set by 0x4ef100): the game started from a saved game.
    pub from_save: bool,
}

pub struct GameSetup {
    /// staredit\\scenario.chk of the map.
    pub chk: Vec<u8>,
    /// The map archive (its sounds), moved to the assets by `prepare_setup`.
    pub mpq: Option<crate::mpq::Mpq>,
    /// A campaign mission's directory in the install (0x59c080 of the mission, 0x57f244
    /// set): its wavs are read from there instead of an archive.
    pub map_dir: Option<String>,
    pub types: [u8; 12],
    pub races: [u8; 12],
    pub names: [String; 12],
    /// 0x57eeea: each slot's force (1..4; 0 none), as 0x45ad90 assigned it.
    pub forces: [u8; 8],
    pub colors: [u8; 8],
    pub template: [u8; 0x20],
    /// The local player's slot (0x512684).
    pub local: u8,
    /// The local human (0x512688): its own slot, or past 8 for a human without one.
    pub local_human: u8,
    /// Ours: the slot each human controls (`State::set_humans`); empty = each slot itself.
    pub humans: Vec<u8>,
    /// Ours: the names of the humans past 8 (index = human - 8).
    pub human_names: Vec<String>,
    /// 0x57f1cb: each force's leader slot (team games; 0xff none).
    pub team_leaders: [u8; 5],
    /// 0x57f1c0: each team seat's race (team games, the lobby's 0x486040 / 0x471d00).
    pub seat_races: [u8; 8],
    /// 0x51ca10: the game seed.
    pub seed: u32,
    /// 0x58d6c4: the mission objectives string per player; nothing clears it between the
    /// briefing's Mission Objectives action (0x427ec0) and the game's menu (0x4c9de0).
    pub objectives: [u32; 8],
    /// A saved game chosen on the load screen (0x4cf950: the file 0x4cf8e0 opened; the glue's
    /// 0x596904 went 4 -> 1): the file bytes. `Scene::from_save` starts the game from it;
    /// `chk`, `mpq` and the player fields are empty then (the save holds the map and players).
    pub save: Option<Vec<u8>>,
    /// 0x51ca1c: a campaign map continues (the game's 0x57f1e3).
    pub camp_cont: bool,
    /// 0x57f244: the campaign mission (0 outside campaigns).
    pub mission: u16,
    /// 0x58f440: Brood War rules (the glue's Original / Expansion choice).
    pub expansion: bool,
    /// 0x57f0b4: a network game (phase 3b: menus do not pause it, speed commands are ignored).
    pub multiplayer: bool,
    /// Ours (bw/enhanced.rs): players may join while the game runs; armies left by every
    /// human go to the AI.
    pub enhanced: bool,
}

thread_local! {
    /// The kind of game (Brood War or not) `from_save` found its save to be.
    static SAVE_EXPANSION: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// 0x4cf5f0 then 0x4cfef0: the saved game `file` read over `st`.
fn load_save(a: &Assets, st: &mut bw::State, file: &[u8]) -> bool {
    let mut i = bw::save::In::new(file);
    with_data(a, |d| match crate::saveload::read_save_head(st, d, &mut i) {
        // 0x596bb4: the header's seed becomes the game's (0x4ef100: 0x51ca14 = 0x51ca10).
        Some(h) => {
            st.rng.seed = h.seed;
            // 0x5967f8 = the header's game info: the template 0x596865 at +0x6d.
            st.template.copy_from_slice(&h.info[0x6d..0x8d]);
            st.load_state(d, &mut i)
        }
        None => false,
    })
}

/// Engine state for a new game on `chk` (map load, players, melee starting units), or
/// for the game replay header `rep` recorded.
fn new_game(a: &Assets, chk: &Chk, rep: Option<&crate::replay::Header>, gs: Option<&GameSetup>, save_seed: Option<u32>) -> io::Result<bw::State> {
    let loading = save_seed.is_some();
    let (w, h) = chk.dims();
    let mut st = bw::State::new((w, h), chk.tileset() as u16, 1700);
    // Ours: every game starts at Fastest (1.16.1 takes the speed setting 0x6cdfd4, or a network
    // game the creator's, game data +0x26). A network game keeps it (command 0x0f cannot
    // change it there, 0x4bf7f0); single player may still change it (+ / -). A replay plays
    // at its own replay speed.
    if rep.is_none() {
        st.game_speed = 6;
    }
    if let Some(g) = gs {
        st.is_expansion = g.expansion;
        st.multiplayer = g.multiplayer;
        st.enhanced = g.enhanced;
    }
    let name = map::TILESETS[chk.tileset()];
    let vf4 = a.files.read(&format!("tileset/{name}.vf4"))?;
    let ts = bw::map::TilesetData { vf4: vf4.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(), cv5: a.files.read(&format!("tileset/{name}.cv5"))? };
    let secs = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |t| t.as_secs() as u32);
    // Debug: SCBW_SEED fixes the seed (reproducible runs).
    st.rng.seed = std::env::var("SCBW_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(secs);
    with_data(a, |d| {
        st.search.init(d);
        st.init_tech_defaults(d);
        st.init_acquisition_ranges(d);
        st.init_psi(&a.bw.psi_grp);
        st.init_thingies(d);
        st.load_terrain(&ts, w as u16, h as u16, &chk.mtxm());
        let melee = rep.is_none() && gs.is_none() && is_melee_map(chk) && std::env::var("SCBW_NOMELEE").is_err();
        st.template = game_template(a, chk, rep, gs);
        if let Some(g) = gs {
            st.trig.objectives = g.objectives;
        }
        let modes = bw::chk_load::ScenarioModes::of_template(&st.template);
        let units = chk.section(b"UNIT").unwrap_or(&[]); // start locations: the last UNIT handler call sets them
        if let Some(h) = rep {
            // 0x4ef100: a replay's game uses the seed in its header (0x6d0f38).
            st.rng.seed = h.start_time;
            // The header's player table is 0x57eee0 as it was when the game started.
            for (p, s) in h.slots.iter().enumerate().take(8) {
                st.player_types[p] = s.kind;
                st.player_races[p] = s.race;
                st.player_names[p] = s.name.clone();
                // 0x57eeea: the slot's force (trigger owners 18..21, 0x4894c0).
                st.player_force[p] = s.team;
                // Melee starting resources go to all eight players, empty slots too (as
                // the real game's memory shows; todo: the routine applying game settings).
                st.players.minerals[p] = 50;
            }
            st.replay = true;
            // 0x4ef100: 0x59bda8 from the header (0x6d11a1).
            st.melee_map_units.copy_from_slice(&h.raw[0x271..0x279]);
            // Header byte 0: 1 = Brood War (0x58f440).
            st.is_expansion = h.engine == 1;
            // 0x512684 / 0x512688 are 0 in a replay whoever the slots hold (probed in the real
            // 1.16.1: tl1347, whose first human is slot 1, still has 0 at every frame; re/probe_local.py).
            st.local_player = 0;
            st.local_human = 0;
        } else if let Some(g) = gs {
            // 0x4ef100 / 0x4eee00 read the slot table 0x57eee0 the glue filled (races dealt by
            // 0x4a9a30, types by 0x4a9d80).
            st.rng.seed = g.seed;
            for p in 0..12 {
                st.player_types[p] = g.types[p];
                st.player_races[p] = g.races[p];
                st.player_names[p] = g.names[p].clone();
            }
            // 0x57eeea: the forces 0x45ad90 gave the slots (trigger owners 18..21, 0x4894c0).
            st.player_force[..8].copy_from_slice(&g.forces);
            if modes.flag_59686d || modes.flag_596871 || modes.flag_596877 {
                // As for a replay: the melee starting resources go to all eight players.
                st.players.minerals[..8].fill(50);
            }
            st.local_player = g.local;
            st.local_human = g.local_human;
            st.set_humans(&g.humans);
            st.human_names = g.human_names.clone();
            st.team_leaders = g.team_leaders;
            st.seat_races = g.seat_races;
        } else if melee {
            // ponytail: local player is slot 0 playing SCBW_RACE (default terran); other
            // start locations get idle computer slots cycling the races (no AI yet).
            let starts: Vec<u8> = units.chunks_exact(36).filter(|r| u16::from_le_bytes([r[8], r[9]]) == 0xd6 && r[16] < 8).map(|r| r[16]).collect();
            let mine = match std::env::var("SCBW_RACE").as_deref() {
                Ok("zerg") => 0,
                Ok("protoss") => 2,
                _ => 1,
            };
            for &p in &starts {
                st.player_types[p as usize] = if p == 0 { 2 } else { 1 };
                st.player_races[p as usize] = if p == 0 { mine } else { p % 3 };
                st.players.minerals[p as usize] = 50;
            }
            st.local_player = 0;
            st.local_human = st.local_player;
        } else {
            let (owners, races) = (chk.owners(), chk.races());
            for p in 0..12 {
                st.player_types[p] = match owners[p] {
                    6 => 2,
                    5 => 1,
                    o => o,
                };
                st.player_races[p] = races[p].min(2);
            }
            // As 0x45ac10 / 0x45ad90 would: FORC's force + 1 for each occupied slot (0x57eeea).
            if let Some(f) = chk.section(b"FORC").filter(|f| f.len() >= 8) {
                for p in 0..8 {
                    st.player_force[p] = if st.player_types[p] != 0 { f[p].wrapping_add(1) } else { 0 };
                }
            }
            st.local_player = owners.iter().position(|&o| o == 6).unwrap_or(0) as u8;
            st.local_human = st.local_player;
        }
        // Debug: SCBW_TEAMS=<game type> (11 Team Melee, 12 Team FFA, 13 Team CTF, 15 Top vs
        // Bottom) plays a team game (0x57f0b4 on): the active slots are dealt over the forces
        // in turn; the glue's 0x485160 (ported, glue_create.rs) sets the leaders 0x57f1cb of a real lobby.
        if rep.is_none() && std::env::var("SCBW_TEAMS").is_ok() && st.template[0x10] != 0 {
            st.multiplayer = true;
            let forces = if st.template[0] == 0x0f { 2 } else { st.template[0x10] };
            let active: Vec<usize> = (0..8).filter(|&p| matches!(st.player_types[p], 1 | 2)).collect();
            let mut seat = 0;
            for f in 1..=forces {
                for &p in active.iter().skip(f as usize - 1).step_by(forces as usize) {
                    st.player_force[p] = f;
                    st.team_leaders[f as usize] = p as u8;
                    st.seat_races[seat.min(7)] = st.player_races[p];
                    seat += 1;
                }
                seat = f as usize * bw::players::team_size(st.template[0x10]) as usize;
            }
        }
        st.local_vision_mask = match rep {
            // Watching a replay shows every player's vision: 0x6d0f18 / 0x57f0b0 are 0xff at its start
            // (0x4de9d0; probed in the real game: 0xff in tl1311 with 4 players) and lose a bit when a
            // player is defeated (0x489fc0).
            Some(_) => 0xff,
            None => 1 << st.local_player,
        };
        st.init_alliances(modes);
        // 0x4eed10 -> 0x49b870: the selection circle colors.
        st.selection_circle_colors(d);
        // 0x4eee00: the AI's player data (0x447680) before the scenario loads.
        st.init_player_ai();
        // 0x4eee00: 0x462a50, the guard AI lists.
        st.init_ai_guards();
        // 0x4eee00: 0x432610, the worker / building / town pools and town lists.
        st.init_ai_towns();
        // 0x4eee00: 0x488f90 (when 0x6d1218 is 0; a new game here) resets the score counters
        // and sets each player's supply caps (per team in a team game).
        let team_lead = [st.team_leaders[1], st.team_leaders[2], st.team_leaders[3], st.team_leaders[4]];
        if !loading {
            st.players.init_gamedata(st.multiplayer, st.template[0x10], &st.seat_races, &team_lead);
        }
        // 0x4eec30: the game-start resets, ending with 0x489b30 (below).
        st.reset_game_start(loading);
        // 0x4eec30 -> 0x489b30: trigger state for a new game (0x489790: who is in it).
        st.init_trigger_players();
        // 0x4ef100: srand(0x51ca10, the game seed) for the CRT rand creep tiles use; then
        // 0x4ee2d0 draws once for the music variant 0x51a3b4 outside campaign missions
        // (0x57f244 = 0), in the process's first game (0x51a3b4 starts at -1); a mission's
        // track comes from 0x5122bc / 0x5122c0 and draws nothing.
        // A saved game's seed is the header's (0x596bb4 -> 0x51ca10).
        if let Some(s) = save_seed {
            st.rng.seed = s;
        }
        st.crt_seed = st.rng.seed;
        st.game_seed = st.rng.seed;
        if gs.map_or(0, |g| g.mission) == 0 {
            crate::audio::next_music_variant(|| st.crt_rand());
        }
        // A saved game (0x6d1218 set): 0x4eee00 skips the scenario (0x4bf520), the start
        // units, 0x4bd3f0, 0x437a70(1) and 0x446350; 0x4ef100 skips 0x4abaf0 (0x6d121c).
        if loading {
            return;
        }
        // 0x4eee00 loads the scenario right after 0x4ef100 seeds the RNG, with it on.
        // Handler order (table 0x5001e8): MTXM, THG2 (its unit doodads draw from the
        // RNG too), UNIT.
        st.rng.enabled = true;
        for doodads in chk.sections(b"THG2") {
            st.chk_doodads(d, doodads, Default::default());
        }
        if !(modes.flag_59686d || modes.flag_596871 || modes.flag_596877) {
            for b in chk.sections(b"MASK") {
                st.chk_mask(b);
            }
            for b in chk.sections(b"PUNI") {
                st.chk_puni(b);
            }
            // Map versions 0x3b / 0x3f list the original-StarCraft UPGR / PTEC before the
            // BW ones (tables 0x5002a0 / 0x500388); the other versions' lists lack them.
            if old_map_lists(&chk) {
                for b in chk.sections(b"UPGR") {
                    st.chk_upgr(b);
                }
                for b in chk.sections(b"PTEC") {
                    st.chk_ptec(b);
                }
            }
            for b in chk.sections(b"PUPx") {
                st.chk_pupx(b);
            }
            for b in chk.sections(b"PTEx") {
                st.chk_ptex(b);
            }
        }
        for units in chk.sections(b"UNIT") {
            st.chk_units(d, units, modes);
        }
        let melee_sections = modes.flag_59686d || modes.flag_596871 || modes.flag_596877;
        if !melee_sections {
            // The rest of the Use Map Settings list (0x5004a8; UNIx / UPGx / TECx went
            // to the dat tables in apply_map_dat).
            for b in chk.sections(b"UPRP") {
                st.chk_uprp(b);
            }
            for m in chk.sections(b"MRGN") {
                st.load_locations(m);
            }
            for t in chk.sections(b"TRIG") {
                st.load_triggers(t);
            }
        }
        st.rng.enabled = false;
        // 0x4bf520: 0x49d8e0 team melee starting units in a team game, else 0x49da40.
        st.rng.enabled = true;
        if st.multiplayer && st.template[0x10] != 0 {
            st.team_start_units(d);
        } else {
            st.melee_start_units(d, st.template[0xc]);
        }
        st.rng.enabled = false;
        // 0x4eee00 tail: 0x437a70(1) AI regions for the map's region count.
        st.init_ai_regions();
        st.init_resource_areas(d);
        // 0x4ef100 -> 0x4abaf0: the game type's computer scripts and own triggers.
        st.start_game_type_ai(d);
        // 0x4abaf0: capture the flag beacons, then CTF.trg.
        if st.template[8] == 4 {
            st.ctf_setup(d);
        }
        if let Some(name) = bw::triggers::game_type_triggers(&st.template) {
            if let Ok(t) = a.files.read(name) {
                st.load_triggers(&t);
            }
        }
    });
    Ok(st)
}

/// 0x596865: the game's template (a replay keeps its game type and sub type; a map
/// played here is Melee, or Use Map Settings when it is not a melee map).
fn game_template(a: &Assets, chk: &Chk, rep: Option<&crate::replay::Header>, gs: Option<&GameSetup>) -> [u8; 0x20] {
    if let Some(g) = gs {
        return g.template;
    }
    let melee = rep.is_none() && is_melee_map(chk) && std::env::var("SCBW_NOMELEE").is_err();
    // Debug: SCBW_TEAMS=<game type> picks a team game's template (sub type 1).
    let team = std::env::var("SCBW_TEAMS").ok().and_then(|s| s.parse().ok()).filter(|_| rep.is_none());
    let (gt, sub) = match rep {
        Some(h) => (h.game_type, h.sub_type),
        None if team.is_some() => (team.unwrap(), 1),
        None if melee => (2, 1),
        None => (10, 1),
    };
    load_template(a, gt, sub)
}

/// Use Map Settings games: UNIx / UPGx / TECx rewrite the dat tables when the scenario
/// loads (0x5004a8 handler list).
pub fn prepare_map(a: &mut Assets, chk: &Chk) {
    apply_map_dat(a, chk, None, None);
}

/// `prepare_map` for a game the glue set up; the map archive goes to the assets.
pub fn prepare_setup(a: &mut Assets, g: &mut GameSetup) {
    apply_map_dat(a, &Chk::parse(&g.chk), None, Some(g));
    a.map_mpq = g.mpq.take();
    a.map_dir = g.map_dir.take();
}

pub fn prepare_replay(a: &mut Assets, r: &crate::replay::Replay) {
    apply_map_dat(a, &Chk::parse(&r.chk), Some(&r.header), None);
}

fn apply_map_dat(a: &mut Assets, chk: &Chk, rep: Option<&crate::replay::Header>, gs: Option<&GameSetup>) {
    a.bw.dat.map_tbl = chk.section(b"STR ").map(|s| s.to_vec());
    let m = bw::chk_load::ScenarioModes::of_template(&game_template(a, chk, rep, gs));
    if m.flag_59686d || m.flag_596871 || m.flag_596877 {
        return;
    }
    if old_map_lists(chk) {
        for b in chk.sections(b"UNIS") {
            bw::chk_load::apply_dat_settings_sc(&mut a.bw.dat, Some(b), None, None);
        }
        for b in chk.sections(b"UPGS") {
            bw::chk_load::apply_dat_settings_sc(&mut a.bw.dat, None, Some(b), None);
        }
        for b in chk.sections(b"TECS") {
            bw::chk_load::apply_dat_settings_sc(&mut a.bw.dat, None, None, Some(b));
        }
    }
    for b in chk.sections(b"UNIx") {
        bw::chk_load::apply_dat_settings(&mut a.bw.dat, Some(b), None, None);
    }
    for b in chk.sections(b"UPGx") {
        bw::chk_load::apply_dat_settings(&mut a.bw.dat, None, Some(b), None);
    }
    for b in chk.sections(b"TECx") {
        bw::chk_load::apply_dat_settings(&mut a.bw.dat, None, None, Some(b));
    }
}

/// 0x4cc060: map versions 0x3b / 0x3f (original StarCraft) pick the chunk lists 0x5002a0 /
/// 0x500388 (UNIS UPGS TECS PUNI UPGR PTEC, then the optional BW ones); the BW version
/// 0xcd's list (0x5004a8) has only the BW chunks.
fn old_map_lists(chk: &Chk) -> bool {
    let v = chk.section(b"VER ").filter(|s| s.len() >= 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]));
    matches!(v, 0x3b | 0x3f)
}

/// 0x4aaea0: the template (Templates\\*.got, listed in templates.lst) of a game type
/// and sub type; game type 0xff when there is none.
pub fn load_template(a: &Assets, game_type: u16, sub_type: u16) -> [u8; 0x20] {
    let mut t = [0u8; 0x20];
    t[0] = 0xff;
    let Ok(list) = a.files.read("Templates\\templates.lst") else { return t };
    for name in String::from_utf8_lossy(&list).lines() {
        let name = name.trim().trim_matches('"');
        let Ok(f) = a.files.read(&format!("Templates\\{name}")) else { continue };
        if f.len() < 0x61 || f[0] != 3 {
            continue;
        }
        let g = &f[0x41..0x61];
        if u16::from_le_bytes([g[0], g[1]]) == game_type && u16::from_le_bytes([g[2], g[3]]) == sub_type {
            t.copy_from_slice(g);
            return t;
        }
    }
    t
}

/// 0x42d4c0: draw-order key: elevation, then y (elevation < 5 only), sprite flag 0x10,
/// then the sprite's pool index (+0x10).
fn sprite_draw_key(sp: &bw::sprite::Sprite, index: u32) -> u32 {
    let e = sp.elevation as u32;
    let y = if e < 5 { sp.y as i32 as u32 } else { 0 };
    ((((e << 13) | y) << 5 | (sp.flags & 0x10) as u32) << 9) | (index & 0xffff)
}

/// 0x42d400: sift the last entry of the 1-based max-heap `h` up.
fn heap_sift_up(h: &mut [(u32, u32)]) {
    let e = h[h.len() - 1];
    let mut i = h.len() - 1;
    while i > 1 {
        let p = i >> 1;
        if e.0 <= h[p].0 {
            break;
        }
        h[i] = h[p];
        i = p;
    }
    h[i] = e;
}

/// The draw order 0x498d40 gets from the sprite heap: entries pushed in row-list order
/// (0x42d4c0 / 0x42d400, max-heap), popped largest first (0x42d460 / 0x42d370) into
/// 0x6c2318 and drawn from the last popped back to the first.
/// 0x42d460: pop the sprite heap, largest first (inline here).
/// 0x42d370: the sift down after a pop (inline here).
fn heap_draw_order(entries: Vec<(u32, u32)>) -> Vec<u32> {
    // 1-based heap as at 0x6c4a30.
    let mut h: Vec<(u32, u32)> = vec![(0, 0)];
    for e in entries {
        h.push(e);
        heap_sift_up(&mut h);
    }
    let mut popped = Vec::with_capacity(h.len());
    let mut n = h.len() - 1;
    while n != 0 {
        popped.push(h[1].1);
        let moved = h[n];
        n -= 1;
        let half = n >> 1;
        let mut i = 1;
        if half != 0 {
            loop {
                let mut c = i * 2;
                if c < n && h[c].0 < h[c + 1].0 {
                    c += 1;
                }
                if h[c].0 <= moved.0 {
                    break;
                }
                h[i] = h[c];
                i = c;
                if c > half {
                    break;
                }
            }
        }
        h[i] = moved;
    }
    popped.reverse();
    popped
}

pub const SCREEN_W: i32 = 640;
pub const SCREEN_H: i32 = 480;
const MINIMAP: (i32, i32, i32) = (6, 348, 128); // x, y, size
/// A grp frame blitted without its offsets (0x40abbe) at (x, y), at most cw x ch,
/// through `colors`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn blit_frame(g: &crate::grp::Grp, frame: usize, x: i32, y: i32, cw: i32, ch: i32, colors: Option<&[u8; 256]>, out: &mut [u8], w: i32, h: i32) {
    let Some(f) = g.frame(frame) else { return };
    let mut tmp = vec![0u8; (g.w * g.h) as usize];
    g.draw(frame, false, -f.x, -f.y, &mut tmp, g.w, g.h, Blend::Normal);
    for yy in 0..f.h.min(ch) {
        for xx in 0..f.w.min(cw) {
            let c = tmp[(yy * g.w + xx) as usize];
            if c != 0 && (0..w).contains(&(x + xx)) && (0..h).contains(&(y + yy)) {
                out[((y + yy) * w + x + xx) as usize] = colors.map_or(c, |t| t[c as usize]);
            }
        }
    }
}

/// statdata.cpp's icon buttons: 0x456d30 (the race's cmdbtns.grp frame `gr`, centered,
/// clipped to the control) and 0x456c30 (the icon centered, through ticon.pcx `row`);
/// 0x4574e0 (info buttons) draws the icon first, 0x457480 the frame first.
/// 0x456c30: the icon centered through ticon.pcx (inline here).
#[allow(clippy::too_many_arguments)]
fn stat_button(ui: &crate::ui::Ui, gr: u16, icons: &crate::grp::Grp, icon: u16, row: usize, icon_first: bool, r: (i32, i32, i32, i32), out: &mut [u8]) {
    let (w, h) = (SCREEN_W, SCREEN_H);
    let (l, t, rr, b) = r;
    let (cw, ch) = (rr - l + 1, b - t + 1);
    // 0x456c30: the remap 0x50cdc1's first 16 colors take ticon row `row` (0x68c150); the
    // others draw as they are.
    let colors: [u8; 256] = std::array::from_fn(|i| if i < 16 { ui.ticon.get(row * 16 + i).copied().unwrap_or(i as u8) } else { i as u8 });
    let draw_icon = |out: &mut [u8]| {
        if let Some(f) = icons.frame(icon as usize) {
            blit_frame(icons, icon as usize, l + (cw - f.w) / 2, t + (ch - f.h) / 2, f.w, f.h, Some(&colors), out, w, h);
        }
    };
    let draw_bg = |out: &mut [u8]| {
        if let Some(f) = ui.cmdbtns.frame(gr as usize) {
            let (fw, fh) = (f.w.min(cw), f.h.min(ch));
            blit_frame(&ui.cmdbtns, gr as usize, l + (cw - fw) / 2, t + (ch - fh) / 2, fw, fh, None, out, w, h);
        }
    };
    if icon_first {
        draw_icon(out);
        draw_bg(out);
    } else {
        draw_bg(out);
        draw_icon(out);
    }
}

/// Screen rect of command card position `pos` (1..=9): statbtn.bin's buttons 1..9.
pub fn card_rect(ui: &crate::ui::Ui, pos: u16) -> (i32, i32, i32, i32) {
    ui.statbtn.screen_rect(pos as i16).unwrap_or((0, 0, -1, -1))
}

/// The button click (0x4bbcf0 plays the buffer 0x6d1268 loaded by 0x4bcb20 from
/// sound\Misc\Button.wav, read from the running game); sfxdata.dat entry 15 is that file.
const BUTTON_CLICK_SFX: u16 = 15;

/// 0x458900: a command button: the race's cmdbtns.grp frame (1 pressed, else 0; not
/// while watching a replay), then the icon centered, through the ticon.pcx row for
/// its state (1 disabled, 2 pressed or the highlighted icon 0x68c1bc, else 0).
/// Frames are blitted without their offsets (0x40abbe).
#[allow(clippy::too_many_arguments)]
fn draw_cmd_button(ui: &crate::ui::Ui, replay: bool, icon: u16, disabled: bool, pressed: bool, lit: bool, r: (i32, i32, i32, i32), out: &mut [u8], w: i32, h: i32) {
    let (l, t, rr, b) = r;
    let (cw, ch) = (rr - l + 1, b - t + 1);
    let p = pressed as i32;
    if let Some(f) = ui.cmdbtns.frame(p as usize).filter(|_| !replay) {
        let mut tmp = vec![0u8; (ui.cmdbtns.w * ui.cmdbtns.h) as usize];
        ui.cmdbtns.draw(p as usize, false, -f.x, -f.y, &mut tmp, ui.cmdbtns.w, ui.cmdbtns.h, Blend::Normal);
        for y in 0..f.h.min(ch) {
            for x in 0..f.w.min(cw) {
                let c = tmp[(y * ui.cmdbtns.w + x) as usize];
                if c != 0 && (0..w).contains(&(l + x)) && (0..h).contains(&(t + y)) {
                    out[((t + y) * w + l + x) as usize] = c;
                }
            }
        }
    }
    let state = if disabled { 1 } else if pressed || lit { 2 } else { 0 };
    let Some(f) = ui.cmdicons.frame(icon as usize) else { return };
    let (dx, dy) = match (replay, icon) {
        (true, 0x182 | 0x183) => (-2, 3),
        (true, 0x184) => (-4, 3),
        (true, 0x185) => (-3, 3),
        _ => (0, 0),
    };
    let x = (cw - f.w) / 2 + l + dx + p;
    let y = (ch - f.h) / 2 + t + dy + p;
    ui.draw_cmd_icon(icon as usize, state, x - f.x, y - f.y, out, w, h);
}

/// Full frame: map view + console + minimap + resource bar, as 0xRRGGBB.
pub fn compose(scene: &Scene, ui: Option<&crate::ui::Ui>, vx: i32, vy: i32, idx: &mut [u8], out: &mut [u32]) {
    compose_with_cursor(scene, ui, vx, vy, None, None, idx, out)
}

/// Minimap geometry: (origin x, origin y, map pixels per minimap pixel). 0x4a4400
/// centers a smaller image in the 128x128 control.
pub fn minimap_geom(scene: &Scene) -> (i32, i32, i32) {
    let (mx, my, ms) = MINIMAP;
    let m = &scene.minimap;
    (mx + (ms - m.w as i32) / 2, my + (ms - m.h as i32) / 2, m.tile_px as i32)
}

/// 0x4a3ee0 (after the minimap image, 0x41d260) with 0x4a37a0: the screen's box at its
/// tile (0x59cc70 / 0x59c19c, kept equal to 0x57f1d0 / 0x57f1d2 by 0x4a4a70), 20 x 13 tiles
/// ((n << 0x59c1b0) / 0x59cc68 pixels; 0x59c184 is 0), in color 0x6ceb20. Its height is
/// cut at the image's bottom; the top row is drawn whole, then the sides (0x41d7d0) and
/// the bottom row at the cut height.
fn minimap_view_box(mm: &crate::bw::minimap::Minimap, ox: i32, oy: i32, (tx, ty): (i32, i32), out: &mut [u8], w: i32, h: i32) {
    let (s, d) = (mm.shift, mm.scale.max(1) as i32);
    let px = |n: i32| (n << s) / d;
    let (bw, bh) = (px(0x14), px(0xd));
    let (x, y) = (ox + px(tx), oy + px(ty));
    let limit = oy + mm.h as i32;
    let ch = if y + bh > limit { limit - y } else { bh };
    let col = mm.colors[0];
    let mut put = |x: i32, y: i32| {
        if (0..w).contains(&x) && (0..h).contains(&y) {
            out[(y * w + x) as usize] = col;
        }
    };
    for i in 0..bw {
        put(x + i, y);
    }
    for j in 0..ch {
        put(x, y + j);
        put(x + bw - 1, y + j);
    }
    for i in 0..bw {
        put(x + i, y + ch - 1);
    }
}

/// 0x4a3570 (the minimap dialog's draw, after its controls): an image narrower or shorter
/// than the 128-pixel control gets lines just outside it, in interface colors 2
/// (0x6ceb22: right / top) and 5 (0x6ceb25: left / bottom); lines across both axes when
/// both are short or while 0x5993ac is 1. Vertical lines are 0x41d7d0, horizontal 0x41d810.
fn minimap_border(mm: &crate::bw::minimap::Minimap, ox: i32, oy: i32, out: &mut [u8], w: i32, h: i32) {
    let (iw, ih) = (mm.w as i32, mm.h as i32);
    let (c2, c5) = (mm.colors[2], mm.colors[5]);
    let mut put = |x: i32, y: i32, col: u8| {
        if (0..w).contains(&x) && (0..h).contains(&y) {
            out[(y * w + x) as usize] = col;
        }
    };
    let (narrow, short) = (iw < 0x80, ih < 0x80);
    if mm.all_units != 1 && narrow && !short {
        (0..ih).for_each(|j| put(ox + iw, oy + j, c2));
        (0..ih).for_each(|j| put(ox - 1, oy + j, c5));
    } else if mm.all_units != 1 && !narrow {
        if !short {
            return;
        }
        (0..iw).for_each(|i| put(ox + i, oy - 1, c2));
        (0..iw).for_each(|i| put(ox + i, oy + ih, c5));
    } else {
        (0..ih + 2).for_each(|j| put(ox + iw, oy - 1 + j, c2));
        (0..iw + 2).for_each(|i| put(ox - 1 + i, oy - 1, c2));
        (0..ih + 2).for_each(|j| put(ox - 1, oy - 1 + j, c5));
        (0..iw + 2).for_each(|i| put(ox - 1 + i, oy + ih, c5));
    }
}

fn rect(out: &mut [u8], w: i32, h: i32, (x0, y0, x1, y1): (i32, i32, i32, i32), col: u8) {
    for x in x0.min(x1)..=x0.max(x1) {
        for y in [y0, y1] {
            if (0..w).contains(&x) && (0..h).contains(&y) {
                out[(y * w + x) as usize] = col;
            }
        }
    }
    for y in y0.min(y1)..=y0.max(y1) {
        for x in [x0, x1] {
            if (0..w).contains(&x) && (0..h).contains(&y) {
                out[(y * w + x) as usize] = col;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn compose_with_cursor(
    scene: &Scene,
    ui: Option<&crate::ui::Ui>,
    vx: i32,
    vy: i32,
    cursor: Option<(usize, usize, i32, i32)>,
    menu: Option<&crate::menu::Menu>,
    idx: &mut [u8],
    out: &mut [u32],
) {
    let (w, h) = (SCREEN_W, SCREEN_H);
    scene.draw(vx, vy, w, h, idx);
    // The pause command's grey (0x41e930), then the options' gamma (0x41e870), which
    // every palette shown goes through.
    let pal = shown_palette(scene);
    if let Some(ui) = ui {
        draw_hud(scene, ui, vx, vy, cursor, menu, idx);
    }
    palettize(idx, &pal, out);
}

/// `idx` in the palette `pal` as 0RGB into `out`. DOS (wasi): the 8-bit frame goes to the
/// window as it is instead (a 256-color screen mode), and `out` is left alone.
pub fn palettize(idx: &[u8], pal: &[[u8; 3]; 256], out: &mut [u32]) {
    #[cfg(target_os = "wasi")]
    {
        let _ = out;
        minifb::set_indexed_frame(idx, pal);
    }
    #[cfg(not(target_os = "wasi"))]
    for (o, &i) in out.iter_mut().zip(idx.iter()) {
        let [r, g, b] = pal[i as usize];
        *o = (r as u32) << 16 | (g as u32) << 8 | b as u32;
    }
}

/// The interface over the map view, in the game palette.
/// 0x4a4c40: the terrain button's tooltip, stat_txt 0x32a shown / 0x329 hidden (inline here).
fn draw_hud(scene: &Scene, ui: &crate::ui::Ui, vx: i32, vy: i32, cursor: Option<(usize, usize, i32, i32)>, menu: Option<&crate::menu::Menu>, out: &mut [u8]) {
    let (w, h) = (SCREEN_W, SCREEN_H);
    ui.skin.colors.set(scene.minimap.colors);
    if let (Some((_, kind)), Some((_, _, cx, cy))) = (scene.placing, cursor) {
        // Placement boxes are screen layers 3 / 4 (0x48d7f0), drawn into the game screen
        // under the console dialog. 0x48ddc0: the boxes at the tile under the cursor (0x48d660); an addon's parent
        // building (the active unit's type, slot 0) sits the addon offset (0x662538) back.
        if let Some((_, pos)) = Scene::placement_cursor((cx, cy), (vx, vy)) {
            placebox(scene, 1, kind, pos, out, w, h);
            let u = scene.client_selection().active;
            let dat = scene.a.dat();
            if dat.units.flags[kind as usize] & 2 != 0 && u != NIL {
                let v = dat.units.addon_position[kind as usize];
                placebox(scene, 0, scene.st.units[u as usize].unit_type, (pos.0 - v as u16 as i16 as i32, pos.1 - (v >> 16) as u16 as i16 as i32), out, w, h);
            }
        }
    }
    // 0x470040: the selection box, drawn by the game screen (0x4bd580), so the console
    // dialog covers it.
    if let Some(b) = scene.drag_box {
        rect(out, w, h, b, scene.minimap.colors[0x12]);
    }
    crate::ui::blit(&ui.console, 0, h - ui.console.h as i32, out, w, h);
    let (ox, oy, _) = minimap_geom(scene);
    let mm = &scene.minimap;
    for y in 0..mm.h as i32 {
        for x in 0..mm.w as i32 {
            out[((oy + y) * w + ox + x) as usize] = mm.pixels[(y * mm.w as i32 + x) as usize];
        }
    }
    minimap_view_box(mm, ox, oy, (mm.box_tile.0 as i32, mm.box_tile.1 as i32), out, w, h);
    minimap_border(mm, ox, oy, out, w, h);
    draw_resources(scene, ui, out);
    crate::leaderboard::draw(scene, ui, out);
    if let Some((l, t, r, b)) = ui.statport.screen_rect(1) {
        // 0x45e650: the video, then conover.pcx over it (index 0 clear).
        scene.portrait.borrow_mut().draw(scene.palette(), l, t, r - l + 1, b - t + 1, out, w, h);
        if let Some(ps) = ui.portraits.as_ref() {
            scene.portrait.borrow_mut().draw_static_overlay(ps, [l as i16, t as i16, r as i16, b as i16], &scene.minimap.colors[..16], out, w);
        }
        if let Some(c) = &ui.conover {
            crate::ui::blit(c, l, t, out, w, h);
        }
    }
    if scene.st.replay {
        draw_replay_panel(scene, ui, out, w, h);
    }
    // rez\stat_f10.bin: the MENU button (0x4f5300); rez\minimap.bin's buttons.
    if std::env::var("SCBW_EXP_F10_CLIP").is_ok() {
        let saved: Vec<u8> = out[(388 * w) as usize..(389 * w) as usize].to_vec();
        ui.skin.draw(&ui.stat_f10, &mut crate::dlg::Surf { px: out, w, h });
        out[(388 * w) as usize..(389 * w) as usize].copy_from_slice(&saved);
    } else {
        ui.skin.draw(&ui.stat_f10, &mut crate::dlg::Surf { px: out, w, h });
    }
    ui.skin.draw(&ui.minimap, &mut crate::dlg::Surf { px: out, w, h });
    // Building panels of statdata.cpp (training queue, research, upgrade).
    if let Some((_, ctls)) = scene.status_panel(ui) {
        let sd = &ui.statdata;
        for (id, show) in &ctls {
            let Some((l, t, r, b)) = sd.screen_rect(*id) else { continue };
            let (cw, ch) = (r - l + 1, b - t + 1);
            match show {
                crate::statdata::Show::Text(s) => {
                    let Some(c) = sd.get(*id) else { continue };
                    let mut c = c.clone();
                    c.text = s.as_bytes().to_vec();
                    ui.skin.draw_ctl(&c, (l, t, r, b), &mut crate::dlg::Surf { px: out, w, h });
                }
                crate::statdata::Show::Wireframe => {
                    let [u] = scene.st.selected[..] else { continue };
                    // 0x4568f0: the frame is the shown type's (0 past the grp's frames).
                    let wt = crate::ui::wire_type(&scene.st, u) as usize;
                    let frame = if wt < ui.wireframe.frame_count() { wt } else { 0 };
                    let colors = with_data(scene.a, |d| crate::ui::wireframe_colors(&scene.st, d, u, &ui.twire));
                    // 0x4568f0: the frame is drawn without its x/y offsets, centered in the
                    // control ((size difference) / 2, truncated toward zero).
                    let (fw, fh) = ui.wireframe.frame_size(frame);
                    let (fw, fh) = (fw & 0xff, fh);
                    let off = ui.wireframe.frame(frame).map_or((0, 0), |f| (f.x, f.y));
                    ui.wireframe.draw(frame, false, l + (cw - fw) / 2 - off.0, t + (ch - fh) / 2 - off.1, out, w, h, Blend::Colors(&colors));
                }
                crate::statdata::Show::Cargo { bg, unit } => {
                    // 0x456d30: the next frame while pressed (0x40000000).
                    let bg = crate::statdata::button_frame(*bg, if scene.stat_held == Some(*id) { 0x4000_0000 } else { 0 });
                    ui.cmdbtns.draw(bg as usize, false, l, t, out, w, h, Blend::Normal);
                    let wt = crate::ui::wire_type(&scene.st, *unit) as usize;
                    let frame = if wt < ui.tranwire.frame_count() { wt } else { 0 };
                    let colors = with_data(scene.a, |d| crate::ui::wireframe_colors(&scene.st, d, *unit, &ui.twire));
                    // 0x4570a0: centered in the control without the frame's own offsets
                    // ((size difference) / 2, truncated toward zero), as 0x4568f0.
                    let (fw, fh) = ui.tranwire.frame_size(frame);
                    let off = ui.tranwire.frame(frame).map_or((0, 0), |f| (f.x, f.y));
                    ui.tranwire.draw(frame, false, l + (cw - (fw & 0xff)) / 2 - off.0, t + (ch - fh) / 2 - off.1, out, w, h, Blend::Colors(&colors));
                }
                crate::statdata::Show::GroupWire(u) => {
                    // 0x456f50: the button frame (0x1f hallucination, 0x13 hero, 0x19
                    // parasited, else 0xd; 0x456d30), then the unit's grpwire.grp frame
                    // (its type, 0x425960) centered, in its wireframe colors.
                    let un = &scene.st.units[*u as usize];
                    let flags = scene.a.dat().units.flags[un.unit_type as usize];
                    let gr = if un.status & 0x4000_0000 != 0 {
                        0x1f
                    } else if flags & 0x40 != 0 {
                        0x13
                    } else if un.parasite_flags != 0 {
                        0x19
                    } else {
                        0xd
                    };
                    let gr = crate::statdata::button_frame(gr, if scene.stat_held == Some(*id) { 0x4000_0000 } else { 0 }) as usize;
                    if let Some(f) = ui.cmdbtns.frame(gr) {
                        let (fw, fh) = (f.w.min(cw), f.h.min(ch));
                        blit_frame(&ui.cmdbtns, gr, l + (cw - fw) / 2, t + (ch - fh) / 2, fw, fh, None, out, w, h);
                    }
                    let frame = un.unit_type as usize;
                    let frame = if frame < ui.grpwire.frame_count() { frame } else { 0 };
                    let colors = with_data(scene.a, |d| crate::ui::wireframe_colors(&scene.st, d, *u, &ui.twire));
                    if let Some(f) = ui.grpwire.frame(frame) {
                        blit_frame(&ui.grpwire, frame, l + (cw - f.w) / 2, t + (ch - f.h) / 2, f.w, f.h, Some(&colors), out, w, h);
                    }
                }
                crate::statdata::Show::Info { icon, level, .. } => {
                    // 0x425600: graphic 0xc, disabled (ticon row 4); drawn by 0x4574e0.
                    stat_button(ui, 0xc, &ui.cmdicons, *icon, 4, true, (l, t, r, b), out);
                    let o = crate::ui::TextOpts { flags: 0x44, clip: (l, t, r, b), ..crate::ui::TextOpts::new() };
                    ui.skin.fonts[0].draw_text(&format!("{level} "), l, t, 2, &o, crate::ui::TextDst { rows: &ui.text_colors, out, w, h });
                }
                crate::statdata::Show::Progress(v) => {
                    // 0x456b40: the empty bar, then the full one clipped to the percentage
                    // (0x41d260: opaque copies).
                    let _ = ch;
                    crate::ui::blit_opaque_w(&ui.pbar_empty, l, t, cw, out, w, h);
                    crate::ui::blit_opaque_w(&ui.pbar_full, l, t, cw * *v as i32 / 100, out, w, h);
                }
                crate::statdata::Show::Slot { bg, icon, cmdicon, num } => {
                    // 0x456c30: ticon row 3 for an enabled slot, 4 for a disabled one (all
                    // five are type 2); 0x4268d0 enables queued slots (0x418e00) and
                    // disables empty ones (0x418640). 0x4268d0 gives a queued unit its number
                    // ("1 " for the first slot, else "\x03N\x01 "), drawn as for 0x4574e0.
                    let g = if *cmdicon { &ui.cmdicons } else { &ui.cmdbtns };
                    let bg = crate::statdata::button_frame(*bg, if scene.stat_held == Some(*id) { 0x4000_0000 } else { 0 });
                    stat_button(ui, bg, g, *icon, if *num != 0 { 3 } else { 4 }, false, (l, t, r, b), out);
                    if *num != 0 {
                        let s = if *num == 1 { "1 ".to_string() } else { format!("\x03{num}\x01 ") };
                        let o = crate::ui::TextOpts { flags: 0x44, clip: (l, t, r, b), ..crate::ui::TextOpts::new() };
                        ui.skin.fonts[0].draw_text(&s, l, t, 2, &o, crate::ui::TextDst { rows: &ui.text_colors, out, w, h });
                    }
                }
                crate::statdata::Show::Button { bg, icon, cmdicon } => {
                    // 0x457480: an enabled button (ticon row 3), frame 0x456d30.
                    let g = if *cmdicon { &ui.cmdicons } else { &ui.cmdbtns };
                    let bg = crate::statdata::button_frame(*bg, if scene.stat_held == Some(*id) { 0x4000_0000 } else { 0 });
                    let bg = if (bg as usize) < ui.cmdbtns.frame_count() { bg } else { 0 };
                    stat_button(ui, bg, g, *icon, 3, false, (l, t, r, b), out);
                }
            }
        }
    }
    // 0x457ce0: the tooltip of the status panel control under the cursor (0x4576a0 for
    // info buttons, the rest via statdata::tooltip: queue slots, cancel, passengers).
    // 0x457e40 / 0x457fe0: no control counts as under the cursor while paused (0x6509c4).
    let stat_hover = cursor.filter(|_| !scene.st.trig.paused);
    if let (Some((panel, ctls)), Some((_, _, cx, cy))) = (scene.status_panel(ui), stat_hover) {
        for (id, show) in &ctls {
            let Some((l, t, r, b)) = ui.statdata.screen_rect(*id) else { continue };
            if !(l..=r).contains(&cx) || !(t..=b).contains(&cy) {
                continue;
            }
            let tip = match show {
                crate::statdata::Show::Info { tip, .. } => Some(tip.clone()),
                _ => with_data(scene.a, |d| crate::statdata::tooltip(&scene.st, d, &ui.stat_txt, panel, *id, show)),
            };
            if let Some(tip) = tip {
                tooltip(ui, &tip, r, t, out, w, h);
            }
        }
    }
    scene.msgs.draw(&ui.font, crate::ui::TextDst { rows: &ui.text_colors, out, w, h });
    scene.chat.draw(&ui.skin, scene.clock_ms, scene.st.replay, &scene.st, &ui.network, out, w, h);
    // 0x4f31d0: the prompt of targeting (0x48caf0: network.tbl 0x3e, "Select Target") /
    // placement (0x48e730: 0x3f, "Select Location"), hidden when they end (0x48ca10 / 0x48e310).
    if let Some(t) = [(scene.targeting.is_some(), 0x3e), (scene.placing.is_some(), 0x3f)].iter().find(|p| p.0).and_then(|p| ui.network.get(p.1)) {
        scene.chat.draw_prompt(&ui.skin, t.split('\0').next().unwrap_or("").as_bytes(), scene.st.replay, out, w, h);
    }
    let lit = scene.card_highlight();
    for (i, slot) in scene.card().iter().enumerate() {
        if let Some((b, enabled)) = slot {
            draw_cmd_button(ui, scene.st.replay, b.icon, !*enabled, scene.card_held == Some(i), lit == Some(b.icon), card_rect(ui, i as u16 + 1), out, w, h);
        }
    }
    // 0x4f50f0 / 0x4f5070: while paused (0x6509c4) outside multiplayer (0x57f0b4) the hover
    // tooltips are hidden.
    let hover = cursor.filter(|_| !scene.st.trig.paused || scene.st.multiplayer);
    // 0x4593a0: the hovered button's tooltip (0x459860: none while paused, multiplayer too).
    if let Some((_, _, cx, cy)) = stat_hover {
        for (i, slot) in scene.card().iter().enumerate() {
            let Some((b, enabled)) = slot else { continue };
            let (bx, by, br, bb) = card_rect(ui, i as u16 + 1);
            if (bx..=br).contains(&cx) && (by..=bb).contains(&cy) {
                draw_tooltip(scene, ui, b, *enabled, bx, by, out, w, h);
            }
        }
    }
    // 0x4a4c40: the terrain button's tooltip (stat_txt 0x32a shown, 0x329 hidden).
    if let (Some((_, _, cx, cy)), Some((l, t, r, b))) = (hover, ui.minimap.get(2).filter(|c| c.flags & crate::dlg::flag::VISIBLE != 0).and(ui.minimap.screen_rect(2))) {
        if (l..=r).contains(&cx) && (t..=b).contains(&cy) {
            let i = if scene.minimap.hide_terrain { 0x329 } else { 0x32a };
            let s = ui.stat_txt.get(i).map_or("", |s| s.split('\0').next().unwrap_or(""));
            tooltip(ui, s, r, t, out, w, h);
        }
    }
    // 0x4a5110: control 4's tooltip (replay vision: stat_txt entry 0x604 in a replay, else 0x32c;
    // 0-based strings 0x603 / 0x32b) and
    // control 3's (entry 0x32d; diplomacy, hidden in single player).
    for (id, i) in [(4, if scene.st.replay { 0x603 } else { 0x32b }), (3, 0x32c)] {
        if let (Some((_, _, cx, cy)), Some((l, t, r, b))) = (hover, ui.minimap.get(id).filter(|c| c.flags & crate::dlg::flag::VISIBLE != 0).and(ui.minimap.screen_rect(id))) {
            if (l..=r).contains(&cx) && (t..=b).contains(&cy) {
                let s = ui.stat_txt.get(i).map_or("", |s| s.split('\0').next().unwrap_or(""));
                tooltip(ui, s, r, t, out, w, h);
            }
        }
    }
    // 0x4f4f70: the MENU button's tooltip (stat_txt 0x32d) right of it.
    if let (Some((_, _, cx, cy)), Some((l, t, r, b))) = (hover, ui.stat_f10.screen_rect(1)) {
        if (l..=r).contains(&cx) && (t..=b).contains(&cy) {
            let s = ui.stat_txt.get(0x32d).map_or("", |s| s.split('\0').next().unwrap_or(""));
            tooltip(ui, s, r, t, out, w, h);
        }
    }
    if let Some(m) = menu {
        m.draw(&ui.skin, &mut crate::dlg::Surf { px: out, w, h });
    }
    if let Some((kind, counter, cx, cy)) = cursor {
        ui.draw_cursor(kind, counter, cx, cy, out, w, h);
    }
}

/// 0x4593a0 / 0x459150 / 0x459030: a command button's tooltip: its stat_txt string
/// (after the hotkey and kind bytes) and, for enabled buttons, the cost slots
/// 0x458800 (minerals, gas, energy protoss / terran / zerg, supply protoss / terran /
/// zerg), chosen by the string's kind byte (jump table 0x459688): 1 a unit's minerals,
/// gas and supply (0x4594ac), 2 an upgrade level's minerals and gas plus the next level
/// (0x459544), 3 a spell's energy only (0x4595b6), 4 a research's minerals and gas
/// (0x45960b), 5 a unit's minerals and gas without supply (0x45952b), else nothing.
#[allow(clippy::too_many_arguments)]
fn draw_tooltip(scene: &Scene, ui: &crate::ui::Ui, b: &bw::buttons::Button, enabled: bool, bx: i32, by: i32, out: &mut [u8], w: i32, h: i32) {
    let stat = |id: u16| (id as usize).checked_sub(1).and_then(|i| ui.stat_txt.get(i)).map(|s| s.split('\0').next().unwrap_or(""));
    let Some((kind, btext)) = crate::dat::tbl_button(&ui.stat_raw, b.enabled_str) else { return };
    let me = scene.local_player();
    let dat = scene.a.dat();
    let v = b.act_var as usize;
    if !enabled {
        // The disabled string whole; an upgrade's is per level (0x4ce7a0).
        let lvl = if kind == 2 && v < dat.upgrades.icon.len() { scene.st.players.upgrade_level(me, v) as u16 } else { 0 };
        if b.disabled_str == 0 {
            return;
        }
        let Some(t) = stat(b.disabled_str + lvl) else { return };
        tooltip_with_costs(ui, t, &[0; 8], scene.local_race() as i32, bx, by, out, w, h);
        return;
    }
    let mut text = btext;
    let mut slots = [0i32; 8];
    match kind {
        // 0x4594ac: supply per race flag (0x6637a0: 4 protoss, 2 terran, 1 zerg) of
        // 0x663ce8, doubled for two-unit eggs (0x664080 & 0x400), halved.
        1 if v < dat.units.mineral_cost.len() => {
            let g = dat.units.staredit_group_flags[v];
            let n = if dat.units.flags[v] & 0x400 != 0 { 2 } else { 1 };
            let sup = dat.units.supply_required[v] as i32 * n / 2;
            slots[0] = dat.units.mineral_cost[v] as i32;
            slots[1] = dat.units.gas_cost[v] as i32;
            for (k, bit) in [(5, 4), (6, 2), (7, 1)] {
                if g & bit != 0 {
                    slots[k] = sup;
                }
            }
        }
        2 if v < dat.upgrades.icon.len() => {
            let (m, g, _) = with_data(scene.a, |d| scene.st.upgrade_cost(d, me, v as u8));
            slots[0] = m;
            slots[1] = g;
            if dat.upgrades.max_level[v] > 1 {
                let lvl = scene.st.players.upgrade_level(me, v) as i32 + 1;
                text = format!("{text}\n{} {lvl}", ui.stat_txt.get(0x31a).map_or("", |s| s.split('\0').next().unwrap_or("")));
            }
        }
        // 0x4595b6: 0x656380 in the slot of the panel unit's race (0x47b150).
        3 if v < dat.techdata.icon.len() => {
            // The active unit 0x597248 (the highest ranked), not the first selected.
            let act = scene.client_selection().active;
            let caster = (act != NIL).then(|| dat.units.staredit_group_flags[scene.st.units[act as usize].unit_type as usize]);
            let k = match caster {
                Some(g) if g & 1 != 0 => Some(4),
                Some(g) if g & 4 != 0 => Some(2),
                Some(g) if g & 2 != 0 => Some(3),
                _ => None,
            };
            if let Some(k) = k {
                slots[k] = dat.techdata.energy_cost[v] as i32;
            }
        }
        4 if v < dat.techdata.icon.len() => {
            slots[0] = dat.techdata.mineral_cost[v] as i32;
            slots[1] = dat.techdata.gas_cost[v] as i32;
        }
        5 if v < dat.units.mineral_cost.len() => {
            slots[0] = dat.units.mineral_cost[v] as i32;
            slots[1] = dat.units.gas_cost[v] as i32;
        }
        _ => {}
    }
    tooltip_with_costs(ui, &text, &slots, scene.local_race() as i32, bx, by, out, w, h);
}

/// 0x459030: tooltip text over interface color 0xf from (2, 0), then the cost line
/// (0x458ef0: each slot's icon at the text's bottom and its number after it, in
/// the color the text left), framed in color 0x10 at the buffer's origin (0x4e1c70)
/// and put above the hovered button at (bx, by) (0x458850).
#[allow(clippy::too_many_arguments)]
fn tooltip_with_costs(ui: &crate::ui::Ui, text: &str, slots: &[i32; 8], race: i32, bx: i32, by: i32, out: &mut [u8], w: i32, h: i32) {
    const ICONS: [i32; 8] = [0, 1, 9, 8, 7, 6, 5, 4];
    let colors = ui.skin.colors.get();
    let mut buf = vec![colors[0xf]; (w * h) as usize];
    let o = crate::ui::TextOpts { flags: 0x11, line_gap: 0, clip: (2, 0, w - 1, h - 1), ..crate::ui::TextOpts::new() };
    let font = &ui.skin.fonts[0];
    let mut col = crate::ui::Color { cur: 0, prev: 0 };
    col.set(2);
    let mut e = font.draw_bytes_color(text.as_bytes(), 2, 0, &mut col, &o, crate::ui::TextDst { rows: &ui.text_colors, out: &mut buf, w, h });
    let mut x = 2;
    let mut icon_h = 0;
    let mut any = false;
    for (k, &n) in slots.iter().enumerate() {
        if n == 0 {
            continue;
        }
        let mut f = ICONS[k];
        if f == 1 {
            f = race + 1;
        }
        let f = if (f as usize) < ui.icons.frame_count() { f as usize } else { 0 };
        let (iw, ih) = ui.icons.frame_size(f);
        icon_h = ih;
        ui.draw_icon(f, x, e.b, &mut buf, w, h);
        let t = font.draw_bytes_color(n.to_string().as_bytes(), x + iw + 2, e.b, &mut col, &o, crate::ui::TextDst { rows: &ui.text_colors, out: &mut buf, w, h });
        x = t.r;
        any = true;
    }
    if any {
        e.r = e.r.max(x);
        e.b += icon_h + 1;
    }
    let (bw, bh) = (e.r - e.l + 1, e.b - e.t + 1);
    let mut x0 = bx;
    if x0 + bw - 1 > 0x27f {
        x0 = 0x27f - (bw - 1);
    }
    let y0 = by - 1 - bh + 1;
    for yy in 0..bh {
        for xx in 0..bw {
            let edge = xx == 0 || yy == 0 || xx == bw - 1 || yy == bh - 1;
            let c = if edge { colors[0x10] } else { buf[(yy * w + xx) as usize] };
            if (0..w).contains(&(x0 + xx)) && (0..h).contains(&(y0 + yy)) {
                out[((y0 + yy) * w + x0 + xx) as usize] = c;
            }
        }
    }
}

/// 0x48daf0: build the placement box `slot` for unit type `t`.
/// 0x48d750: the surface size, max(image frame, placement box) (inline here).
/// 0x48d7f0: show it. 0x48d750 sizes the surface: the surface is
/// the larger of the type's first image frame (0x48da30, in the local player's color)
/// and its placement box, rounded up to whole tiles; the box shows with its tile
/// area at screen position `pos` (the box centred on the surface), each tile of its
/// result grid dithered (0x40c4d2) red (0x6ceb34) when not free, else green (0x6ceb33).
fn placebox(scene: &Scene, slot: usize, t: u16, pos: (i32, i32), out: &mut [u8], w: i32, h: i32) {
    let dat = scene.a.dat();
    let v = dat.units.placement_box[t as usize];
    let (pw, ph) = (v as u16 as i16 as i32, (v >> 16) as u16 as i16 as i32);
    let img = dat.sprites.image[dat.flingy.sprite[dat.units.flingy[t as usize] as usize] as usize];
    let (gw, gh, grp) = match scene.a.grp(img) {
        Some(g) => (g.w, g.h, Some(g)),
        None => (0, 0, None),
    };
    let (sw, sh) = ((gw.max(pw) + 31) & !31, (gh.max(ph) + 31) & !31);
    let (cols, rows) = (pw / 32, ph / 32);
    let (ox, oy) = ((sw - cols * 32) / 2, (sh - rows * 32) / 2);
    let mut surf = vec![0u8; (sw * sh) as usize];
    if let Some(g) = grp {
        g.draw(0, false, 0, 0, &mut surf, sw, sh, Blend::Player(&scene.player_colors[scene.local_player() as usize]));
    }
    for r in 0..rows.min(8) {
        for c in 0..cols.min(6) {
            let blocked = scene.st.placement[(r as usize + slot * 8) * 6 + c as usize] != 0;
            let col = scene.minimap.colors[if blocked { 0x14 } else { 0x13 }];
            for yy in 0..32 {
                for xx in (yy & 1..32).step_by(2) {
                    surf[((oy + r * 32 + yy) * sw + ox + c * 32 + xx) as usize] = col;
                }
            }
        }
    }
    let (sx, sy) = (pos.0 - ox, pos.1 - oy);
    for (i, &c) in surf.iter().enumerate() {
        let (px, py) = (sx + i as i32 % sw, sy + i as i32 / sw);
        if c != 0 && (0..w).contains(&px) && (0..h).contains(&py) {
            out[(py * w + px) as usize] = c;
        }
    }
}

fn on_minimap_pt(x: i32, y: i32) -> bool {
    (MINIMAP.0..MINIMAP.0 + MINIMAP.2).contains(&x) && (MINIMAP.1..MINIMAP.1 + MINIMAP.2).contains(&y)
}

fn key_char(k: minifb::Key) -> Option<char> {
    use minifb::Key::*;
    let keys = [A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z];
    keys.iter().position(|&x| x == k).map(|i| (b'a' + i as u8) as char)
}

/// 0x418220: the hotkey of a button: the first byte of its stat_txt string, compared as
/// is against the lowercased typed character.
fn hotkey(ui: Option<&crate::ui::Ui>, b: &bw::buttons::Button) -> Option<char> {
    let s = ui?.stat_txt.get((b.enabled_str as usize).checked_sub(1)?)?;
    s.chars().next()
}

/// Where a replay viewer's camera looks for one player. 1.16.1 replays don't record
/// the camera, so it follows what the player does: the map point of their latest
/// positional command (right-click, targeted order, build, lift) or, after a
/// selection, the middle of what they selected.
pub struct Follow {
    pub player: u8,
    pub focus: Option<(i32, i32)>,
}

impl Follow {
    /// Update the focus after `player` sent packet `p` (already executed).
    pub fn command(&mut self, st: &bw::State, player: u8, p: &[u8]) {
        if player != self.player {
            return;
        }
        let u16_at = |o: usize| p.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]])) as i32;
        match p.first() {
            Some(0x14 | 0x15 | 0x2f) => self.focus = Some((u16_at(1), u16_at(3))),
            Some(0x0c) => self.focus = Some((u16_at(2) * 32 + 16, u16_at(4) * 32 + 16)),
            Some(0x09 | 0x0a | 0x0b) => {
                let sel: Vec<u32> = bw::select::selection_units(&st.selections[player as usize]).iter().copied().filter(|&u| u != NIL && st.units[u as usize].sprite != NIL).collect();
                if !sel.is_empty() {
                    let n = sel.len() as i32;
                    let (sx, sy) = sel.iter().fold((0, 0), |(x, y), &u| {
                        let s = &st.sprites[st.units[u as usize].sprite as usize];
                        (x + s.x as i32, y + s.y as i32)
                    });
                    self.focus = Some((sx / n, sy / n));
                }
            }
            _ => {}
        }
    }
}

/// A replay being played in the viewer: its commands and the camera that follows one
/// of its players.
pub struct ReplayPlay {
    pub rep: crate::replay::Replay,
    pub players: Vec<u8>,
    pub next: usize,
    pub frame: u32,
    pub follow: Follow,
}

impl ReplayPlay {
    pub fn new(rep: crate::replay::Replay) -> ReplayPlay {
        let mut players = Vec::new();
        for (i, s) in rep.header.slots.iter().enumerate() {
            if s.kind == 1 || s.kind == 2 {
                players.push(i as u8);
            }
        }
        let first = std::env::var("SCBW_FOLLOW").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| players.first().copied().unwrap_or(0));
        ReplayPlay { rep, players, next: 0, frame: 0, follow: Follow { player: first, focus: None } }
    }

    /// Ease the camera (top-left of a `vw` x `vh` map view) a quarter of the way toward
    /// the followed player's focus; unchanged until they have one.
    pub fn camera_step(&self, cam: (i32, i32), vw: i32, vh: i32) -> (i32, i32) {
        let Some((fx, fy)) = self.follow.focus else { return cam };
        let (tx, ty) = (fx - vw / 2, fy - vh / 2);
        (cam.0 + (tx - cam.0) / 4, cam.1 + (ty - cam.1) / 4)
    }

    /// Run this frame's commands.
    pub fn commands(&mut self, scene: &mut Scene) {
        while self.next < self.rep.commands.len() && self.rep.commands[self.next].frame <= self.frame {
            let c = &self.rep.commands[self.next];
            let p = c.owner;
            scene.replay_command(p, &c.data);
            self.follow.command(&scene.st, p, &c.data);
            self.next += 1;
        }
        self.frame += 1;
    }
}

pub fn run(a: &mut Assets, chk: Chk) -> io::Result<()> {
    prepare_map(a, &chk);
    let a: &Assets = a;
    run_with(a, Scene::new(a, chk)?, None)
}

/// Play the game the glue menus set up (0x4e0710).
/// Runs the game; `Some` when it ended in victory / defeat (0x51ce90 = 6 / 7: the glue
/// shows the score screen), `None` when the mission was quit (4) or the window closed.
/// A scene made elsewhere (an enhanced game's joiner: the host's saved state) played to its end.
pub fn run_scene(a: &Assets, scene: Scene) -> io::Result<()> {
    let mut frame = frame_loop_end(a, scene, None, Default::default())?;
    while frame()? {}
    Ok(())
}

pub fn run_setup(a: &mut Assets, mut g: GameSetup) -> io::Result<Option<GameEnd>> {
    prepare_setup(a, &mut g);
    let a: &Assets = a;
    let end = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mut frame = frame_loop_end(a, Scene::for_setup(a, &g)?, None, end.clone())?;
    while frame()? {}
    drop(frame);
    let e = end.borrow_mut().take();
    Ok(e)
}

/// Watch a replay; the camera follows a player (Tab: next player, F: follow on/off).
pub fn run_replay(a: &mut Assets, rep: crate::replay::Replay) -> io::Result<()> {
    prepare_replay(a, &rep);
    let a: &Assets = a;
    let scene = Scene::from_replay(a, &rep)?;
    run_with(a, scene, Some(ReplayPlay::new(rep)))
}

thread_local! {
    /// The window and the audio waiting for the next screen: the glue parks its own before a
    /// game starts and takes them back after, so the menus and the game share one window and
    /// one sound output (as the one process did).
    static PARKED: std::cell::RefCell<Option<minifb::Window>> = const { std::cell::RefCell::new(None) };
    static PARKED_AUDIO: std::cell::RefCell<Option<crate::audio::Audio>> = const { std::cell::RefCell::new(None) };
}

/// Exit Program (quit.bin -2) was chosen: the whole program ends, not only the game.
pub static EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Ours: a server process (`scbw campaign host` / `match`) must never open a window or a
/// sound device: set once at its start, every open path refuses.
static HEADLESS_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn forbid_windows() {
    HEADLESS_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// An error when this process may not open a window (`forbid_windows`).
pub fn window_allowed() -> io::Result<()> {
    match HEADLESS_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
        true => Err(io::Error::other("this process is headless (a campaign host): no window")),
        false => Ok(()),
    }
}

/// The game ended with result 5 (Restart Mission, command 0x08): the glue's next state is 5.
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once after a game ended with `RESTART` set.
pub fn take_restart() -> bool {
    RESTART.swap(false, std::sync::atomic::Ordering::Relaxed)
}

pub fn park_window(w: minifb::Window) {
    PARKED.with(|p| *p.borrow_mut() = Some(w));
}

pub fn take_window() -> Option<minifb::Window> {
    PARKED.with(|p| p.borrow_mut().take())
}

pub fn park_audio(a: crate::audio::Audio) {
    PARKED_AUDIO.with(|p| *p.borrow_mut() = Some(a));
}

pub fn take_audio() -> Option<crate::audio::Audio> {
    PARKED_AUDIO.with(|p| p.borrow_mut().take())
}

/// What the game loop borrowed from the glue: parked again (by `park`) when the loop ends.
struct Lent<T>(Option<T>, fn(T));

impl<T> Drop for Lent<T> {
    fn drop(&mut self) {
        if let Some(v) = self.0.take() {
            (self.1)(v);
        }
    }
}

impl<T> std::ops::Deref for Lent<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0.as_ref().unwrap()
    }
}

impl<T> std::ops::DerefMut for Lent<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().unwrap()
    }
}

/// The palette on screen: the pause command's grey (0x41e930), then the options' gamma
/// (0x41e870).
fn shown_palette(scene: &Scene) -> [[u8; 3]; 256] {
    let pal = if scene.st.palette_grey { crate::palette::grey(&scene.ts.cycle.pal) } else { scene.ts.cycle.pal };
    crate::palette::gamma(&pal, scene.gamma)
}

/// 0x4d1b40 (PrintScreen, in a game): the screen saved as SCScrnShot_mmddyy_hhmmss.pcx in
/// the working directory by Storm's SDrawCaptureScreen (ordinal 342, a 256 color PCX: the
/// 128 byte header, the run length coded rows, 0x0c and the palette), then network.tbl
/// string 0x6e with the file name for 2 s (0x48d0c0). The executable reads the local time
/// (GetLocalTime); std has none, so this is UTC.
fn screenshot(scene: &mut Scene, ui: Option<&crate::ui::Ui>, idx: &[u8]) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, sod) = ((secs / 86400) as i64, secs % 86400);
    // Civil date from the day count (days since 1970-01-01).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    let name = format!("SCScrnShot_{:02}{:02}{:02}_{:02}{:02}{:02}.pcx", month, day, year % 100, sod / 3600, sod / 60 % 60, sod % 60);
    let (w, h) = (SCREEN_W as usize, SCREEN_H as usize);
    let mut f = vec![0u8; 128];
    f[0] = 0x0a; // manufacturer
    f[1] = 5; // version
    f[2] = 1; // RLE
    f[3] = 8; // bits per pixel
    f[8..10].copy_from_slice(&((w - 1) as u16).to_le_bytes());
    f[10..12].copy_from_slice(&((h - 1) as u16).to_le_bytes());
    f[12..14].copy_from_slice(&(w as u16).to_le_bytes());
    f[14..16].copy_from_slice(&(h as u16).to_le_bytes());
    f[65] = 1; // planes
    f[66..68].copy_from_slice(&(w as u16).to_le_bytes()); // bytes per line
    f[68] = 1; // palette type
    for row in idx.chunks(w).take(h) {
        let mut x = 0;
        while x < row.len() {
            let v = row[x];
            let mut n = 1;
            while x + n < row.len() && row[x + n] == v && n < 63 {
                n += 1;
            }
            if n > 1 || v >= 0xc0 {
                f.push(0xc0 | n as u8);
            }
            f.push(v);
            x += n;
        }
    }
    f.push(0x0c);
    for c in shown_palette(scene) {
        f.extend_from_slice(&c);
    }
    if std::fs::write(&name, &f).is_err() {
        return;
    }
    if let Some(u) = ui {
        // string 0x6e (1-based); the empty 0x501b7d when the table is shorter.
        let fmt = if u.network.len() >= 0x6e { u.network[0x6d].split('\0').next().unwrap_or("") } else { "" };
        let t = fmt.replacen("%s", &name, 1);
        scene.msgs.print(&u.font, t.as_bytes(), scene.clock_ms, 2000, 0x17, &mut scene.st.ui_sounds);
    }
}

/// Show a 0RGB frame. minifb's web canvas takes the buffer's bytes as RGBA instead.
pub(crate) fn present(win: &mut minifb::Window, rgb: &[u32], w: usize, h: usize) -> io::Result<()> {
    #[cfg(all(target_arch = "wasm32", not(target_os = "wasi")))]
    let rgb = &rgb.iter().map(|&c| 0xff00_0000 | (c & 0xff) << 16 | (c & 0xff00) | (c >> 16 & 0xff)).collect::<Vec<u32>>();
    win.update_with_buffer(rgb, w, h).map_err(|e| io::Error::other(e.to_string()))
}

fn run_with(a: &Assets, scene: Scene, replay: Option<ReplayPlay>) -> io::Result<()> {
    let mut frame = frame_loop(a, scene, replay)?;
    while frame()? {}
    Ok(())
}

/// The game window's loop body: one call per displayed frame, Ok(false) once the window
/// closes or the player quits. The browser build calls it from requestAnimationFrame.
pub fn frame_loop<'a>(a: &'a Assets, scene: Scene<'a>, replay: Option<ReplayPlay>) -> io::Result<impl FnMut() -> io::Result<bool> + 'a> {
    frame_loop_end(a, scene, replay, Default::default())
}

/// `frame_loop` that leaves the finished game in `end` when a victory / defeat dialog's OK
/// ended it (0x460f30 / 0x460fa0).
/// 0x4bd3f0: the start screen position and the 3 camera slots (inline here).
/// The left button's edges between polls of its level, with the press point and the
/// Windows double-click test (a press within GetDoubleClickTime, 500 ms, and the
/// SM_CXDOUBLECLK / SM_CYDOUBLECLK 4 x 4 box of the last press; a double click does
/// not start another).
// ponytail: minifb only reports the level; a click shorter than one poll (~16 ms) is lost.
#[derive(Default)]
struct LeftEdges {
    level: bool,
    /// The first press since the last tick took it (0x66ff4c: the press point).
    press: Option<(i32, i32)>,
    /// 0x66ff58: the last press was a double click.
    dbl: bool,
    last_down: Option<(i32, i32, u64)>,
    /// The point of the last release (WM_LBUTTONUP's own coordinates: a release tested at
    /// the tick would see where the cursor went since).
    release: Option<(i32, i32)>,
}

impl LeftEdges {
    /// Some(true) on a press, Some(false) on a release.
    fn poll(&mut self, level: bool, (x, y): (i32, i32), now_ms: u64) -> Option<bool> {
        if level == self.level {
            return None;
        }
        self.level = level;
        if !level {
            self.release = Some((x, y));
        }
        if level {
            self.press.get_or_insert((x, y));
            self.dbl = self.last_down.is_some_and(|(lx, ly, t)| now_ms.saturating_sub(t) <= 500 && (x - lx).abs() <= 2 && (y - ly).abs() <= 2);
            self.last_down = if self.dbl { None } else { Some((x, y, now_ms)) };
        }
        Some(level)
    }
}

pub fn frame_loop_end<'a>(a: &'a Assets, mut scene: Scene<'a>, mut replay: Option<ReplayPlay>, end: std::rc::Rc<std::cell::RefCell<Option<GameEnd>>>) -> io::Result<impl FnMut() -> io::Result<bool> + 'a> {
    use minifb::{Key, Scale, Window, WindowOptions};
    let mut following = replay.is_some();
    let mut replay_acc = 0u32;
    if let Some(rp) = replay.as_ref() {
        scene.local = rp.follow.player;
    }
    let race = ["zerg", "terran", "protoss"][scene.local_race()];
    let mut ui = crate::ui::Ui::load_with(&a.files, race, scene.st.replay).ok();
    if let Some(u) = ui.as_mut() {
        u.skin.fx = Some(crate::dlg::Effects::in_game(&scene.ts.cycle.pal, &u.skin.tile, &crate::bw::minimap::excluded_colors(scene.st.tileset)));
    }
    // The glue's audio when it started the game (`park_audio`), else a new output.
    // No window and steps left (`scbw glue <out.png>` with SCBW_GLUE_INPUT): the script
    // plays the game, without sound.
    let parked = take_window();
    let mut net = NET_DRIVER.with(|n| n.borrow_mut().take());
    let net_headless = net.as_ref().is_some_and(|n| n.headless());
    scene.live_net = net.is_some();
    let scripted = parked.is_none() && (crate::script::pending() || net_headless);
    let mut audio = Lent(Some(take_audio().or_else(|| if scripted { None } else { crate::audio::Audio::open(&a.files) })), |a| {
        if let Some(a) = a {
            park_audio(a);
        }
    });
    if let Some(au) = audio.as_mut() {
        au.fade_out(); // 0x4ef100 -> 0x4a5f50: the front-end music ends as the game starts
        au.start_track(&a.files, crate::audio::game_start_track(scene.local_race())); // 0x4d9960 -> 0x4a6310
    }
    let (vw, vh) = (SCREEN_W, SCREEN_H);
    let opts = WindowOptions { scale: Scale::X2, ..WindowOptions::default() };
    // The glue's window when it started the game (`park_window`), else a new one.
    let lent = match (parked, scripted) {
        (_, true) => None,
        (Some(w), _) => Some(w),
        (None, _) => Some(window_allowed().and_then(|_| Window::new("scbw", vw as usize, vh as usize, opts).map_err(|e| io::Error::other(e.to_string())))?),
    };
    let mut win = crate::script::Io::new(lent.map(|w| Lent(Some(w), park_window)));
    // The window loop runs at the display rate: the software cursor is redrawn on every
    // pass (as 1.16.1's main loop does), the game clock below ticks every 42 ms.
    if let Some(w) = win.win.as_mut() {
        w.set_target_fps(60);
    }
    // Typed characters for the chat line (WM_CHAR).
    struct Typed(std::rc::Rc<std::cell::RefCell<Vec<u32>>>);
    impl minifb::InputCallback for Typed {
        fn add_char(&mut self, c: u32) {
            self.0.borrow_mut().push(c);
        }
    }
    let typed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    if let Some(w) = win.win.as_mut() {
        w.set_input_callback(Box::new(Typed(typed.clone())));
    }
    let (mw, mh) = (scene.terrain.0 as i32, scene.terrain.1 as i32);
    // 0x4cb190 (the local player's start location unit while the map loads): the screen
    // tile 0x57f1d0/2 = the location's tile - (10, 6), at least 0.
    let start = scene.st.start_locations[scene.local_player() as usize];
    let (mut vx, mut vy) = ((((start.0 as i32) >> 5) - 10).max(0) * 32, (((start.1 as i32) >> 5) - 6).max(0) * 32);
    let mut idx = vec![0u8; (vw * vh) as usize];
    let mut rgb = vec![0u32; (vw * vh) as usize];
    if let Some(w) = win.win.as_mut() {
        w.set_cursor_visibility(false);
    }
    let mut tick = 0usize;
    let mut drag_start: Option<(i32, i32)> = None;
    let mut rmb_was_down = false;
    let mut lmb_was_down = false;
    // Left button edges at the window's poll rate (Windows' WM_LBUTTONDOWN / UP / DBLCLK
    // messages; 1.16.1 runs its mouse handlers as they arrive, not on the game tick).
    let mut edges = LeftEdges::default();
    // The same for the right button (WM_RBUTTONDOWN's point).
    let mut redges = LeftEdges::default();
    let mut pend_up: Option<(i32, i32)> = None;
    // The middle button pan's anchor (0x6556f8 / 0x6556f4) and the last cursor it moved for.
    let mut mid_pan: Option<(i32, i32, (i32, i32))> = None;
    let t0 = web_time::Instant::now();
    // 0x57f270: the saved screen positions (Shift+F2..F4 save, F2..F4 recall).
    // 0x4bd3f0 (game start, 0x4eee00 after the start units): the screen goes to the position
    // the start units set (0x57f1d0/2; -1 = none: 0,0) via 0x49c440 (clamp, 8-pixel align,
    // parallax 0x49bfd0 in draw_stars), then the 3 slots take it.
    let (sx, sy) = (vx.clamp(0, (mw - vw).max(0)) & !7, vy.clamp(0, (mh - 384 + 8).max(0)) & !7);
    (vx, vy) = (sx, sy);
    let mut camera_slots = [(sx, sy); 3];
    // 0x45f66c (the portrait set up at the game start): Space's position is the screen's.
    scene.st.alert_pos = (sx, sy);
    // 0x5999b4: the music volume Ctrl+M turned off; the same for Ctrl+S.
    let (mut saved_music, mut saved_digital) = (0i16, 0i16);
    // A press used for a targeted order is not also a minimap scroll until released.
    let mut press_used = false;
    let mut hud_press: Option<bool> = None;
    // 0x597280 / 0x59727c: the hotkey group last selected and when (0x4c07b0).
    let mut last_group: (u8, usize) = (0xff, 0);
    let settings = crate::menu::Settings::load();
    let mut settings = crate::menu::SavedSettings(settings.clone(), Some((settings.game_speed, scene.st.game_speed as i16)));
    let mut menu: Option<crate::menu::Menu> = None;
    let mut menu_paused = false;
    let mut tips_checked = false;
    // 0x59cc80 (seconds left of the waiting dialog), 0x59cc78 (when the last wait ended), and
    // the 1 s step of 0x4a3380's loop.
    let mut timeout_secs = 0u32;
    let mut timeout_closed: Option<web_time::Instant> = None;
    let mut timeout_tick = web_time::Instant::now();
    let mut game_acc = 0u32;
    let mut last_pass = web_time::Instant::now();
    let mut ctx = crate::menu::Ctx { replay: replay.is_some(), multiplayer: false, replay_speed: 0, ..Default::default() };
    let mut menu_btn_down = false;
    let mut last_scroll = 0u64;
    let mut terrain_btn_down = false;
    let mut vision_btn_down = false;
    // The next 42 ms tick of input and game logic.
    let mut next_tick = web_time::Instant::now();
    // Input between ticks: the window is redrawn (and its events taken) at the display
    // rate, the game reads input every 42 ms. Key presses and button downs of the frames
    // in between are kept for the next tick (as Windows queues the messages).
    let mut pend_keys: Vec<Key> = Vec::new();
    let mut card_down: Option<usize> = None;
    let mut stat_down: Option<i16> = None;
    let mut pend_rep: Vec<Key> = Vec::new();
    let (mut pend_l, mut pend_r) = (false, false);
    // Debug: SCBW_NET_SHOT=<frame>:<png> draws the screen once at that frame of a headless net game.
    #[cfg(not(target_arch = "wasm32"))]
    let mut net_shot: Option<(u32, String)> =
        std::env::var("SCBW_NET_SHOT").ok().and_then(|v| v.split_once(':').and_then(|(f, p)| Some((f.parse().ok()?, p.to_string()))));
    Ok(move || {
        if net_headless {
            let r = net.as_mut().is_some_and(|n| n.pump_headless(&mut scene));
            #[cfg(not(target_arch = "wasm32"))]
            if net_shot.as_ref().is_some_and(|(f, _)| scene.st.frame >= *f) {
                let (_, path) = net_shot.take().unwrap();
                if let Some(u) = ui.as_ref() {
                    scene.portrait_tick(u, 0, 2);
                    // The game clock does not run headless: let the minimap timers fire.
                    for _ in 0..3 {
                        scene.clock_ms += 1000;
                        scene.run_minimap_timers();
                    }
                }
                scene.gamma = settings.gamma;
                compose_with_cursor(&scene, ui.as_ref(), vx, vy, Some((0, 0, vw / 2, vh / 2)), None, &mut idx, &mut rgb);
                let _ = crate::write_png_rgb(&path, vw as usize, vh as usize, &rgb);
            }
            return Ok(r);
        }
        if let Some(why) = net.as_ref().and_then(|n| n.over()) {
            eprintln!("net: game over: {why}");
            scene.write_last_replay();
            return Ok(false);
        }
        // Tests (a browser's ?quit=): the game ends as the menu's Leave ends it.
        if net.as_ref().is_some_and(|n| n.quit_now()) {
            return Ok(false);
        }
        if !win.step(scene.st.frame, &typed) {
            // The script ran out or stopped: the game ends as a quit would (0x4ee8c0).
            scene.write_last_replay();
            return Ok(false);
        }
        if !win.is_open() {
            return Ok(false);
        }
        if let Some((g, m, k)) = win.take_settings() {
            (settings.game_speed, settings.mouse_scroll, settings.key_scroll) = (g, m, k);
            scene.st.game_speed = g.clamp(0, 6) as u8;
        }
        let (mut cx, mut cy) = win.get_mouse_pos(minifb::MouseMode::Clamp).map_or((vw / 2, vh / 2), |(x, y)| (x as i32, y as i32));
        // 0x46ff70 -> 0x421690 (ClipCursor 0x5993b0): while a box is dragged the cursor stays
        // in the map view (640 x 400), so the box never reaches the console.
        if drag_start.is_some() {
            (cx, cy) = (cx.clamp(0, vw - 1), cy.clamp(0, 399));
        }
        let now_ms = win.now(t0).duration_since(t0).as_millis() as u64;
        let l_level = win.get_mouse_down(minifb::MouseButton::Left);
        match edges.poll(l_level, (cx, cy), now_ms) {
            // 0x46fea0 at the release: a box the press started ends here, at once.
            Some(false) if menu.is_none() && drag_start.is_some() => {
                let from = drag_start.take().unwrap();
                let shift = win.is_key_down(Key::LeftShift) || win.is_key_down(Key::RightShift);
                let ctrl = win.is_key_down(Key::LeftCtrl) || win.is_key_down(Key::RightCtrl);
                scene.release_select(from, (cx, cy), (vx, vy), shift, ctrl, edges.dbl);
                // The press this release ends is spent: the next tick must not see the button
                // still down (it would start a box at the cursor and end it as a click).
                pend_l = false;
                edges.press = None;
            }
            Some(false) => pend_up = Some((cx, cy)),
            _ => {}
        }
        redges.poll(win.get_mouse_down(minifb::MouseButton::Right), (cx, cy), now_ms);
        // 0x484520 (middle button down): the anchor 0x6556f8 / 0x6556f4 = the press less the
        // screen's place in percent of the scroll range (map size less 640 x 400), plus 50;
        // 0x484460 (mouse move while held): the screen goes to (cursor - anchor + 50), clamped
        // to 0..100, percent of that range (0x49c440); 0x4843a0 (up) ends it.
        let m_level = win.get_mouse_down(minifb::MouseButton::Middle) && menu.is_none();
        let range = ((mw - vw).max(1), (mh - 400).max(1));
        match mid_pan {
            _ if !m_level => mid_pan = None,
            None => mid_pan = Some((cx - vx * 100 / range.0 + 50, cy - vy * 100 / range.1 + 50, (cx, cy))),
            Some((ax, ay, last)) if last != (cx, cy) => {
                let (px, py) = ((cx - ax + 50).clamp(0, 100), (cy - ay + 50).clamp(0, 100));
                (vx, vy) = ((range.0 * px / 100).clamp(0, (mw - vw).max(0)) & !7, (range.1 * py / 100).clamp(0, (mh - 384 + 8).max(0)) & !7);
                mid_pan = Some((ax, ay, (cx, cy)));
            }
            _ => {}
        }
        // 0x46eef0 (mouse move while boxing): the box follows the cursor every pass.
        if let (Some((sx, sy)), true, true) = (drag_start, l_level, menu.is_none()) {
            scene.drag_box = Some((sx, sy, cx, cy));
        }
        // 0x4d9840: the scroll step (0x47f0e0) runs on a pass more than 10 ms after the last,
        // apart from the game's tick. Its loop passes come far more often than the window's
        // (60 a second here), so the steps it would have taken since are taken now: one per
        // 11 ms (GetTickCount's whole ms).
        if now_ms.saturating_sub(last_scroll) > 200 {
            last_scroll = now_ms - 11;
        }
        while now_ms > last_scroll + 10 {
            last_scroll += 11;
            if scene.scroll.target.is_some() {
                // 0x46efa0: clears the box flag 0x66ff5c, marks the box's 16 px cells dirty
                // (0x41e0d0: scbw redraws whole) and reinstalls the default handlers (0x484cc0),
                // so the button release no longer ends a selection.
                drag_start = None;
                scene.drag_box = None;
            }
            if win.is_active() && (!scene.st.trig.paused || scene.st.multiplayer) && (scene.scroll.target.is_some() || (drag_start.is_none() && menu.is_none())) {
                let mut v = (vx, vy);
                scene.scroll_step(&mut v, (cx, cy), settings.mouse_scroll, settings.key_scroll, &|k| win.is_key_down(k));
                (vx, vy) = v;
            }
        }
        // A scripted "cam" step holds the screen at the recorded game's until its shot.
        let mut v = (vx, vy);
        win.camera(&mut v);
        (vx, vy) = v;
        {
            let (now, dt) = (win.now(t0), std::time::Duration::from_millis(42));
            if now < next_tick {
                pend_keys.extend(win.get_keys_pressed(minifb::KeyRepeat::No));
                pend_rep.extend(win.get_keys_pressed(minifb::KeyRepeat::Yes));
                pend_l |= l_level;
                pend_r |= win.get_mouse_down(minifb::MouseButton::Right);
                // Between ticks: only the cursor moves.
                let kind = if menu.is_some() { 0 } else { scene.cursor_kind(ui.as_ref(), cx, cy, vx, vy, drag_start.is_some()) };
                scene.gamma = settings.gamma;
                scene.ts.cycle.tick(settings.color_cycling); // 0x4d93f0
                compose_with_cursor(&scene, ui.as_ref(), vx, vy, Some((kind, tick * 42 / 100, cx, cy)), menu.as_ref(), &mut idx, &mut rgb);
                win.present(&rgb, vw as usize, vh as usize)?;
                return Ok(true);
            }
            next_tick = if now > next_tick + dt { now + dt } else { next_tick + dt };
        }
        tick += 1;
        let press_pos = edges.press.take().unwrap_or((cx, cy));
        let dbl_press = edges.dbl;
        let mut keys_no: Vec<Key> = std::mem::take(&mut pend_keys);
        keys_no.extend(win.get_keys_pressed(minifb::KeyRepeat::No));
        let mut keys_rep: Vec<Key> = std::mem::take(&mut pend_rep);
        keys_rep.extend(win.get_keys_pressed(minifb::KeyRepeat::Yes));
        let lmb = l_level || std::mem::take(&mut pend_l);
        let rmb = win.get_mouse_down(minifb::MouseButton::Right) || std::mem::take(&mut pend_r);
        // Where the right button went down, and where the left one last came up.
        let rpress_pos = redges.press.take().unwrap_or((cx, cy));
        let rel_pos = if lmb { (cx, cy) } else { edges.release.take().unwrap_or((cx, cy)) };
        let lclick = lmb && !lmb_was_down;
        let shift = win.is_key_down(Key::LeftShift) || win.is_key_down(Key::RightShift);
        // The game menu (F10 or the console's MENU button) takes all input while open;
        // single player and replays pause under it (0x4f57a0 -> 0x488790).
        ctx.replay_speed = scene.st.replay_speed as i16;
        ctx.multiplayer = scene.st.multiplayer;
        ctx.campaign = scene.st.campaign;
        ctx.team = bw::players::is_team_game(scene.st.multiplayer, &scene.st.template);
        ctx.paused = scene.st.trig.paused;
        ctx.player_type = scene.st.player_types.get(scene.st.local_player as usize).copied().unwrap_or(0);
        ctx.local_result = scene.st.player_left.get(scene.st.local_player as usize).copied().unwrap_or(0);
        ctx.elapsed_secs = scene.elapsed_seconds();
        // 0x4a5230: the minimap buttons follow the game (humans may join a running one).
        if let Some(u) = ui.as_mut() {
            let st = &scene.st;
            u.set_minimap_buttons(
                st.replay,
                crate::ui::MinimapGame { multiplayer: st.multiplayer, humans: (0..8).filter(|&p| st.player_types[p] == 2).count() as u8, template_type: st.template[0], campaign: st.campaign },
            );
        }
        let open_plain = |scene: &Scene, kind, depth, settings: &crate::menu::Settings| {
            let u = ui.as_ref()?;
            let mut m = crate::menu::Menu::open(kind, depth, &a.files, &u.skin, ctx, settings)?;
            if kind == crate::menu::Kind::Objectives {
                m.set_text(2, &objectives_text(scene, u));
            }
            Some(m)
        };
        // 0x47e7b0 when the tips open (from the help menu, 0x4ca010: 0x658ae0 = 0).
        let open_menu = |scene: &Scene, kind, depth, settings: &mut crate::menu::Settings| {
            let mut m = open_plain(scene, kind, depth, settings)?;
            if let (crate::menu::Kind::Tips, Some(u)) = (kind, ui.as_ref()) {
                m.open_tip(&u.skin, &u.tips, settings, None, scene.st.is_expansion);
            }
            Some(m)
        };
        // 0x4e4a10 posted from outside (glue 0x4bb300 in a game): 0x48e310 / 0x48ca10, then
        // the dialog (the game pauses under it as under any menu).
        if crate::menu::take_fatal_pending() {
            scene.set_placing(None);
            scene.end_targeting();
            menu = open_menu(&scene, crate::menu::Kind::Fatal, 0, &mut settings);
            menu_paused = menu.is_some();
            if menu_paused {
                scene.pause_game();
            }
        }
        // 0x4d9950 at the game start: single player, not a replay (0x6d0f14) or a loaded
        // save (0x4ce6c0), and "show tips" (0x6cdfec 0x100) -> the tips (0x47ea30).
        if !tips_checked {
            tips_checked = true;
            if !ctx.multiplayer && !ctx.replay && !scene.from_save && settings.sound_flags & 0x100 != 0 && menu.is_none() {
                // 0x47ea30 (0x658ae0 = 1): a campaign mission starts at its own tip.
                menu = open_plain(&scene, crate::menu::Kind::Tips, 0, &settings);
                if let (Some(m), Some(u)) = (menu.as_mut(), ui.as_ref()) {
                    m.open_tip(&u.skin, &u.tips, &mut settings, Some(scene.st.mission), scene.st.is_expansion);
                }
                menu_paused = menu.is_some();
                if menu_paused {
                    scene.pause_game();
                }
            }
        }
        // 0x487070 -> 0x4a3380: while a network game waits for turns, rez\timeout.bin shows
        // whom it waits for and counts down to its Drop Players button.
        if let Some(n) = net.as_ref() {
            let waiting = n.waiting();
            let open = menu.as_ref().is_some_and(|m| m.kind == crate::menu::Kind::TimeOut);
            let second = std::time::Duration::from_secs(1);
            if !waiting.is_empty() {
                if !open {
                    // 0x4a3320: 45 s, or 2 s less than was left when the last wait ended
                    // within two minutes; then 0x4f57a0 (any open menu closes, placement and
                    // targeting end).
                    let recent = timeout_closed.is_some_and(|t| t.elapsed() <= std::time::Duration::from_millis(120_000));
                    timeout_secs = if recent { timeout_secs.saturating_sub(2).min(45) } else { 45 };
                    timeout_tick = web_time::Instant::now();
                    scene.set_placing(None);
                    scene.end_targeting();
                    menu = open_plain(&scene, crate::menu::Kind::TimeOut, 0, &settings);
                } else if timeout_tick.elapsed() >= second {
                    // 0x4a2f80
                    timeout_tick += second;
                    timeout_secs = timeout_secs.saturating_sub(1);
                }
                if let Some(m) = menu.as_mut().filter(|m| m.kind == crate::menu::Kind::TimeOut) {
                    let rows: Vec<(Vec<u8>, u8)> = waiting.iter().map(|&p| {
                        let name = scene.st.human_name(p).as_bytes().to_vec();
                        (name, scene.minimap.player_colors[scene.st.nation_of(p) as usize & 7])
                    }).collect();
                    m.timeout_update(&rows, timeout_secs);
                }
            } else if open {
                // The turns came: the loop ends and the dialog closes (0x419ea0).
                menu = None;
                timeout_closed = Some(web_time::Instant::now());
            }
        }
        if menu.is_some() {
            let chars = std::mem::take(&mut *typed.borrow_mut());
            let ldown = lmb;
            let mut act = None;
            if let (Some(m), Some(u)) = (menu.as_mut(), ui.as_ref()) {
                // The save dialog's name edit: WM_CHAR (0x20.., backspace) and WM_KEYDOWN.
                let timer = m.tick(42);
                for &c in &chars {
                    if c == 8 || (0x20..0x100).contains(&c) {
                        m.type_char(&u.skin, c as u8);
                    }
                }
                let shift_bits = if shift { 1 } else { 0 };
                for k in keys_rep.iter() {
                    let vk = match k {
                        Key::Left => 0x25,
                        Key::Up => 0x26,
                        Key::Right => 0x27,
                        Key::Down => 0x28,
                        Key::Home => 0x24,
                        Key::End => 0x23,
                        Key::PageUp => 0x21,
                        Key::PageDown => 0x22,
                        Key::Insert => 0x2d,
                        Key::Delete => 0x2e,
                        _ => continue,
                    };
                    m.key_down(&u.skin, vk, shift_bits);
                }
                // The press at its own point (WM_LBUTTONDOWN), then the button's state now; a
                // release at its own point (WM_LBUTTONUP).
                let first = if lclick { m.mouse(&u.skin, press_pos.0, press_pos.1, true, &mut settings) } else { None };
                let (mx, my) = if ldown { (cx, cy) } else { rel_pos };
                act = first.or(m.mouse(&u.skin, mx, my, ldown, &mut settings)).or(timer);
                if std::mem::take(&mut m.click) {
                    scene.st.ui_sounds.push(BUTTON_CLICK_SFX);
                }
                for k in keys_no.clone() {
                    let ch = match k {
                        Key::Escape => Some(0x1b),
                        Key::Enter => Some(b'\r'),
                        k => key_char(k).map(|c| c as u8),
                    };
                    if let Some(id) = ch.and_then(|c| m.key(c, &mut settings)) {
                        act = Some(id);
                    }
                }
            }
            lmb_was_down = ldown;
            let tips_step = match (menu.as_mut(), ui.as_ref(), act) {
                (Some(m), Some(u), Some(id)) if m.kind == crate::menu::Kind::Tips => m.tips_button(&u.skin, &u.tips, id, &mut settings, scene.st.is_expansion),
                _ => false,
            };
            if let Some(id) = act.filter(|_| !tips_step) {
                let m = menu.take().unwrap();
                // 0x460f30 / 0x460fa0: any button of the end dialog sets 0x68517c; closing it
                // clears 0x685178 (event 1).
                if matches!(m.kind, crate::menu::Kind::Defeat | crate::menu::Kind::Victory) {
                    scene.st.trig.end_done = true;
                    scene.st.trig.end_open = false;
                }
                let (next, action) = m.on_activate(id, &mut settings, ctx);
                menu = next.and_then(|(k, depth)| open_menu(&scene, k, depth, &mut settings));
                match action {
                    crate::menu::Action::QuitMission => {
                        scene.write_last_replay();
                        return Ok(false);
                    }
                    crate::menu::Action::ExitProgram => {
                        EXIT.store(true, std::sync::atomic::Ordering::Relaxed);
                        return Ok(false);
                    }
                    // Ours: the game ends here; dropping its net driver announces the leave.
                    crate::menu::Action::Leave => return Ok(false),
                    // 0x4e0710: the game's result 0x51ce90 (7 after the defeat dialog, else 6)
                    // is the glue's next state; 0x4de200 then opens the score screen.
                    // 0x4c9280 (multiplayer quit): 6 or 7 by the local result, then the score screen
                    // as after the end dialogs.
                    crate::menu::Action::EndGame | crate::menu::Action::QuitScore(_) => {
                        *end.borrow_mut() = Some(scene.game_end());
                        return Ok(false);
                    }
                    // 0x481ef0: the speed dialog's OK sends command 0x0f (0x485bd0); its handler sets
                    // 0x6cdfd4, which the settings follow.
                    crate::menu::Action::GameSpeed(v) => {
                        if replay.is_none() {
                            scene.send(&[0x0f, v]);
                        }
                    }
                    // 0x4c0600 (command 6, run at once here): the game saved as `name`.
                    crate::menu::Action::SaveGame(name) => {
                        let env = crate::menu::save_env();
                        let ok = crate::saveload::save_path(&env.exe_dir, &env.profile, env.multi, env.expansion, false, &name)
                            
                            .and_then(|p| Some((p, scene.save_file(name.as_bytes(), env.multi)?)))
                            .is_some_and(|(p, f)| std::fs::write(crate::saveload::host(&p), f).is_ok());
                        if !ok {
                            // 0x4bb300 -> 0x4e4a10 (in a game): network.tbl string 0x65
                            // (0x4bb3a8: "" past the table).
                            scene.set_placing(None);
                            scene.end_targeting();
                            let text = ui.as_ref().and_then(|u| u.network.get(0x64)).map_or(Vec::new(), |s| s.split('\0').next().unwrap_or("").as_bytes().to_vec());
                            crate::menu::set_fatal(Some(text));
                            menu = open_menu(&scene, crate::menu::Kind::Fatal, 0, &mut settings);
                        }
                    }
                    // 0x4619a0 (command 7): the chosen save replaces the game (0x4cf950, then
                    // game init with the file open).
                    crate::menu::Action::LoadGame(name, _) => {
                        let env = crate::menu::save_env();
                        let file = crate::saveload::open_save(&env.exe_dir, &env.profile, env.multi, env.expansion, &name, &mut Default::default());
                        // ponytail: the map's UNIx / UPGx / TECx dat changes stay those of
                        // the game that was running (assets are shared while it runs).
                        if let Some(next) = file.and_then(|f| Scene::from_save(a, &f).ok()) {
                            scene = next;
                            (vx, vy) = (scene.st.screen_tile.0 as i32 * 32, scene.st.screen_tile.1 as i32 * 32);
                        }
                    }
                    // 0x460fa0 case 1: 0x48d0c0 (7 s, sound 0x17) with network.tbl string 0x10,
                    // or the empty 0x501b7d when the table has fewer than 0x10 strings.
                    crate::menu::Action::Message => {
                        if let Some(u) = ui.as_ref() {
                            let text = if u.network.len() > 0xf { u.network[0xf].split('\0').next().unwrap_or("") } else { "" };
                            scene.msgs.print(&u.font, text.as_bytes(), scene.clock_ms, 0, 0x17, &mut scene.st.ui_sounds);
                        }
                    }
                    // 0x4c0450: command 0x10 when the game is not paused (0x6509c4).
                    crate::menu::Action::Pause => {
                        if !scene.st.trig.paused {
                            scene.send(&[0x10]);
                        }
                    }
                    // 0x4c0420: command 0x11 when paused. The command clears the flag; 0x488790(1)'s
                    // real-time adjust is `unpause_game`'s, so pause again for it.
                    crate::menu::Action::Resume => {
                        if scene.st.trig.paused {
                            scene.send(&[0x11]);
                            scene.st.trig.paused = true;
                            scene.unpause_game(true);
                        }
                    }
                    // 0x4c9530 (restart.bin OK): command 0x08 (0x4bfb10) through the command
                    // channel like every command; when it runs the game ends with result 5.
                    crate::menu::Action::Restart => {
                        if replay.is_none() {
                            scene.send(&[8]);
                        }
                    }
                    crate::menu::Action::DropPlayers => {
                        timeout_closed = Some(web_time::Instant::now());
                        if let Some(n) = net.as_mut() {
                            n.drop_waiting();
                        }
                    }
                    // 0x490fe0: the replay vision (0x6d0f18 / 0x57f0b0, all players 0x6d0f1c).
                    // 0x490fe0: 0x0e with the 12 alliances (2 bits each), 0x0d with the vision.
                    crate::menu::Action::Alliance(ally, mask) => {
                        let v = ally.iter().enumerate().fold(0u32, |v, (k, &a)| v | ((a as u32 & 3) << (2 * k)));
                        let mut c = vec![0x0e];
                        c.extend_from_slice(&v.to_le_bytes());
                        scene.st.send_command(&c);
                        let mut c = vec![0x0d];
                        c.extend_from_slice(&mask.to_le_bytes());
                        scene.st.send_command(&c);
                    }
                    crate::menu::Action::ReplayVision(mask, all) => {
                        let Scene { a, st, minimap, .. } = &mut scene;
                        with_data(a, |d| st.set_replay_vision(d, mask, all));
                        minimap.replay_all = all as u32;
                    }
                    _ => {}
                }
            }
            if let Some(au) = audio.as_mut() {
                au.set_volumes(settings.music, settings.digital);
            }
            scene.voices.sound_flags = settings.sound_flags;
            scene.voices.muted = settings.digital == 0;
            if menu.is_none() {
                scene.unpause_game(true);
            }
            if menu.is_none() && menu_paused {
                menu_paused = false;
                if replay.is_some() {
                    scene.st.replay_paused = false;
                }
            }
            // 0x4d97 (paused loop pass) -> 0x4d9460: the click-flash timers keep counting, once
            // per frame time of the speed.
            let ms = if replay.is_some() { bw::triggers::replay_frame_ms(scene.st.replay_speed as usize, scene.st.replay_mult as u32) } else { bw::triggers::FRAME_MS[settings.game_speed.clamp(0, 6) as usize] };
            game_acc += 42;
            for _ in 0..game_acc / ms {
                // A network game does not pause under the menu: its turns keep flowing and
                // the frames step (the sounds of these are dropped).
                match net.as_mut() {
                    Some(n) => drop(n.frame(&mut scene)),
                    None => scene.paused_selection_flash(),
                }
            }
            game_acc %= ms;
            let counter = tick * 42 / 100;
            scene.gamma = settings.gamma;
            scene.ts.cycle.tick(settings.color_cycling); // 0x4d93f0
            compose_with_cursor(&scene, ui.as_ref(), vx, vy, Some((0, counter, cx, cy)), menu.as_ref(), &mut idx, &mut rgb);
            // minifb has no PrintScreen key (VK 0x2c): ScrollLock, its neighbor, stands in.
            if keys_no.contains(&Key::ScrollLock) {
                screenshot(&mut scene, ui.as_ref(), &idx);
            }
            win.present(&rgb, vw as usize, vh as usize)?;
            return Ok(true);
        }
        let mdown = lmb;
        // Buttons (0x4e1a70): pressed at the press point (event 4), act when released at the
        // release point (event 5), each the message's own coordinates.
        let in_rect = |r: Option<(i32, i32, i32, i32)>, (x, y): (i32, i32)| r.is_some_and(|(l, t, r, b)| (l..=r).contains(&x) && (t..=b).contains(&y));
        let up_pos = if mdown { (cx, cy) } else { rel_pos };
        let menu_rect = ui.as_ref().and_then(|u| u.stat_f10.screen_rect(1));
        let menu_clicked = menu_btn_down && !mdown && in_rect(menu_rect, up_pos);
        menu_btn_down = mdown && (menu_btn_down || (in_rect(menu_rect, press_pos) && !lmb_was_down));
        // Alt+M (Local.dll accelerator -0x6385) is 0x4ca500 too.
        let alt_m = keys_no.contains(&Key::M) && (win.is_key_down(Key::LeftAlt) || win.is_key_down(Key::RightAlt));
        if menu_clicked || keys_no.contains(&Key::F10) || alt_m {
            menu = open_menu(&scene, crate::menu::Kind::Game, 0, &mut settings);
            menu_paused = true;
            scene.pause_game();
            if replay.is_some() && !scene.st.replay_paused {
                scene.st.replay_paused = true;
            } else if replay.is_some() {
                menu_paused = false;
            }
            lmb_was_down = mdown;
            return Ok(true);
        }
        if menu_btn_down {
            lmb_was_down = mdown;
        }
        // rez\minimap.bin button 2 (0x4a54f0): terrain on / off, on release over it.
        let terrain_rect = ui.as_ref().and_then(|u| u.minimap.get(2).filter(|c| c.flags & crate::dlg::flag::VISIBLE != 0).and(u.minimap.screen_rect(2)));
        if terrain_btn_down && !mdown && in_rect(terrain_rect, up_pos) {
            let Scene { a, st, minimap, .. } = &mut scene;
            with_data(a, |d| minimap.toggle_terrain(d, st));
        }
        terrain_btn_down = mdown && (terrain_btn_down || (in_rect(terrain_rect, press_pos) && !lmb_was_down));
        if terrain_btn_down {
            lmb_was_down = mdown;
        }
        // rez\minimap.bin button 4 (0x4a54f0 -> 0x4913d0): the replay vision dialog, on release.
        let vision_rect = ui.as_ref().and_then(|u| u.minimap.get(4).filter(|c| c.flags & crate::dlg::flag::VISIBLE != 0).and(u.minimap.screen_rect(4)));
        let vision_clicked = vision_btn_down && !mdown && in_rect(vision_rect, up_pos);
        vision_btn_down = mdown && (vision_btn_down || (in_rect(vision_rect, press_pos) && !lmb_was_down));
        if vision_btn_down {
            lmb_was_down = mdown;
        }
        // 0x47f0e0 (4d98de, after the cursor update): the mouse edges and the keys scroll the
        // screen, or the target of a trigger's screen move (0x47eb70) does. The gates:
        // window active (0x51bfa8), not paused unless multiplayer (0x6509c4 / 0x57f0b4), and
        // outside a target move no box drag (0x66ff5c) or dialog (0x6d1214); a target move
        // ends the box drag (0x46efa0).
        let (ox, oy, scale) = minimap_geom(&scene);
        let down = lmb;
        let clicked = down && !lmb_was_down;
        lmb_was_down = down;
        // Command card: click a button or press its hotkey (enabled buttons only).
        let card = scene.card();
        let mut pressed: Option<bw::buttons::Button> = None;
        // 0x4e1c20 (button types 1 / 2): the button goes down under the mouse (flag
        // 0x40000000, the pressed frame), comes up when the mouse leaves it, and acts when
        // released on it (0x4e19f0, then the click sound through hook 0x6d5eac(2)).
        let slot_at = |x: i32, y: i32| -> Option<usize> {
            (0..9).find(|&i| {
                let (bx, by, br, bb) = ui.as_ref().map_or((0, 0, -1, -1), |u| card_rect(u, i as u16 + 1));
                (bx..=br).contains(&x) && (by..=bb).contains(&y)
            })
        };
        let enabled_at = |(x, y): (i32, i32)| slot_at(x, y).filter(|&i| matches!(card[i], Some((_, true))));
        if clicked {
            card_down = enabled_at(press_pos);
        }
        if down {
            scene.card_held = card_down.filter(|&i| enabled_at((cx, cy)) == Some(i));
        } else {
            if let Some(i) = card_down.take() {
                if enabled_at(rel_pos) == Some(i) {
                    pressed = card[i].map(|(b, _)| b);
                    scene.st.ui_sounds.push(BUTTON_CLICK_SFX);
                }
            }
            scene.card_held = None;
        }
        // The same for the status panel's buttons (0x4e1a70: pressed while held under the
        // mouse, the click on release).
        let stat_at = |(x, y): (i32, i32)| ui.as_ref().and_then(|u| scene.status_button_at(u, x, y));
        let stat_under = stat_at(press_pos);
        if clicked {
            stat_down = stat_under;
        }
        let mut stat_released = false;
        if down {
            scene.stat_held = stat_down.filter(|&i| stat_at((cx, cy)) == Some(i));
        } else {
            if let Some(i) = stat_down.take() {
                stat_released = stat_at(rel_pos) == Some(i);
            }
            scene.stat_held = None;
        }
        let ctrl = win.is_key_down(Key::LeftCtrl) || win.is_key_down(Key::RightCtrl);
        let alt = win.is_key_down(Key::LeftAlt) || win.is_key_down(Key::RightAlt);
        scene.st.key_alt = alt;
        let mut want_menu = None;
        if vision_clicked {
            want_menu = Some(crate::menu::Kind::ReplayVision);
        }
        // Chat line: Enter opens it (0x4f32d0), then the edit control (0x416980) takes the
        // keys; Enter submits and Esc cancels (0x4f36fa).
        let typed_chars: Vec<u32> = typed.borrow_mut().drain(..).collect();
        // 0x4d1d70 WM_CHAR -> 0x418510 -> 0x418220: the typed character, lowercased, is
        // matched against the first byte of each visible, enabled hotkey button of the
        // card (letters, digits, symbols; Ctrl makes control codes, Alt sends no WM_CHAR).
        // Not while the chat edit box has the keys.
        let hot_chars: Vec<u8> = if scene.chat.open || ctrl || alt { Vec::new() } else { typed_chars.iter().filter(|&&c| c < 0x80).map(|&c| (c as u8).to_ascii_lowercase()).collect() };
        // 0x45e9f0 (the portrait dialog's character event): a character of statport.bin's
        // label -10 (" ") moves the screen to 0x57fd34 / 0x57fd38 (0x49c440: 8-pixel steps).
        if hot_chars.contains(&b' ') && menu.is_none() {
            (vx, vy) = (scene.st.alert_pos.0 & !7, scene.st.alert_pos.1 & !7);
        }
        for c in hot_chars {
            if let Some((b, _)) = card.iter().flatten().find(|(b, en)| *en && hotkey(ui.as_ref(), b) == Some(c as char)) {
                pressed = Some(*b);
            }
        }
        let chat_was_open = scene.chat.open;
        let mut chat_keys = Vec::new();
        if scene.chat.open {
            for c in typed_chars {
                scene.chat.char(c as u8);
            }
            for k in keys_rep.clone() {
                match k {
                    Key::Enter | Key::NumPadEnter => {
                        if let crate::chat::Done::Submit(t) = scene.chat.enter() {
                            // 0x4f32d0: the cheat check (single player), then 0x4c0400
                            // sends command 0x12 with the new options.
                            let mut opt = scene.st.game_options;
                            let on = scene.st.template[0x11] == 1;
                            let mut act = crate::chat::Act::default();
                            // 0x4b23e0 returns 0 at once in a multiplayer game (0x57f0b4).
                            if replay.is_none() && !scene.st.multiplayer && crate::chat::cheat(&t, &mut opt, true, on, &mut act) && opt != scene.st.game_options {
                                scene.st.command_cheat_packet(opt);
                            }
                            // 0x4f32d0: in a replay (0x6d0f14) the "/replay " command (0x4de6a0).
                            let mut done = false;
                            if replay.is_some() {
                                done = crate::chat::replay_command(&t, &mut scene.st.trig);
                            }
                            // 0x4f3280 when the line was no /replay command (no cheat matches in multiplayer).
                            if scene.st.multiplayer && !done {
                                scene.chat.send(&scene.st, &t);
                            }
                            // 0x4b2350 -> 0x4a62b0 (0x596904 == 3, 0x6d11e4 Brood War installed, 0x57f1e2 zerg):
                            // Radio Free Zerg on / off, with network.tbl line 0x41 / 0x42 (0x48ccb0: 7 s).
                            if act.radio && scene.local_race() == 0 && a.files.read("rez/gluexpcmpgn.bin").is_ok() {
                                if let (Some(u), Some(au)) = (ui.as_ref(), audio.as_mut()) {
                                    let on = au.music_track() == 0x18;
                                    let text = u.network.get(if on { 0x41 } else { 0x40 }).map_or("", |s| s.split('\0').next().unwrap_or(""));
                                    scene.msgs.error(text.as_bytes(), scene.clock_ms);
                                    au.start_track(&a.files, if on { 1 } else { 0x18 });
                                }
                            }
                            // 0x4b1dc0 in a game: 0x6d11ec = 0, 0x51ce90 = 4 (the game ends; the glue's
                            // first pass starts the mission, `chat::take_jump`).
                            if act.jump {
                                return Ok(false);
                            }
                        }
                    }
                    Key::Escape => scene.chat.close(),
                    k => scene.chat.key(k),
                }
            }
        } else if keys_no.contains(&Key::Enter) && menu.is_none() {
            let c = ["z", "t", "p"][scene.local_race()];
            if let Ok(d) = a.files.read(&format!("rez/{c}textbox.bin")) {
                let shift = win.is_key_down(Key::LeftShift) || win.is_key_down(Key::RightShift);
                scene.chat.open(crate::dlg::Dialog::parse(&d), scene.clock_ms, &scene.st, shift, ctrl);
            }
            chat_keys.push(Key::Enter);
        }
        // 0x4f36c0 / 0x4846b0 (Escape): 0x489da0 skips the trigger cinematic, applied locally
        // (not a command) before the game step. While a trigger paused the game (0x6509c4)
        // the dialog proc takes it even with the chat line open; otherwise the chat's Escape
        // (0x4f32d0) consumes it.
        if keys_no.contains(&Key::Escape) && (!chat_was_open || scene.st.trig.paused) && scene.st.skip_cinematic() {
            if let Some(au) = audio.as_ref() {
                au.stop_files(); // stop_files 0x4015f0
            }
            // 0x68ac4c: the running transmission timer is killed (no 0x45e610 end) and
            // 0x45ec40 (3) ends the talk: the portrait shows the selection's again.
            if scene.trans_left.take().is_some() {
                scene.talk_left = 0;
                scene.talk_unit = None;
            }
            scene.msgs.clear_trigger_text();
        }
        let keys = if scene.chat.open || !chat_keys.is_empty() { Vec::new() } else { keys_no.clone() };
        for k in keys {
            use minifb::Key::*;
            // The number pad's digits come as the same WM_CHAR (no accelerator uses them).
            let pad = [NumPad0, NumPad1, NumPad2, NumPad3, NumPad4, NumPad5, NumPad6, NumPad7, NumPad8, NumPad9].iter().position(|&n| n == k).filter(|_| !ctrl && !alt);
            if let Some(g) = [Key0, Key1, Key2, Key3, Key4, Key5, Key6, Key7, Key8, Key9].iter().position(|&n| n == k).or(pad) {
                // Local.dll accelerators (table 101) and WM_CHAR (0x4846b0): Ctrl sets,
                // Shift adds (command 0x13), Alt centers on the group and selects it
                // (0x4967e0, 0x496b40), the digit alone selects; selecting the same
                // group again within 500 ms centers too (0x4c07b0).
                let g = g as u8;
                let plain = pad.is_some() || !(ctrl || shift || alt);
                // 0x4846e0: the accelerators below the 0x6509c4 gate do nothing while paused;
                // the plain digit is WM_CHAR (0x4846b0 -> 0x496b40), which has no such gate.
                if scene.st.trig.paused && !plain {
                    continue;
                }
                if !plain && (ctrl || shift) {
                    scene.hotkey(if ctrl { 0 } else { 2 }, g, tick * 42, &mut last_group);
                    continue;
                }
                let Some(double) = scene.hotkey(1, g, tick * 42, &mut last_group) else { continue };
                let alt = alt && !plain;
                if alt || double {
                    if let Some(p) = scene.group_centre() {
                        (vx, vy) = p;
                    }
                    last_group.0 = 0xff;
                }
                continue;
            }
            let fkey = [F2, F3, F4].iter().position(|&n| n == k);
            match (k, fkey) {
                // 0x4846e0: below the pause gate (0x6509c4 != 0 returns) F2..F4 and Ctrl/Alt+C do nothing.
                (_, Some(_)) | (C, _) if scene.st.trig.paused && (fkey.is_some() || ctrl || alt) => continue,
                // 0x484360 / 0x484500: Shift+F2..F4 saves the screen, F2..F4 returns.
                (_, Some(i)) if shift => {
                    camera_slots[i] = (vx & !7, vy & !7);
                    continue;
                }
                (_, Some(i)) => {
                    (vx, vy) = camera_slots[i];
                    continue;
                }
                // 0x4e6020 (accelerator -0x639c, when the active unit 0x597248 is set): Ctrl / Alt+C
                // centers on the status unit.
                (C, _) if ctrl || alt => {
                    let u = scene.client_selection().active;
                    if u != bw::list::NIL {
                        let (x, y) = scene.st.unit_sprite_pos(u);
                        (vx, vy) = ((((x as i32) >> 5) - 10) << 5, (((y as i32) >> 5) - 6) << 5);
                    }
                    continue;
                }
                _ => {}
            }
            // 0x4846e0 (first switch, before the pause gate; replays too): 0x4ca350 Help (F1,
            // Alt+H), 0x4c9f60 Alt+O options, 0x4ca330 Ctrl/Alt+X quit; 0x4ca2f0 (Ctrl/Alt+Q)
            // opens the replay's own dialog 0x4c9280 in a replay (not ported: stays off there).
            let menu_kind = match k {
                F1 => Some(crate::menu::Kind::Help),
                H if alt => Some(crate::menu::Kind::Help),
                O if alt => Some(crate::menu::Kind::Options),
                Q if (ctrl || alt) && replay.is_none() => Some(crate::menu::Kind::QuitMission),
                X if ctrl || alt => Some(crate::menu::Kind::Quit),
                // -0x638a / -0x6389: 0x462600 / 0x462100 (their own gates).
                S if alt && crate::menu::Menu::save_opens(&ctx) => Some(crate::menu::Kind::SaveGame),
                L if alt && crate::menu::Menu::load_opens(&ctx) => Some(crate::menu::Kind::LoadGame),
                _ => None,
            };
            if menu_kind.is_some() {
                want_menu = menu_kind;
                continue;
            }
            // 0x4846e0 -0x638b (first switch, so also paused / replays; Local.dll tables 101 / 102
            // entry Ctrl+R, cmd 0x9c75): 0x4bec00 toggles 0x597288 and refills the dialog.
            if k == R && ctrl && !alt && !shift {
                crate::leaderboard::toggle_rows();
                continue;
            }
            if replay.is_none() && !scene.st.trig.paused {
                // 0x4c0480: +/= and -/_ (accelerators -0x6388 / -0x6386, below the pause gate) send
                // command 0x0f (speed) when not multiplayer (0x57f0b4); the command's
                // handler (0x4865d0) sets 0x6cdfd4 for values below 7.
                match k {
                    Equal | NumPadPlus if !scene.st.multiplayer && scene.st.game_speed < 6 => {
                        scene.send(&[0x0f, scene.st.game_speed + 1]);
                        continue;
                    }
                    Minus | NumPadMinus if !scene.st.multiplayer && scene.st.game_speed > 0 => {
                        scene.send(&[0x0f, scene.st.game_speed - 1]);
                        continue;
                    }
                    _ => {}
                }
            }
            // Ctrl+M / Ctrl+S: music / sound off and back (0x4bc320, 0x4bc110).
            if ctrl && k == M {
                (settings.music, saved_music) = if settings.music == 0 { (saved_music, 0) } else { (0, settings.music) };
                continue;
            }
            if ctrl && k == S {
                (settings.digital, saved_digital) = if settings.digital == 0 { (saved_digital, 0) } else { (0, settings.digital) };
                // 0x4bc110 muting stops the playing sounds (0x4bbf50); the volume goes to 0x6d5e3c via set_volumes.
                if let (Some(au), 0) = (audio.as_ref(), settings.digital) {
                    au.stop_sounds();
                }
                continue;
            }
            if let Some(rp) = replay.as_mut() {
                match k {
                    Tab => {
                        let i = rp.players.iter().position(|&p| p == rp.follow.player).map_or(0, |i| (i + 1) % rp.players.len().max(1));
                        rp.follow = Follow { player: rp.players.get(i).copied().unwrap_or(0), focus: None };
                        following = true;
                    }
                    F => following = !following,
                    _ => {}
                }
                continue;
            }
            // Esc leaves targeting / placement, else it is the hotkey of the card's
            // cancel buttons (stat_txt hotkey byte 0x1b).
            if k == Escape && (scene.end_targeting() || scene.placing.is_some()) {
                scene.set_placing(None);
                continue;
            }
            let Some(c) = (k == Escape).then_some('\x1b') else { continue };
            if let Some((b, _)) = card.iter().flatten().find(|(b, en)| *en && hotkey(ui.as_ref(), b) == Some(c)) {
                pressed = Some(*b);
            }
        }
        if (clicked && pressed.is_none() && stat_under.is_none()) || stat_released {
            if stat_released {
                scene.st.ui_sounds.push(BUTTON_CLICK_SFX);
            }
            if let Some(ui) = ui.as_ref() {
                let ctrl = win.is_key_down(Key::LeftCtrl) || win.is_key_down(Key::RightCtrl);
                // The status panel's own clicks at the press point, its buttons' at the release.
                let (x, y) = if stat_released { rel_pos } else { press_pos };
                scene.status_click(ui, x, y, shift, ctrl);
            }
        }
        // A press is tested at its own point (the button may be up and the cursor gone by
        // the tick); a held button at the cursor.
        let lp = if clicked { press_pos } else { (cx, cy) };
        let map_pt = (lp.0 + vx, lp.1 + vy);
        // 0x484380 / 0x484620 -> the mode's handlers: the map takes a click only off the
        // console's opaque pixels (0x4d1140) and inside the map rect 0x5993b0 (640 x 400).
        let on_map = |x: i32, y: i32| (0..400).contains(&y) && ui.as_ref().map_or(y < vh - 120, |u| !u.hud_hit(x, y));
        let on_card = clicked && !on_map(lp.0, lp.1) && !on_minimap_pt(lp.0, lp.1);
        if let Some(btn) = pressed.filter(|b| replay.is_none() || matches!(b.act, 0x4df260 | 0x4df2c0 | 0x4df300)) {
            scene.press(&btn, shift);
        }
        if scene.placing.is_some() {
            scene.check_placement(lp, (vx, vy));
            if clicked && on_map(lp.0, lp.1) && pressed.is_none() {
                scene.build();
                lmb_was_down = true;
                drag_start = None;
                // The press is consumed: its release does not select.
                press_used = true;
            }
        }
        let down = down && scene.placing.is_none();
        let mut targeted = false;
        // 0x488760: the minimap ignores its input while paused (0x6509c4) outside multiplayer.
        let mm_paused = scene.st.trig.paused && !scene.st.multiplayer;
        let mm_blocked = mm_paused && on_minimap_pt(lp.0, lp.1);
        if scene.targeting.is_some() && clicked && pressed.is_none() && !on_card && !mm_blocked {
            // A targeted order given on the minimap goes to that map point; the camera
            // stays (the click does not also scroll it).
            let pt = if on_minimap_pt(lp.0, lp.1) { scene.minimap.screen_to_map(lp.0, lp.1, (ox as i16, (oy - 0x13b) as i16)) } else { map_pt };
            scene.target_click(pt, shift);
            lmb_was_down = true; // the click is consumed; don't start a drag
            drag_start = None;
            targeted = true;
            press_used = true;
        }
        if !down {
            press_used = false;
        }
        let down = down && !targeted && !press_used && scene.targeting.is_none() && pressed.is_none() && !on_card;
        // 0x46ff70 (left button down on the map screen): 0x4d1140 says whether the press is
        // over the console (an opaque pixel of the console bitmap); only a press elsewhere
        // starts the selection box. The press decides until the button is released.
        if !down {
            hud_press = None;
        } else if hud_press.is_none() {
            hud_press = Some(ui.as_ref().is_some_and(|u| u.hud_hit(press_pos.0, press_pos.1)));
        }
        if down && on_minimap_pt(lp.0, lp.1) && drag_start.is_none() {
          let (cx, cy) = lp;
          if mm_blocked {
              // 0x4a5926 / 0x4a59f0: ignored while paused.
          } else if alt && clicked && replay.is_none() {
            // 0x4a53c0: Alt+click sends the minimap ping, command 0x58 with the map point
            // (0x4a3d70), instead of moving the view.
            let (mx, my) = scene.minimap.screen_to_map(cx, cy, (ox as i16, (oy - 0x13b) as i16));
            scene.send(&[0x58, mx as u8, (mx >> 8) as u8, my as u8, (my >> 8) as u8]);
          } else {
            // 0x4a4d20: the cursor less half the screen box (20 x 13 tiles in minimap
            // pixels), as a map point (0x4a3d70), its tile (0x49c440 when it changed).
            let mm = &scene.minimap;
            let d = (mm.scale.max(1) << 1) as i32;
            let (hx, hy) = ((0x14 << mm.shift) / d, (0xd << mm.shift) / d);
            let (mx, my) = mm.screen_to_map(cx - hx, cy - hy, (ox as i16, (oy - 0x13b) as i16));
            vx = (mx >> 5) << 5;
            vy = (my >> 5) << 5;
          }
        } else if down && (drag_start.is_some() || (hud_press == Some(false) && press_pos.1 < 400)) {
            let (sx, sy) = *drag_start.get_or_insert(press_pos);
            scene.drag_box = Some((sx, sy, cx, cy));
        } else if !down {
            if let Some(from) = drag_start.take() {
                let ctrl = win.is_key_down(Key::LeftCtrl) || win.is_key_down(Key::RightCtrl);
                scene.release_select(from, rel_pos, (vx, vy), shift, ctrl, dbl_press);
            }
        }
        // A whole click between two ticks: the press above started the box, the release
        // ends it at the release point.
        if let (Some(to), Some(from)) = (pend_up.take(), drag_start.filter(|_| !l_level)) {
            drag_start = None;
            let ctrl = win.is_key_down(Key::LeftCtrl) || win.is_key_down(Key::RightCtrl);
            scene.release_select(from, to, (vx, vy), shift, ctrl, dbl_press);
        }
        let rdown = rmb;
        // WM_RBUTTONDOWN's own point (0x484620).
        let (rx, ry) = rpress_pos;
        let mm_blocked = mm_paused && on_minimap_pt(rx, ry);
        if rdown && !rmb_was_down && (scene.end_targeting() || scene.placing.is_some()) {
            // Right-click cancels targeting / placement (0x48e310: the highlights go too).
            scene.set_placing(None);
        } else if replay.is_some() {
            // Watching a replay: no commands.
        } else if rdown && !rmb_was_down && on_minimap_pt(rx, ry) {
            if !mm_blocked {
                scene.right_click(((rx - ox) * scale, (ry - oy) * scale), shift);
            }
        } else if rdown && !rmb_was_down && on_map(rx, ry) {
            scene.map_right_click((rx + vx, ry + vy), shift);
        } else if rdown && !rmb_was_down {
            // 0x484620 (the console rect 0x5136cc) / 0x4bd4d0 (elsewhere off the map): the
            // card goes back to the unit's own set (0x68c1c8 = 0xe4, 0x4599a0).
            scene.card_menu = None;
        }
        rmb_was_down = rdown;
        if let Some(kind) = want_menu {
            // 0x4f57a0 (in a game): placement (0x48e310) and targeting (0x48ca10) end first.
            scene.set_placing(None);
            scene.end_targeting();
            menu = open_menu(&scene, kind, 0, &mut settings);
            if let Some(m) = menu.as_mut().filter(|m| m.kind == crate::menu::Kind::ReplayVision) {
                scene.init_vision_menu(m, scene.st.replay);
            }
            menu_paused = menu.is_some();
            if menu_paused {
                scene.pause_game();
            }
        }
        vx = vx.clamp(0, (mw - vw).max(0));
        vy = vy.clamp(0, (mh - 384 + 8).max(0)); // 0x6284b0 (0x49bb90): (map height - 12 tiles) * 32 + 8
        // 0x57f1d0: the screen position in tiles.
        scene.st.screen_tile = ((vx.max(0) / 32) as u16, (vy.max(0) / 32) as u16);
        // Replay speed: game frames per window tick (42 ms) at the chosen speed and
        // multiplier (0x4ff90c: ms per frame by speed); paused: none.
        let steps = if replay.is_some() {
            if scene.st.replay_paused {
                0
            } else {
                // 0x4deb90 (replay): the frame time is the table entry divided by the multiplier.
                replay_acc += 42;
                let ms = bw::triggers::replay_frame_ms(scene.st.replay_speed as usize, scene.st.replay_mult as u32);
                let n = replay_acc / ms;
                replay_acc %= ms;
                n
            }
        } else {
            // The game speed (0x6cdfd4) picks the ms per frame (0x5124d8).
            // Network games run on the clock: a slow pass (a browser drawing at 17 passes a
            // second) runs the frames it missed, else the peers wait on this one (at most 8).
            game_acc += if net.is_some() { (last_pass.elapsed().as_millis() as u32).clamp(42, 336) } else { 42 };
            last_pass = web_time::Instant::now();
            // 0x6cdfd4 is both the setting and what command 0x0f sets.
            settings.game_speed = scene.st.game_speed as i16;
            let ms = bw::triggers::FRAME_MS[settings.game_speed.clamp(0, 6) as usize];
            let n = game_acc / ms;
            game_acc %= ms;
            n
        };
        if let Some(rp) = replay.as_mut().filter(|_| steps > 0) {
            rp.commands(&mut scene);
            // The viewer's own selection stays (the replay's select commands only change
            // the players' 0x6284e8 rows), so clicking selects any unit, minerals too.
            scene.local = rp.follow.player;
            if following {
                (vx, vy) = rp.camera_step((vx, vy), vw, vh - 120);
                vx = vx.clamp(0, (mw - vw).max(0));
                vy = vy.clamp(0, (mh - 384 + 8).max(0));
            }
        }
        let steps = win.cap_steps(steps, scene.st.frame);
        let mut sounds = Vec::new();
        for k in 0..steps {
            if let Some(n) = net.as_mut() {
                // Phase 3b: the session replaces turn_tick + step (a stall steps nothing).
                sounds.extend(n.frame(&mut scene).unwrap_or_default());
                continue;
            }
            if replay.is_none() {
                scene.turn_tick();
            }
            if k > 0 {
                if let Some(rp) = replay.as_mut() {
                    rp.commands(&mut scene);
                }
            }
            sounds.extend(scene.step());
        }
        // 0x4bfb10 (command 0x08) cleared the game loop flag 0x6d11ec: the game ends with the
        // result 0x51ce90 = 5, which 0x4e0710 follows with write_last_replay and the glue's
        // state 5 (the mission starts again, `take_restart`).
        if scene.st.game_restart {
            scene.write_last_replay();
            RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
            return Ok(false);
        }
        // 0x4615b0 / 0x461640: the victory / defeat dialog. 0x48e310 / 0x48ca10 end placement
        // and targeting; 0x4f57a0 opens it and pauses (0x488790).
        let end_kind = std::mem::take(&mut scene.st.trig.end_request);
        if end_kind != 0 {
            scene.set_placing(None);
            scene.end_targeting();
            let kind = if end_kind == 2 { crate::menu::Kind::Defeat } else { crate::menu::Kind::Victory };
            menu = open_menu(&scene, kind, 0, &mut settings);
            menu_paused = menu.is_some();
            if menu_paused {
                scene.pause_game();
            }
        }
        // 0x4c6990 / 0x4c6940 (trigger actions): unit speech muted / unmuted.
        for mute in std::mem::take(&mut scene.st.speech_mute) {
            if let Some(au) = audio.as_mut() {
                if mute {
                    au.mute_unit_speech();
                } else {
                    au.unmute_unit_speech();
                }
            }
        }
        for (id, x, y) in sounds {
            if let Some(au) = audio.as_ref() {
                if let Some((v, pan)) = position_sound(&scene, a.dat(), au.speech_muted(), settings.digital, id, x, y, vx, vy) {
                    au.play_pan(&a.files, a.dat(), id, v as i32, pan, None);
                }
            }
        }
        // 0x48ed50: speech and building sounds only with their sound option on.
        for (id, bit, u, base) in std::mem::take(&mut scene.st.speech) {
            if let Some(au) = audio.as_ref().filter(|_| bit == 0 || settings.sound_flags & bit != 0) {
                if let Some((v, pan)) = unit_sound(&scene, a.dat(), au.speech_muted(), settings.digital, id, u, base, vx, vy) {
                    au.play_pan(&a.files, a.dat(), id, v as i32, pan, (u != NIL).then_some(u));
                }
            }
        }
        // 0x48ed50 from the sim (vision gate passed in State::unit_sound): distance volume
        // and pan at the unit's sprite, at least the call's minimum and the sfxdata one.
        for (id, u, min, x, y) in std::mem::take(&mut scene.st.unit_sounds) {
            if let (Some(au), true) = (audio.as_ref(), settings.digital != 0) {
                let m = a.dat().sfxdata.volume.get(id as usize).copied().unwrap_or(0) as i32;
                let (d, pan) = if u == NIL { (99, 0) } else { (sound_distance_volume(x as i32, y as i32, vx, vy), sound_pan(x as i32, vx)) };
                let v = min.max(d).max(m);
                if v > 10 {
                    au.play_pan(&a.files, a.dat(), id, v, pan, (u != NIL).then_some(u));
                }
            }
        }
        // 0x4c77d0 -> 0x4bc490: the trigger's wav from the scenario archive, or a campaign
        // mission's directory (as the briefing's 0x427fa0; a replay embeds only the chk, so
        // there is none then).
        for id in std::mem::take(&mut scene.st.trigger_wavs) {
            let name = scene.chk.string_bytes(id).map(|b| String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned());
            let (Some(au), Some(n)) = (audio.as_ref(), name) else { continue };
            let data = match (a.map_mpq.as_ref(), a.map_dir.as_ref()) {
                (Some(m), _) => m.read(&n).ok(),
                (None, Some(dir)) => a.files.read(&format!("{dir}\\{n}")).ok(),
                _ => None,
            };
            if let Some(d) = data {
                au.play_file(d);
            }
        }
        for id in std::mem::take(&mut scene.st.ui_sounds) {
            if let Some(au) = audio.as_ref() {
                au.play(&a.files, a.dat(), id, 1.0);
            }
        }
        // 0x4c6de0 -> 0x47eb70: the trigger's screen move, then its wait ends (0x4894a0).
        // The screen then scrolls to it over the next passes (0x47f0e0, above). ponytail: the
        // position is snapped to a multiple of 8 first so the target is reachable by 8 px steps.
        if let Some((x, y)) = scene.st.center_view.take() {
            (vx, vy) = (vx & !7, vy & !7);
            scene.scroll_to(x, y);
        }
        // 0x47eb30 (the action's second pass): the scroll-to mode ends (the original also
        // puts the mouse back to the screen center, which scbw cannot).
        if std::mem::take(&mut scene.st.center_view_end) {
            scene.scroll.target = None;
        }
        if let Some(au) = audio.as_mut() {
            au.music_check(&a.files); // 0x4d1d05 -> 0x4a6250
        }
        if let Some(u) = ui.as_ref() {
            scene.portrait_tick(u, 42, settings.portraits);
            scene.text_tick(u, 42, settings.sound_flags & 0x400 != 0);
            scene.run_minimap_timers();
        }
        let kind = scene.cursor_kind(ui.as_ref(), cx, cy, vx, vy, drag_start.is_some());
        let counter = tick * 42 / 100;
        scene.gamma = settings.gamma;
        scene.ts.cycle.tick(settings.color_cycling); // 0x4d93f0
        compose_with_cursor(&scene, ui.as_ref(), vx, vy, Some((kind, counter, cx, cy)), None, &mut idx, &mut rgb);
        win.present(&rgb, vw as usize, vh as usize)?;
        Ok(true)
    })
}

/// 0x48e8d0: sound volume by distance of map point (x, y) from the 640x400 screen at
/// (left, top): 99 on screen, falling 99 per 512 px (Manhattan overshoot), at least 0.
fn sound_distance_volume(x: i32, y: i32, left: i32, top: i32) -> i32 {
    let mut d = 0;
    if x < left {
        d = left - x;
    } else if left + 0x280 < x {
        d = x - left - 0x280;
    }
    if y < top {
        d += top - y;
    } else if top + 400 < y {
        d += y - top - 400;
    }
    (99 - (d * 99 >> 9)).max(0)
}

/// 0x48e850: DirectSound pan for map x: tile distance from the screen's tile x + 10
/// bucketed to hundredths of a dB, negative left of it.
fn sound_pan(x: i32, left: i32) -> i32 {
    let dx = (x >> 5) - (left >> 5) - 10;
    let m = match dx.abs() {
        0..=2 => 0,
        3..=5 => 100,
        6..=10 => 300,
        11..=20 => 600,
        21..=40 => 1000,
        41..=80 => 5000,
        _ => 10000,
    };
    if dx < 0 { -m } else { m }
}

/// 0x48ec10: a sound id at map point (x, y) with the screen at (left, top): the volume
/// (base 0, distance volume, sfxdata.dat minimum; played above 10) and pan, or None
/// when the sound is dropped (id 0, digital volume 0, outside the map or unseen).
/// `muted` (0x64086c, unit speech muted by a trigger) divides the volume by 5.
fn position_sound(scene: &Scene, dat: &Dat, muted: bool, digital: i16, id: u16, x: i32, y: i32, left: i32, top: i32) -> Option<(u32, i32)> {
    if id == 0 || digital == 0 || !scene.st.sound_audible(x, y) {
        return None;
    }
    let m = dat.sfxdata.volume.get(id as usize).copied().unwrap_or(0) as i32;
    let mut v = sound_distance_volume(x, y, left, top).max(m);
    if muted {
        v /= 5;
    }
    (v > 10).then(|| (v as u32, sound_pan(x, left)))
}

/// 0x48ed50: a sound `id` spoken by unit `u` (NIL: none, full volume, no pan) with base
/// volume `base`, the screen at left `left`: the volume and pan, or None when dropped (id 0,
/// digital volume 0, the unit unseen by the local player, volume <= 10). The caller checks
/// the option flag.
/// `muted` (0x64086c) divides the volume by 5.
fn unit_sound(scene: &Scene, dat: &Dat, muted: bool, digital: i16, id: u16, u: u32, base: i32, left: i32, top: i32) -> Option<(u32, i32)> {
    if id == 0 || digital == 0 {
        return None;
    }
    let st = &scene.st;
    let m = dat.sfxdata.volume.get(id as usize).copied().unwrap_or(0) as i32;
    let (mut v, mut pan) = (99, 0);
    if u != NIL {
        let sp = &st.sprites[st.units[u as usize].sprite as usize];
        if (st.replay || !st.is_local_unit(u)) && sp.visibility & st.local_vision_mask == 0 {
            return None;
        }
        v = sound_distance_volume(sp.x as i32, sp.y as i32, left, top);
        pan = sound_pan(sp.x as i32, left);
    }
    v = base.max(v).max(m);
    if muted {
        v /= 5;
    }
    (v > 10).then(|| (v as u32, pan))
}

/// 0x4c9de0: the mission objectives: network.tbl lines for the built-in game types
/// (template +8; greed by its resource goal, 0x4c9030), else the map string the local
/// player's objectives trigger set (0x58d6c4).
pub fn objectives_text(scene: &Scene, ui: &crate::ui::Ui) -> String {
    let t = &scene.st.template;
    let net = |i: usize| ui.network.get(i).map_or(String::new(), |s| s.split('\0').next().unwrap_or("").to_string());
    match t[8] {
        4 => net(0x7a),
        3 => match u32::from_le_bytes([t[4], t[5], t[6], t[7]]) {
            0x9c4 => net(0x75),
            5000 => net(0x76),
            0x1d4c => net(0x77),
            10000 => net(0x78),
            _ => String::new(),
        },
        1 | 7 => net(0x74),
        6 => net(0x79),
        5 => net(0x7b),
        _ => {
            let id = scene.st.trig.objectives[scene.local_player() as usize & 7];
            if id == 0 { String::new() } else { scene.chk.string(id as u16).unwrap_or_default() }
        }
    }
}

/// Width of text with tfontgam color codes (bytes below 0x20 draw nothing).
fn coded_width(ui: &crate::ui::Ui, s: &str) -> i32 {
    ui.font.width(&s.chars().filter(|c| *c >= ' ').collect::<String>())
}

/// Left-aligned text with color codes (0x4202b0, default color 2).
fn draw_coded(ui: &crate::ui::Ui, s: &str, x: i32, y: i32, out: &mut [u8], w: i32, h: i32) {
    let o = crate::ui::TextOpts::new();
    ui.font.draw_text(s, x, y, 2, &o, crate::ui::TextDst { rows: &ui.text_colors, out, w, h });
}

/// 0x4e5640 (statres.bin's timer) and its controls' draw 0x4e5460: from the right, the
/// supply of each race with supply (icons.grp 4..6, "used/available" halved, used in
/// color 6 when over), gas (1 + race) and minerals (0). The shown amounts step toward
/// the real ones by 1/16 of the difference (0x4e52e0). A replay shows the first
/// selected unit's owner, nothing for none or neutral.
/// 0x488900: supplies available, min(provided, cap) (inline here).
/// 0x4e52e0: the counter step (inline here). 0x4e5590 / 0x4e5600: the countdown timer in
/// control -10 (`Trig::countdown_text`, set by 0x489cc0's second tick).
/// 0x4e51c0 (+ 0x4e1d20, the color fill) is the bar of control 6, drawn by 0x4e5460 only
/// when it is shown; 0x4e57d0, its only caller (0x4e58fe), hides it, so it never draws.
fn draw_resources(scene: &Scene, ui: &crate::ui::Ui, out: &mut [u8]) {
    let (w, h) = (SCREEN_W, SCREEN_H);
    let st = &scene.st;
    let mut jump = false;
    let owner = if st.replay {
        let owner = scene.st.selected.first().map(|&u| st.units[u as usize].player).filter(|&p| p != 11);
        if owner.is_none() {
            ui.res_shown.set((ui.res_shown.get().0, ui.res_shown.get().1, 0xff));
        }
        jump = owner.is_some_and(|p| ui.res_shown.get().2 != p);
        owner
    } else {
        Some(scene.local_player())
    };
    // (control id, icons.grp frame, text); a replay without an owner leaves controls 1..5 hidden.
    let mut items: Vec<(i16, u16, String)> = Vec::new();
    if let Some(p) = owner.map(|p| p as usize) {
        let pl = &st.players;
        let mut n = 1i16;
        for race in 0..3 {
            // 0x488900: available = min(provided, cap).
            let avail = pl.supply_provided[race][p].min(pl.supply_max[race][p]);
            if avail as u16 != 0 {
                let (used, avail) = ((pl.supply_used[race][p] as u16 as u32 + 1) / 2, (avail as u16 as u32 + 1) / 2);
                items.push((n, 4 + race as u16, format!("{}{used}\x01/{avail}", if avail < used { '\x06' } else { '\x07' })));
                n += 1;
            }
        }
        // 0x4e52e0: the counters (0x68c22c gas, 0x68c230 minerals): a shown counter steps
        // toward the real amount by 1/16 of the difference plus 1 (rounded away from zero;
        // at once after a change of the shown player), and the control takes its frame and
        // text (inline here).
        // ponytail: one step per drawn frame; the original's dialog timer runs every 20 ms
        // (0x416090), add a real-time step count when it matters.
        let step = |shown: i32, real: i32| {
            let d = real - shown;
            if d == 0 || jump { real } else { shown + ((d + (d >> 31 & 0xf)) >> 4) + if d > 0 { 1 } else { -1 } }
        };
        let (m0, g0, _) = ui.res_shown.get();
        let (m, g) = (step(m0, pl.minerals[p] as i32), step(g0, pl.gas[p] as i32));
        ui.res_shown.set((m, g, p as u8));
        items.push((n, 1 + scene.local_race() as u16, g.to_string()));
        items.push((n + 1, 0, m.to_string()));
    }
    // 0x4e5590 / 0x4e5600: the countdown timer, control -10 (frame 0 from 0x4e5870).
    if let Some(t) = &st.trig.countdown_text {
        items.push((-10, 0, t.clone()));
    }
    let o = crate::ui::TextOpts { flags: 0x21, ..crate::ui::TextOpts::new() };
    for (id, icon, text) in items {
        let Some(r) = ui.statres.screen_rect(id) else { continue };
        let Some(f) = ui.icons.frame(icon as usize) else { continue };
        blit_frame(&ui.icons, icon as usize, r.0, r.1 + (r.3 - r.1 + 1 - f.h) / 2, f.w, f.h, None, out, w, h);
        let o = crate::ui::TextOpts { clip: r, ..o };
        ui.font.draw_text(&text, r.0 + f.w + 2, r.1, 7, &o, crate::ui::TextDst { rows: &ui.text_colors, out, w, h });
    }
}

/// 0x481510: a tooltip (callers 0x4576a0 / 0x457ce0 reach it through 0x457350, which places
/// it at control field +6 and +8 plus the parent dialog's offsets, i.e. the control's
/// screen (right, top) as the callers pass here; `this` there is a dialog control, not a
/// unit): `text` (font8, color 2, no line gap) on the black box of its
/// extent, outlined in interface color 0x10, its top-left at (x, y) kept on screen.
/// 0x457350: the tooltip placed at a control's screen (right, top) (inline at the callers).
fn tooltip(ui: &crate::ui::Ui, text: &str, x: i32, y: i32, out: &mut [u8], w: i32, h: i32) {
    let colors = ui.skin.colors.get();
    let mut buf = vec![colors[0xf]; (w * h) as usize];
    let o = crate::ui::TextOpts { flags: 0x11, line_gap: 0, clip: (2, 0, w - 1, h - 1), ..crate::ui::TextOpts::new() };
    let e = ui.skin.fonts[0].draw_text(text, 2, 0, 2, &o, crate::ui::TextDst { rows: &ui.text_colors, out: &mut buf, w, h });
    let (bw, bh) = (e.r - e.l + 1, e.b - e.t + 1);
    let x = x.max(0).min(0x27f - (bw - 1));
    let y = y.max(0).min(0x1df - (bh - 1));
    for yy in 0..bh {
        for xx in 0..bw {
            let edge = xx == 0 || yy == 0 || xx == bw - 1 || yy == bh - 1;
            // 0x4e1c70 frames the buffer from its origin, not from the text's extent.
            let c = if edge { colors[0x10] } else { buf[(yy * w + xx) as usize] };
            if (0..w).contains(&(x + xx)) && (0..h).contains(&(y + yy)) {
                out[((y + yy) * w + x + xx) as usize] = c;
            }
        }
    }
}

thread_local! {
    /// 0x6d11b4 / 0x6d11b8 (never reset: the phase carries over to the next pause).
    static PAUSE_BLINK: std::cell::Cell<(bool, Option<web_time::Instant>)> = const { std::cell::Cell::new((false, None)) };
}

/// 0x4deed0's pause blink step; whether "Paused" shows.
fn pause_blink() -> bool {
    PAUSE_BLINK.with(|c| {
        let (mut on, last) = c.get();
        let now = web_time::Instant::now();
        // 0x6d11b8 starts at 0: the first paused pass flips at once.
        if last.is_none_or(|t| now.duration_since(t).as_millis() > 600) {
            on = !on;
            c.set((on, Some(now)));
        }
        on
    })
}

/// 0x427a80: the replay panel in the command card dialog (statbtnn.bin): "Replay
/// Progress" (-45), progress (10), elapsed time (-46) and speed (-47).
fn draw_replay_panel(scene: &Scene, ui: &crate::ui::Ui, out: &mut [u8], w: i32, h: i32) {
    let st = &scene.st;
    let dlg = &ui.statbtn;
    let glu = |i: usize| ui.glu_all.get(i.wrapping_sub(1)).map_or(String::new(), |s| s.split('\0').next().unwrap_or("").to_string());
    let stat = |i: usize| ui.stat_txt.get(i.wrapping_sub(1)).map_or(String::new(), |s| s.split('\0').next().unwrap_or("").to_string());
    let mut s = crate::dlg::Surf { px: out, w, h };
    let label = |id: i16, text: &str, s: &mut crate::dlg::Surf| {
        if let Some(c) = dlg.get(id) {
            let mut c = c.clone();
            c.text = text.as_bytes().to_vec();
            ui.skin.draw_ctl(&c, dlg.abs(&c), s);
        }
    };
    label(-45, &format!("\x03{}", stat(0x609)), &mut s);
    if let Some((l, t, r, _)) = dlg.screen_rect(10) {
        let pct = (st.frame * 100).checked_div(st.replay_frames).unwrap_or(0).min(100) as i32;
        // 0x456b40 (0x41d260: opaque copies).
        crate::ui::blit_opaque_w(&ui.pbar_empty, l, t, r - l + 1, s.px, w, h);
        crate::ui::blit_opaque_w(&ui.pbar_full, l, t, (r - l + 1) * pct / 100, s.px, w, h);
    }
    let ms = bw::triggers::FRAME_MS[st.replay_speed.min(6) as usize] as u64;
    let secs = ms * st.frame as u64 / 1000;
    let time = if secs / 3600 == 0 { format!("{:02}:{:02}", secs / 60 % 60, secs % 60) } else { format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60) };
    label(-46, &glu(0x10).replace("%s", &time), &mut s);
    let mult = if st.replay_mult > 1 { format!(" {} {}", if st.replay_speed > 2 { "x" } else { "/" }, st.replay_mult) } else { String::new() };
    // 0x4deed0: while paused (0x6d11b0) 0x6d11b4 flips once more than 600 ms (real time,
    // 0x6d11b8) passed since the last flip; "Paused" shows only while it is set (0x427a80).
    let speed = if st.replay_paused { if pause_blink() { stat(0x60a) } else { String::new() } } else { format!("{} {}{}", glu(0x5d), glu(st.replay_speed as usize + 0x55), mult) };
    label(-47, &speed, &mut s);
}

#[test]
fn left_edges_double_click() {
    let mut e = LeftEdges::default();
    assert_eq!(e.poll(true, (10, 10), 0), Some(true));
    assert_eq!(e.poll(true, (10, 10), 16), None);
    assert_eq!(e.poll(false, (10, 10), 80), Some(false));
    assert_eq!(e.poll(true, (12, 9), 300), Some(true));
    assert!(e.dbl && e.press == Some((10, 10)));
    e.poll(false, (12, 9), 350);
    e.poll(true, (12, 9), 400); // a third press is not another double click
    assert!(!e.dbl);
    e.poll(false, (12, 9), 450);
    e.poll(true, (12, 9), 1000);
    assert!(!e.dbl);
}
