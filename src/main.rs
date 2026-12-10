#![allow(dead_code)] // dat fields are consumed incrementally as game systems land

mod audio;
mod blast;
mod chat;
mod bw;
mod campaign;
mod saveload;
mod registry;
mod setup;
mod storage;
mod storm;
mod dat;
mod dlg;
mod script;
mod scrollbar;
mod menu;
mod msgs;
mod smk;
mod portrait;
mod fog;
mod screen;
mod game;
mod glue;
mod installer;
mod grid;
mod grp;
mod hpbar;
mod leaderboard;
mod iscript;
mod map;
mod mpq;
mod replay;
mod rbtest;
mod net;
mod replay_rec;
mod statcmd;
mod statdata;
mod palette;
mod parallax;
mod ui;
mod view;
mod voices;
#[cfg(all(target_arch = "wasm32", not(target_os = "wasi")))]
mod web;

use std::path::PathBuf;

fn install_dir() -> PathBuf {
    std::env::var_os("SCBW_INSTALL").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join("Downloads/StarCraft-BroodWar_1.16.1")
    })
}

// The browser build starts from web::start instead.
#[cfg(all(target_arch = "wasm32", not(target_os = "wasi")))]
fn main() {}

#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
fn main() -> std::io::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // 0x4da8a0: the command line's "nosound" (DAT_006d11d0) skips the sound init 0x4bcb70; here
    // `Audio::open` is off (SCBW_MUTE). "ddemulate" (DAT_006d5dfc, DirectDraw emulation) has no
    // counterpart: the renderer is software.
    if let Some(i) = args.iter().position(|a| a.eq_ignore_ascii_case("nosound")) {
        args.remove(i);
        // SAFETY: single-threaded start, before any thread or audio device exists.
        unsafe { std::env::set_var("SCBW_MUTE", "1") };
    }
    if args.first().map(String::as_str) == Some("mpqls") {
        let m = mpq::Mpq::open(args[1].as_ref())?;
        let list = m.read("(listfile)")?;
        print!("{}", String::from_utf8_lossy(&list));
        return Ok(());
    }
    // installer [--short] <installer.exe> <dir>: a game directory from Blizzard's free
    // installer (`installer.rs`); --short: DOS 8.3 names.
    if args.first().map(String::as_str) == Some("installer") {
        let short = args.iter().any(|a| a == "--short");
        let rest: Vec<&String> = args[1..].iter().filter(|a| *a != "--short").collect();
        let [exe, dir] = rest[..] else {
            return Err(std::io::Error::other("usage: scbw installer [--short] <SC Classic Installer.exe> <game dir>"));
        };
        return installer::run(exe.as_ref(), dir.as_ref(), short);
    }
    if args.first().map(String::as_str) == Some("mpqx") {
        let m = mpq::Mpq::open(args[1].as_ref())?;
        std::fs::write(&args[3], m.read(&args[2])?)?;
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("rep") {
        let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
        let h = &r.header;
        println!("map {:?} {}x{}, {} frames, title {:?}, host {:?}, start time {}", h.map_name, h.map_width, h.map_height, h.frames, h.title, h.host, h.start_time);
        println!("seed {:#x}, game type {} / {}", h.start_time, h.game_type, h.sub_type);
        if std::env::var_os("REPHDR").is_some() {
            for (i, c) in h.raw.chunks(16).enumerate() {
                println!("  {:03x}: {}", i * 16, c.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "));
            }
        }
        for (i, s) in h.slots.iter().enumerate().filter(|(_, s)| !s.name.is_empty()) {
            println!("  player {i}: id {} storm {} type {} race {} team {} {:?}", s.slot_id, s.player_id, s.kind, s.race, s.team, s.name);
        }
        let mut hist = std::collections::BTreeMap::new();
        let mut by_player = std::collections::BTreeMap::new();
        for c in &r.commands {
            *hist.entry(c.data[0]).or_insert(0) += 1;
            *by_player.entry(c.player).or_insert(0) += 1;
        }
        println!("commands by player: {by_player:?}");
        println!("{} commands, by id: {:x?}", r.commands.len(), hist);
        for c in r.commands.iter().filter(|c| c.data.first() == Some(&0x5c)) {
            let t = c.data.get(2..).unwrap_or(&[]);
            println!("chat f{} from {}: {}", c.frame, c.data.get(1).unwrap_or(&0), String::from_utf8_lossy(&t[..t.iter().position(|&b| b == 0).unwrap_or(t.len())]));
        }
        println!("chk {} bytes, tileset {}", r.chk.len(), map::Chk::parse(&r.chk).tileset());
        return Ok(());
    }
    let files = storage::Storage::open(&install_dir())?;
    match args.first().map(String::as_str) {
        Some("extract") => {
            let data = files.read(&args[1])?;
            std::fs::write(&args[2], data)?;
        }
        // extractmap <rep>... <dir>: each replay's embedded scenario.chk as a map archive
        // <dir>/<map name>.scx (.scm for a VER below 0xcd); identical maps are written once,
        // a different map under a taken name gets its CRC appended.
        Some("extractmap") => {
            let (reps, dir) = args[1..].split_at(args.len() - 2);
            let dir = PathBuf::from(&dir[0]);
            std::fs::create_dir_all(&dir)?;
            let (mut new, mut same) = (0, 0);
            for path in reps {
                let r = match std::fs::read(path).and_then(|d| replay::Replay::parse(&d)) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("{path}: {e}");
                        continue;
                    }
                };
                let chk = &r.chk;
                let ver = map_ver(chk);
                let ext = if ver >= 0xcd { "scx" } else { "scm" };
                let name: String = r.header.map_name.chars().filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c)).collect();
                let name = if name.trim().is_empty() { "unnamed".to_string() } else { name.trim().to_string() };
                let crc = chk.iter().fold(0x811c_9dc5u32, |h, &b| (h ^ b as u32).wrapping_mul(0x0100_0193));
                let a = mpq::write(&[("staredit\\scenario.chk", chk), ("(listfile)", b"staredit\\scenario.chk\r\n")]);
                let mut out = dir.join(format!("{name}.{ext}"));
                if let Ok(old) = std::fs::read(&out) {
                    if mpq::Mpq::new(old).and_then(|m| m.read("staredit\\scenario.chk")).is_ok_and(|c| &c == chk) {
                        same += 1;
                        continue;
                    }
                    out = dir.join(format!("{name} {crc:08x}.{ext}"));
                    if out.exists() {
                        same += 1;
                        continue;
                    }
                }
                std::fs::write(&out, a)?;
                new += 1;
            }
            println!("{new} maps written, {same} already there");
        }
        Some("dat") => {
            let dat = dat::Dat::load(&files)?;
            let names = dat::parse_tbl(&files.read("rez/stat_txt.tbl")?);
            let u = &dat.units;
            for id in 0..dat::Units::COUNT {
                println!(
                    "{id:3} {:32} hp={:4} min={:3} gas={:3} gw={:3} flingy={:3} sprite={}",
                    names.get(id).map_or("", String::as_str),
                    u.hit_points[id] >> 8,
                    u.mineral_cost[id],
                    u.gas_cost[id],
                    u.ground_weapon[id],
                    u.flingy[id],
                    dat.flingy.sprite[u.flingy[id] as usize],
                );
            }
        }
        Some("bwsim") => {
            // Faithful-engine harness: SCBW_UNITS="type,x,y,player;..." SCBW_MOVE="x,y" bwsim <frames>
            let l = bw::load::Loaded::load(&files)?;
            let g = |i: u16| l.grp_size(i);
            let d = bw::load::data(&l, &g);
            let chk = std::env::var("SCBW_MAP").ok().map(|p| load_chk(&p)).transpose()?;
            let dims = chk.as_ref().map_or((64, 64), |c| c.dims());
            let mut st = bw::State::new(dims, 0, 1700);
            st.search.init(&d);
            st.init_tech_defaults(&d);
            st.init_acquisition_ranges(&d);
            st.init_psi(&l.psi_grp);
            st.init_thingies(&d);
            if let Some(chk) = &chk {
                let name = map::TILESETS[chk.tileset()];
                let vf4 = files.read(&format!("tileset/{name}.vf4"))?;
                let ts = bw::map::TilesetData {
                    vf4: vf4.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
                    cv5: files.read(&format!("tileset/{name}.cv5"))?,
                };
                let (w, h) = chk.dims();
                let ok = st.load_terrain(&ts, w as u16, h as u16, &chk.mtxm());
                println!("map {w}x{h}: {} regions (ok {ok})", st.sai.region_count);
                for doodads in chk.sections(b"THG2") {
                    st.chk_doodads(&d, doodads, Default::default());
                }
                for units in chk.sections(b"UNIT") {
                    st.chk_units(&d, units, Default::default());
                    println!("map units: {}", st.unit_count);
                }
            }
            st.player_types = [2; 12];
            st.init_alliances(Default::default());
            // 0x4eee00 order: the AI's player data before the starting money.
            st.init_player_ai();
            for p in 0..8 {
                st.players.minerals[p] = 10000;
                st.players.gas[p] = 10000;
            }
            if let Ok(m) = std::env::var("SCBW_MELEE") {
                // "race,race,...": those players start a melee game (0x49da40, mode 2).
                let races: Vec<u8> = m.split(',').filter_map(|r| r.parse().ok()).collect();
                for p in 0..8 {
                    st.player_types[p] = if p < races.len() { 2 } else { 0 };
                    st.player_races[p] = races.get(p).copied().unwrap_or(0);
                }
                st.rng.enabled = true;
                st.melee_start_units(&d, 2);
                st.rng.enabled = false;
                if std::env::var("SCBW_RNGDBG").is_ok() {
                    let sites: Vec<_> = st.rng.per_site.iter().enumerate().filter(|(_, c)| **c != 0).collect();
                    eprintln!("melee rng sites {sites:?} total {}", st.rng.total);
                }
            }
            // SCBW_AI "p,p,...": those players are computers running their race's melee
            // script (0x437a70(1), 0x4ab230).
            if let Ok(a) = std::env::var("SCBW_AI") {
                for p in a.split(',').filter_map(|p| p.parse::<usize>().ok()) {
                    st.player_types[p] = 1;
                }
                st.init_ai_regions();
                st.init_resource_areas(&d);
                st.template[0xe] = 1;
                st.template[0xc] = 2;
                st.start_game_type_ai(&d);
            }
            let mut made = Vec::new();
            for e in std::env::var("SCBW_UNITS").unwrap_or("0,320,320,0".into()).split(';').filter(|e| !e.is_empty()) {
                let v: Vec<i32> = e.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                if let [t, x, y, p] = v[..] {
                    st.rng.enabled = true;
                    let u = st.create_unit(&d, t as u16, x as i16, y as i16, p as u8);
                    if let Some(u) = u {
                        st.finish_unit_pre(&d, u);
                        if st.place_unit(&d, u) {
                            st.finish_unit_post(&d, u);
                        }
                        made.push(u);
                    }
                    st.rng.enabled = false;
                    println!("create {t} at ({x},{y}) p{p} -> {u:?}");
                }
            }
            // 0x4d9950 -> 0x4d9530: the game steps twice before the frame loop counts.
            // 0x4d9950 first sets the 100-frame counter 0x51ce98 to 1, so the first step is a
            // 100th frame (vision reset) and the resets come every 100 steps from there.
            st.counter_100 = 1;
            st.take_start_selection();
            st.game_step(&d);
            st.game_step(&d);
            st.game_start_selection(&d);
            if let Ok(m) = std::env::var("SCBW_MOVE") {
                apply_moves(&mut st, &d, &made, &m);
            }
            // SCBW_MOVE2 is applied the same way before frame SCBW_AT.
            let move2 = std::env::var("SCBW_MOVE2").ok();
            let at: u32 = std::env::var("SCBW_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            let frames: u32 = args.get(1).and_then(|f| f.parse().ok()).unwrap_or(48);
            let trace = std::env::var("SCBW_TRACE").ok().map(std::fs::File::create).transpose()?;
            let mut trace = trace.map(std::io::BufWriter::new);
            // SCBW_MINIMAP: also trace the minimap image every 50 frames.
            let mut minimap = match (&chk, std::env::var("SCBW_MINIMAP").is_ok()) {
                (Some(chk), true) => Some(view::load_minimap(&files, chk)?),
                _ => None,
            };
            for f in 0..frames {
                if let (Some(m), true) = (&move2, f == at) {
                    apply_moves(&mut st, &d, &made, m);
                }
                // 0x4d9670: the frame counter (0x57f23c) advances before each step.
                st.frame += 1;
                st.game_step(&d);
                if let Some(t) = trace.as_mut() {
                    use std::io::Write;
                    for &u in &made {
                        writeln!(t, "{}", unit_trace(&st, f, u))?;
                    }
                    // Other units on the map (map-placed critters etc.).
                    let mut u = st.visible_units.head;
                    while u != bw::list::NIL {
                        if !made.contains(&u) {
                            writeln!(t, "{}", unit_trace(&st, f, u))?;
                        }
                        u = st.units[u as usize].link.next;
                    }
                    writeln!(t, "{}", thingy_trace(&st, f))?;
                    writeln!(t, "{}", fog_trace(&st, f))?;
                    if f % 25 == 0 {
                        writeln!(t, "{}", tile_trace(&st, f))?;
                    }
                    if let Ok(p) = std::env::var("SCBW_TILEDUMP") {
                        if f.to_string() == std::env::var("SCBW_TILEDUMP_AT").unwrap_or("0".into()) {
                            let m = &st.terrain;
                            let n = m.width as usize * m.height as usize;
                            let mut out: Vec<u8> = m.mtxm[..n].iter().flat_map(|v| v.to_le_bytes()).collect();
                            out.extend(m.tile_flags[..n].iter().flat_map(|v| v.to_le_bytes()));
                            std::fs::write(p + ".rust", out)?;
                        }
                    }
                    writeln!(t, "{}", bullet_trace(&st, f))?;
                    let r: Vec<String> = (0..2).map(|p| format!("{},{}", st.players.minerals[p], st.players.gas[p])).collect();
                    writeln!(t, "f{f} res {}", r.join(" "))?;
                    writeln!(t, "f{f} rng {:#x} {}", st.rng.seed, st.rng.total)?;
                    if std::env::var("SCBW_SELTRACE").is_ok() {
                        let row: Vec<String> = bw::select::selection_units(&st.selections[0]).iter().map(|u| u.to_string()).collect();
                        writeln!(t, "f{f} psel {}", row.join(" "))?;
                        for g in 0..18 {
                            let hk: Vec<String> = st.hotkeys[g].iter().filter(|&&h| h != 0).map(|h| format!("{h:#x}")).collect();
                            if !hk.is_empty() {
                                writeln!(t, "f{f} hk{g} {}", hk.join(" "))?;
                            }
                        }
                    }
                    if let (Ok(tests), 0) = (std::env::var("SCBW_CLICKTEST"), f % 50) {
                        for pt in tests.split(';').filter(|p| !p.is_empty()) {
                            let v: Vec<i16> = pt.split(',').map(|n| n.parse().unwrap_or(0)).collect();
                            let u = st.unit_at_point(&d, v[0], v[1]);
                            let u = if u == bw::list::NIL { "-".to_string() } else { u.to_string() };
                            writeln!(t, "f{f} click {pt} -> {u}")?;
                        }
                    }
                    if let (Ok(tests), 0) = (std::env::var("SCBW_SELTEST"), f % 50) {
                        // "x0,y0,x1,y1[,s];...": drag boxes in turn (s = shift), from no selection.
                        let mut sel: Vec<u32> = Vec::new();
                        for b in tests.split(';').filter(|b| !b.is_empty()) {
                            let v: Vec<&str> = b.split(',').collect();
                            let r: Vec<i16> = v[..4].iter().map(|n| n.parse().unwrap_or(0)).collect();
                            if let Some(n) = st.box_select(&d, [r[0], r[1], r[2], r[3]], v.get(4) == Some(&"s"), &sel) {
                                sel = n;
                            }
                            let ids: Vec<String> = sel.iter().map(|u| u.to_string()).collect();
                            writeln!(t, "f{f} sel {b} -> {}", ids.join(" "))?;
                        }
                    }
                    if let (Some(m), 0) = (minimap.as_mut(), f % 50) {
                        m.refresh(&d, &mut st);
                        let hex: String = m.pixels.iter().map(|b| format!("{b:02x}")).collect();
                        writeln!(t, "f{f} minimap {}x{} {} {}", m.w, m.h, m.boxes, hex)?;
                    }
                }
                if f % 8 == 0 || f + 1 == frames {
                    for &u in &made {
                        let un = &st.units[u as usize];
                        if un.sprite == bw::list::NIL {
                            continue;
                        }
                        let s = &st.sprites[un.sprite as usize];
                        println!(
                            "f{f:4} u{u} order {:#x} st {} mv {:#x} pos ({},{}) tgt {:?} spd {} anim {} top {} next {} fl {:#x}",
                            un.order, un.order_state, un.movement_state, s.x, s.y, un.fl.move_target, un.fl.speed,
                            st.images[s.main_image as usize].iscript.anim,
                            un.fl.top_speed, un.fl.next_speed, un.fl.flags
                        );
                    }
                }
            }
            println!("rng seed {:#x} draws {}", st.rng.seed, st.rng.total);
        }
        Some("glue") => glue::run(&files, args.get(1).map(|s| s.as_str()))?,
        Some("view") => {
            let mut a = view::Assets::load(files)?;
            if args[1].to_ascii_lowercase().ends_with(".rep") {
                view::run_replay(&mut a, replay::Replay::parse(&std::fs::read(&args[1])?)?)?;
            } else {
                a.map_mpq = mpq::Mpq::open(args[1].as_ref()).ok();
                view::run(&mut a, load_chk(&args[1])?)?;
            }
        }
        Some("repdump") => {
            // repdump <rep> <out>: the replay's game setup and commands as text, for
            // re/emu_game.py (SCBW_REPLAY): "seed", "player <index> <type> <race>",
            // "cmd <frame> <player index> <hex bytes>".
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let mut o = format!("seed {:#x}\n", r.header.start_time);
            // "template <hex>": 0x596865 for the header's game type; "mapunits <hex>":
            // 0x59bda8 (header +0x271).
            let a = view::Assets::load(files)?;
            let t = view::load_template(&a, r.header.game_type, r.header.sub_type);
            let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
            o += &format!("template {}\nmapunits {}\n", hex(&t), hex(&r.header.raw[0x271..0x279]));
            // "playertable <hex>": header +0xa1, the 12-entry player table 0x57eee0.
            o += &format!("playertable {}\n", hex(&r.header.raw[0xa1..0xa1 + 12 * 0x24]));
            for (i, s) in r.header.slots.iter().enumerate().take(8) {
                o += &format!("player {i} {} {}\n", s.kind, s.race);
            }
            for c in &r.commands {
                let hex: String = c.data.iter().map(|b| format!("{b:02x}")).collect();
                o += &format!("cmd {} {} {hex}\n", c.frame, c.owner);
            }
            std::fs::write(&args[2], o)?;
        }
        Some("loadsave") => {
            // loadsave <file>: open a saved game (as the game does) and say which part fails.
            let a = view::Assets::load(files)?;
            let f = std::fs::read(&args[1])?;
            match view::Scene::from_save_steps(&a, &f, false) {
                Ok(s) => println!("ok: frame {} hash {:016x}", s.st.frame, s.st.state_hash()),
                Err(e) => println!("failed: {e}"),
            }
        }
        Some("savetest") => {
            // savetest <rep> <frame> [frames]: play the replay to <frame>, save the game state,
            // load it into a fresh game of the same replay and check that saving again gives
            // the same bytes and that both games then play <frames> more frames alike.
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let at: u32 = args[2].parse().unwrap_or(1000);
            let more: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(500);
            view::prepare_replay(&mut a, &r);
            let play = |scene: &mut view::Scene, ci: &mut usize, f: u32| {
                while *ci < r.commands.len() && r.commands[*ci].frame <= f {
                    let c = &r.commands[*ci];
                    scene.replay_command(c.owner, &c.data);
                    *ci += 1;
                }
                scene.step();
            };
            let trace = |st: &bw::State, f: u32| {
                let mut t = vec![format!("f{f} rng {:#x}", st.rng.seed), format!("f{f} sel {:?}", st.selections), format!("f{f} hk {:?}", st.hotkeys), thingy_trace(st, f), fog_trace(st, f), bullet_trace(st, f), tile_trace(st, f)];
                let mut u = st.visible_units.head;
                while u != bw::list::NIL {
                    t.push(unit_trace(st, f, u));
                    u = st.units[u as usize].link.next;
                }
                t
            };
            let mut sa = view::Scene::from_replay(&a, &r)?;
            let mut ca = 0;
            for f in 0..at {
                play(&mut sa, &mut ca, f);
            }
            // Saving changes the game (0x4e2e20 refreshes the overlap flags 0x40000 as the
            // units go back in the finder), as in 1.16.1.
            let s0 = sa.save_file(b"savetest", true).ok_or_else(|| std::io::Error::other("save failed"))?;
            let seed0 = sa.st.rng.seed;
            let mut sb = view::Scene::from_save_steps(&a, &s0, false)?;
            // Test only: the loaded game watches as the replay does (the creep shown flag
            // 0x40000000 follows the local vision, 0x47e2d0).
            (sb.st.replay, sb.st.local_vision_mask) = (sa.st.replay, sa.st.local_vision_mask);
            // Globals game init resets that the save does not hold, so a loaded 1.16.1 game
            // has them anew: the stagger counters 0x59cca4 / 0x6283e8 (0x49f380) and the
            // AI timers 0x59cc8c / 0x59cc90 / 0x59cc94 (0x4eee00).
            sa.st.stagger_150 = 10;
            sa.st.stagger_300 = 0x96;
            (sa.st.ai.timer_300, sa.st.ai.timer_6, sa.st.ai.timer_tick) = (0xf, 6, 0x3c);
            // 0x49f380 also zeroes the finder arrays (0x66ff78 / 0x6769b8): stale entries past
            // the count, which 1.16.1's searches read at the edges, are zero in a loaded game.
            // A unit's path is saved as its offset in the pool (0x4e3410), so one in slot 0
            // reads back as none (0x4e2e20): the loaded game lost it, as 1.16.1's does.
            for u in sa.st.units.iter_mut() {
                if u.path == 0 {
                    u.path = bw::list::NIL;
                }
            }
            // 0x63fe2c (when the recent-selection groups were used) is in no save and never
            // reset: zero in a fresh process.
            sa.st.recent_used.iter_mut().for_each(|r| *r = [0; 8]);
            // 0x65eb10 (the creep recession countdown): 0x47d660 zeroes it at game init.
            sa.st.random_event_timer = 0;
            // The CRT rand (creep tile variants): srand(the header's seed) at game init (0x4ef100).
            sa.st.crt_seed = seed0;
            sa.st.game_seed = seed0;
            // Test only: replay commands name units by handle (slot | unique id << 11), but a
            // load rebuilds the free list (0x49e1f0) and zeroes the free slots, so units made
            // after it get other handles. The loaded game takes the original's free list
            // order and stale unique ids so that the replay's commands still find them.
            // 0x49e910 zeroes every unit before reading the saved ones: free slots lose what
            // their last unit left (a new unit inherits some of it).
            let mut u = sa.st.free_units.head;
            while u != bw::list::NIL {
                let k = &mut sa.st.units[u as usize];
                let (link, uid) = (k.link, k.unique_id);
                *k = Default::default();
                (k.link, k.unique_id) = (link, uid);
                u = link.next;
            }
            // The other pools' loaders zero them first too (images 0x4d6220, sprites 0x498570,
            // bullets 0x48ae40, thingies 0x487db0).
            fn zero_free<T: bw::list::Node + Default>(p: &mut [T], l: bw::list::List) {
                let mut u = l.head;
                let mut n = 0;
                while u != bw::list::NIL && n <= p.len() {
                    let link = *p[u as usize].link();
                    p[u as usize] = T::default();
                    *p[u as usize].link_mut() = link;
                    u = link.next;
                    n += 1;
                }
            }
            zero_free(&mut sa.st.images, sa.st.free_images);
            zero_free(&mut sa.st.sprites, sa.st.free_sprites);
            zero_free(&mut sa.st.bullets.pool, sa.st.bullets.free);
            zero_free(&mut sa.st.thingies, sa.st.free_thingies);
            zero_free(&mut sa.st.fog_thingies, sa.st.free_fog_thingies);
            // Likewise the other pools' free lists (0x497230 / 0x4d4ba0 / 0x48a720 / 0x487990
            // rebuild them in slot order), so new sprites, images, bullets and thingies take
            // the same slots in both games.
            // (Only when both have the same free slots: a load re-creates the pylons' psi field
            // sprites (0x4ead50 -> 0x494030) in other slots, as 1.16.1's does.)
            fn same_free<T: bw::list::Node>(a: &[T], b: &mut [T], la: bw::list::List, lb: &mut bw::list::List) {
                let set = |p: &[T], l: bw::list::List| {
                    let mut v = Vec::new();
                    let mut u = l.head;
                    while u != bw::list::NIL && v.len() <= p.len() {
                        v.push(u);
                        u = p[u as usize].link().next;
                    }
                    v.sort_unstable();
                    v
                };
                if set(a, la) != set(b, *lb) {
                    return;
                }
                *lb = la;
                let mut u = la.head;
                while u != bw::list::NIL {
                    *b[u as usize].link_mut() = *a[u as usize].link();
                    u = a[u as usize].link().next;
                }
            }
            same_free(&sa.st.units, &mut sb.st.units, sa.st.free_units, &mut sb.st.free_units);
            let mut u = sa.st.free_units.head;
            while u != bw::list::NIL {
                sb.st.units[u as usize].unique_id = sa.st.units[u as usize].unique_id;
                u = sa.st.units[u as usize].link.next;
            }
            same_free(&sa.st.sprites, &mut sb.st.sprites, sa.st.free_sprites, &mut sb.st.free_sprites);
            same_free(&sa.st.images, &mut sb.st.images, sa.st.free_images, &mut sb.st.free_images);
            same_free(&sa.st.thingies, &mut sb.st.thingies, sa.st.free_thingies, &mut sb.st.free_thingies);
            same_free(&sa.st.fog_thingies, &mut sb.st.fog_thingies, sa.st.free_fog_thingies, &mut sb.st.free_fog_thingies);
            same_free(&sa.st.bullets.pool, &mut sb.st.bullets.pool, sa.st.bullets.free, &mut sb.st.bullets.free);
            // 0x48a720 / 0x487990 also relink the active bullets and thingies in slot order.
            fn slot_order<T: bw::list::Node>(p: &mut [T], l: &mut bw::list::List) {
                let mut live = Vec::new();
                let mut u = l.head;
                while u != bw::list::NIL && live.len() <= p.len() {
                    live.push(u);
                    u = p[u as usize].link().next;
                }
                live.sort_unstable();
                let mut prev = bw::list::NIL;
                for (k, &s) in live.iter().enumerate() {
                    let next = live.get(k + 1).copied().unwrap_or(bw::list::NIL);
                    *p[s as usize].link_mut() = bw::list::Link { prev, next };
                    prev = s;
                }
                (l.head, l.tail) = (live.first().copied().unwrap_or(bw::list::NIL), prev);
            }
            slot_order(&mut sa.st.bullets.pool, &mut sa.st.bullets.active);
            slot_order(&mut sa.st.thingies, &mut sa.st.active_thingies);
            slot_order(&mut sa.st.fog_thingies, &mut sa.st.active_fog_thingies);
            let n = sa.st.finder.count;
            for v in [&mut sa.st.finder.x, &mut sa.st.finder.y] {
                v[n..].fill((0, 0));
            }
            // Both run 0x4d9950's start (`init_steps`), then save again and play on.
            sa.init_steps();
            sb.init_steps();
            if let Ok(p) = std::env::var("SCBW_SAVETEST_DUMP") {
                let dump = |st: &bw::State| format!("{st:#?}");
                std::fs::write(format!("{p}.a"), dump(&sa.st))?;
                std::fs::write(format!("{p}.b"), dump(&sb.st))?;
            }
            let s1 = sa.save_file(b"savetest", true).ok_or_else(|| std::io::Error::other("save failed"))?;
            let s2 = sb.save_file(b"savetest", true).ok_or_else(|| std::io::Error::other("second save failed"))?;
            if let Ok(p) = std::env::var("SCBW_SAVEOUT") {
                std::fs::write(format!("{p}.1"), &s1)?;
                std::fs::write(format!("{p}.2"), &s2)?;
            }
            match s1.iter().zip(&s2).position(|(x, y)| x != y) {
                None if s1.len() == s2.len() => println!("save {} bytes: resave SAME", s1.len()),
                p => println!("save {} / {} bytes: resave DIFF at {:#x}", s1.len(), s2.len(), p.unwrap_or(s1.len().min(s2.len()))),
            }
            let mut cb = ca;
            for f in at..at + more {
                play(&mut sa, &mut ca, f);
                play(&mut sb, &mut cb, f);
                if let Some(p) = std::env::var("SCBW_SAVETEST_DUMPAT").ok().filter(|v| *v == f.to_string()) {
                    std::fs::write(format!("{p}.da"), format!("{:#?}", sa.st))?;
                    std::fs::write(format!("{p}.db"), format!("{:#?}", sb.st))?;
                }
                // A load rebuilds some lists in slot order (bullets 0x48a720, images, sprites,
                // fog thingies), as 1.16.1's does: entries within a line compare unordered.
                let norm = |t: Vec<String>| -> Vec<String> {
                    t.into_iter()
                        .map(|l| {
                            // Slot numbers differ once a unit is made after the load (0x49e1f0
                            // rebuilds the free list): drop them (u<n>, tgt <n>, t<n>).
                            let mut w: Vec<String> = Vec::new();
                            let mut skip = false;
                            for x in l.split(' ') {
                                if skip { skip = false; continue; }
                                if x == "tgt" { skip = true; continue; }
                                if x.len() > 1 && x.starts_with('u') && x[1..].bytes().all(|c| c.is_ascii_digit()) { continue; }
                                w.push(x.split(',').filter(|f| !(f.starts_with('t') && f[1..].bytes().all(|c| c.is_ascii_digit()))).collect::<Vec<_>>().join(","));
                            }
                            if l.contains(" bul ") || l.contains(" th ") { w.sort_unstable(); }
                            w.join(" ")
                        })
                        .collect()
                };
                let (ta, tb) = (norm(trace(&sa.st, f)), norm(trace(&sb.st, f)));
                if let Some(k) = (0..ta.len().max(tb.len())).find(|&k| ta.get(k) != tb.get(k)) {
                    println!("DIFF f{f}\n  orig   {:?}\n  loaded {:?}", ta.get(k), tb.get(k));
                    return Ok(());
                }
            }
            println!("MATCH {} frames after f{at}", more);
        }
        Some("rbtest") => {
            // rbtest <rep> [delay] [frames]: the rollback oracle (src/rbtest.rs).
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let k: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(3);
            let end: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(r.header.frames);
            view::prepare_replay(&mut a, &r);
            println!("{}", rbtest::run(&a, &r, k, end)?);
        }
        Some("nettest") => {
            // nettest <rep> [delay] [latency] [jitter]: rollback sessions over a simulated link (src/net.rs).
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let n = |i: usize, d: u32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            view::prepare_replay(&mut a, &r);
            println!("{}", net::nettest(&a, &r, n(2, 2), n(3, 3), n(4, 2))?);
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("nethost") => {
            // nethost <map> [port] [players] [delay]: host a live networked melee game (src/net/live.rs).
            let n = |i: usize, d: u32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            net::live::nethost(files, &args[1], n(2, 0) as u16, n(3, 2) as usize, n(4, 2))?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("netjoin") => {
            // netjoin <ip:port#hash> [delay]: join a game hosted with nethost.
            net::live::netjoin(files, &args[1], args.get(2).and_then(|v| v.parse().ok()).unwrap_or(2))?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("netrep") => {
            // netrep <rep> host <port> [delay] | join <addr#hash> <map player> [delay] | all [port] [delay]:
            // the nettest check across processes over QUIC (src/net/netrep.rs).
            let n = |i: usize, d: u32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            let mode = args.get(2).map(|s| s.as_str()).unwrap_or("");
            if mode == "all" {
                let (report, ok) = net::netrep::run_all(&args[1], n(3, 0) as u16, n(4, 2))?;
                println!("{report}");
                if !ok {
                    std::process::exit(1);
                }
            } else {
                let mut a = view::Assets::load(files)?;
                let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
                view::prepare_replay(&mut a, &r);
                let (role, delay) = match mode {
                    "host" => (net::netrep::Role::Host { port: n(3, 0) as u16 }, n(4, 2)),
                    "join" => (net::netrep::Role::Join { target: &args[3], player: n(4, 0) as u8 }, n(5, 2)),
                    _ => return Err(std::io::Error::other("netrep <rep> host <port> | join <addr#hash> <player> | all").into()),
                };
                let line = net::netrep::run_peer(&a, &r, delay, role)?;
                println!("{line}");
                if !line.starts_with("MATCH") {
                    std::process::exit(1);
                }
            }
        }
        Some("campaign") if args.get(1).map(String::as_str) == Some("gen") => {
            // campaign gen <config> [--seed N]: print a world (config: src/campaign/world.rs
            // `GenConfig`; agent/campaign-gen.cfg is an example).
            let mut rest: Vec<String> = args[2..].to_vec();
            let seed = match rest.iter().position(|a| a == "--seed") {
                Some(i) if i + 1 < rest.len() => {
                    let s = rest.remove(i + 1);
                    rest.remove(i);
                    Some(s.parse().map_err(|_| std::io::Error::other("bad --seed"))?)
                }
                _ => None,
            };
            let path = rest.first().ok_or_else(|| std::io::Error::other("campaign gen <config> [--seed N]"))?;
            let clock = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(1, |t| t.as_secs() as u32);
            let mut c = campaign::world::GenConfig::parse(&std::fs::read_to_string(path)?, clock).map_err(std::io::Error::other)?;
            c.seed = seed.unwrap_or(c.seed);
            print!("{}", campaign::world::World::generate(&c).map_err(std::io::Error::other)?.write());
        }
        Some("campaign") if args.get(1).map(String::as_str) == Some("check") => {
            // campaign check <world>: parse a campaign world, deal owners if it has none, print
            // the factions and live borders (src/campaign/world.rs).
            let text = std::fs::read_to_string(args.get(2).ok_or_else(|| std::io::Error::other("campaign check <world>"))?)?;
            let mut w = campaign::world::World::parse(&text).map_err(std::io::Error::other)?;
            w.deal().map_err(std::io::Error::other)?;
            print!("{}", w.summary());
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("host") => {
            // campaign host <world> [dir] [port] [web port] [https port]: run a campaign
            // (src/campaign/host.rs).
            let world = args.get(2).ok_or_else(|| std::io::Error::other("campaign host <world> [dir] [port] [web port] [https port]"))?;
            let n = |i: usize, d: u16| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            let wp = n(5, 8780);
            campaign::host::main(world, args.get(3).map_or("campaign", String::as_str), n(4, 0), wp, n(6, wp.wrapping_add(1))).map_err(std::io::Error::other)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("join") && args.len() >= 4 && args[2].starts_with("http") => {
            // campaign join <web map url> <name> [faction] [shot.png]: the Join Game screen lists
            // the faction's matches; after each match it comes back (Cancel quits).
            campaign::host::register(&args[2], &args[3], args.get(4).and_then(|f| f.parse().ok())).map_err(std::io::Error::other)?;
            glue::run(&files, args.get(5).map(String::as_str))?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("join") && args.len() >= 4 => {
            // campaign join <code> <name>: join a campaign match (the web map's code) as `name`.
            // SAFETY: set before any other thread starts.
            unsafe {
                std::env::set_var("SCBW_JOIN", &args[2]);
                std::env::set_var("SCBW_NAME", &args[3]);
            }
            glue::run(&files, None)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("morph") => {
            campaign::runner::morph_test(args.get(2).ok_or_else(|| std::io::Error::other("campaign morph <map>"))?).map_err(std::io::Error::other)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("switch") => {
            let cycles = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(3);
            campaign::runner::switch_test(args.get(2).ok_or_else(|| std::io::Error::other("campaign switch <map> [cycles]"))?, cycles).map_err(std::io::Error::other)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("handoff") => {
            let n = |i: usize, d: u32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            campaign::runner::handoff_test(args.get(2).ok_or_else(|| std::io::Error::other("campaign handoff <map>"))?, n(3, 3000), n(4, 1200)).map_err(std::io::Error::other)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some("campaign") if args.get(1).map(String::as_str) == Some("match") => {
            // campaign match <map> [frames] [count]: campaign matches in this process (tests).
            let n = |i: usize| args.get(i).and_then(|v| v.parse().ok());
            campaign::runner::test_matches(args.get(2).ok_or_else(|| std::io::Error::other("campaign match <map>"))?, n(3), n(4).unwrap_or(2) as u16).map_err(std::io::Error::other)?;
        }
        Some("rephash") => {
            // rephash <rep> [frames]: play the replay straight (default: to its end) and print
            // `frame K hash H`, the line a SCBW_NET_HEADLESS game prints (net.md phase 3d).
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let end: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(r.header.frames).min(r.header.frames);
            let mut ci = 0;
            for f in 0..end {
                while ci < r.commands.len() && r.commands[ci].frame <= f {
                    let c = &r.commands[ci];
                    scene.replay_command(c.owner, &c.data);
                    ci += 1;
                }
                scene.step();
            }
            println!("frame {end} hash {:016x} (header frames {})", scene.st.state_hash(), r.header.frames);
        }
        Some("reprecord") => {
            // reprecord <in.rep> <out.rep>: play the replay headless with the recorder on
            // (0x4cde70) and write the replay file it makes (0x4dfab0's layout).
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let mut storm = [0u8; 12];
            for (i, s) in r.header.slots.iter().enumerate() {
                storm[i] = s.player_id;
            }
            replay_rec::set_storm_ids(storm);
            replay_rec::start(Some(&r.header.raw));
            let mut ci = 0;
            for f in 0..r.header.frames {
                while ci < r.commands.len() && r.commands[ci].frame <= f {
                    let c = &r.commands[ci];
                    scene.replay_command(c.owner, &c.data);
                    ci += 1;
                }
                scene.step();
            }
            let mut rec = replay_rec::stop().ok_or_else(|| std::io::Error::other("no recorder"))?;
            let f = rec.file(&r.chk).ok_or_else(|| std::io::Error::other("replay not written"))?;
            std::fs::write(&args[2], f)?;
        }
        Some("reptrace") => {
            // reptrace <rep> <frames> <trace>: play the replay headless, writing the same
            // per-frame trace as re/emu_game.py with SCBW_REPLAY.
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let frames: u32 = args[2].parse().unwrap_or(100);
            let mut t = std::io::BufWriter::new(std::fs::File::create(&args[3])?);
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let mut ci = 0;
            let camera = load_camera();
            use std::io::Write;
            for f in 0..frames {
                while ci < r.commands.len() && r.commands[ci].frame <= f {
                    let c = &r.commands[ci];
                    scene.replay_command(c.owner, &c.data);
                    ci += 1;
                }
                scene.st.rng.log = std::env::var("SCBW_RNGLOG_AT").is_ok_and(|v| v == f.to_string());
                scene.step();
                if let Some(&(x, y)) = camera.get(&f) {
                    scene.st.screen_tile = ((x >> 5) as u16, (y >> 5) as u16);
                }
                let st = &scene.st;
                // SCBW_TRACE_START: before it only the rng line (as the native tracer's
                // CAP_START), to find a divergence cheaply.
                if std::env::var("SCBW_TRACE_START").ok().and_then(|v| v.parse::<u32>().ok()).is_some_and(|s| f < s) {
                    let c = if std::env::var("SCBW_C100").is_ok() { format!(" c{}", st.counter_100) } else { String::new() };
                    writeln!(t, "f{f} rng {:#x} {}{c}", st.rng.seed, st.rng.total)?;
                    continue;
                }
                // SCBW_TYPES_AT=<frame>: each listed unit's index, type, player and order to
                // stderr (the trace has no types).
                if std::env::var("SCBW_TYPES_AT").is_ok_and(|v| v == f.to_string()) {
                    let mut u = st.visible_units.head;
                    while u != bw::list::NIL {
                        let un = &st.units[u as usize];
                        eprintln!("f{f} u{u} type {:#x} p{} order {:#x} status {:#x}", un.unit_type, un.player, un.order, un.status);
                        u = st.units[u as usize].link.next;
                    }
                    let mut u = st.hidden_units.head;
                    while u != bw::list::NIL {
                        let un = &st.units[u as usize];
                        eprintln!("f{f} hidden u{u} type {:#x} p{} order {:#x} status {:#x}", un.unit_type, un.player, un.order, un.status);
                        u = st.units[u as usize].link.next;
                    }
                }
                let mut u = st.visible_units.head;
                while u != bw::list::NIL {
                    writeln!(t, "{}", unit_trace(st, f, u))?;
                    u = st.units[u as usize].link.next;
                }
                writeln!(t, "{}", thingy_trace(st, f))?;
                writeln!(t, "{}", fog_trace(st, f))?;
                if f % 25 == 0 {
                    writeln!(t, "{}", tile_trace(st, f))?;
                }
                if let Ok(p) = std::env::var("SCBW_TILEDUMP") {
                    if f.to_string() == std::env::var("SCBW_TILEDUMP_AT").unwrap_or("0".into()) {
                        let m = &st.terrain;
                        let n = m.width as usize * m.height as usize;
                        let mut out: Vec<u8> = m.mtxm[..n].iter().flat_map(|v| v.to_le_bytes()).collect();
                        out.extend(m.tile_flags[..n].iter().flat_map(|v| v.to_le_bytes()));
                        std::fs::write(p + ".rust", out)?;
                    }
                }
                writeln!(t, "{}", bullet_trace(st, f))?;
                let res: Vec<String> = (0..8).map(|p| format!("{},{}", st.players.minerals[p], st.players.gas[p])).collect();
                writeln!(t, "f{f} res {}", res.join(" "))?;
                writeln!(t, "f{f} rng {:#x} {}", st.rng.seed, st.rng.total)?;
                if let Some(w) = std::env::var("SCBW_WATCH").ok().and_then(|v| v.parse::<u32>().ok()) {
                    let s = st.units[w as usize].sprite;
                    let mi = if s == bw::list::NIL { bw::list::NIL } else { st.sprites[s as usize].main_image };
                    let (an, pc) = if mi == bw::list::NIL { (0, 0) } else { (st.images[mi as usize].iscript.anim, st.images[mi as usize].iscript.pc) };
                    eprintln!("{} anim {an:#x} pc {pc:#x} energy {}", unit_trace(st, f, w), st.units[w as usize].energy);
                }
                if let Some((wu, wf)) = std::env::var("SCBW_IMGWATCH").ok().and_then(|v| {
                    let (a, b) = v.split_once(',')?;
                    Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))
                }) {
                    // Debug: the unit's images each frame (same format as re/emu_game.py).
                    if f >= wf {
                        let un = &st.units[wu as usize];
                        let mut parts = Vec::new();
                        if un.sprite != bw::list::NIL {
                            let mut im = st.sprites[un.sprite as usize].images.head;
                            while im != bw::list::NIL {
                                let i = &st.images[im as usize];
                                parts.push(format!("{:#x}:a{:#x}:pc{:#x}:w{}", i.image_id, i.iscript.anim, i.iscript.pc, i.iscript.wait));
                                im = i.link.next;
                            }
                        }
                        eprintln!("f{f} img u{wu} st {:#x} ord {:#x} {}", un.status, un.order, parts.join(" "));
                    }
                }
                if let Some(v) = std::env::var("SCBW_NEARDBG").ok() {
                    // Debug: "f,x,y,r": units within r of (x, y) on frame f (owner, type).
                    let n: Vec<i32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                    if n.len() == 4 && n[0] as u32 == f {
                        for (i, un) in st.units.iter().enumerate() {
                            if un.sprite == bw::list::NIL {
                                continue;
                            }
                            let sp = &st.sprites[un.sprite as usize];
                            if (sp.x as i32 - n[1]).abs() <= n[3] && (sp.y as i32 - n[2]).abs() <= n[3] {
                                eprintln!("f{f} near u{i} type {:#x} player {} pos {},{} order {:#x} status {:#x} flags {:#x} vis {:#x}", un.unit_type, un.player, sp.x, sp.y, un.order, un.status, sp.flags, sp.visibility);
                            }
                        }
                    }
                }
                if let Some(v) = std::env::var("SCBW_FINDPOS").ok() {
                    // "f,x,y": indices of units (and their subunits) at (x, y) on frame f.
                    let n: Vec<i32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                    if n.len() == 3 && n[0] as u32 == f {
                        for (i, un) in st.units.iter().enumerate() {
                            if un.sprite != bw::list::NIL && un.fl.pos == (n[1] as i16, n[2] as i16) {
                                eprintln!("f{f} unit {i} type {:#x} subunit {}", un.unit_type, un.subunit);
                            }
                        }
                    }
                }
                let mut fr = st.free_units.head;
                let mut ids = Vec::new();
                while fr != bw::list::NIL && ids.len() < 3 {
                    ids.push(fr.to_string());
                    fr = st.units[fr as usize].link.next;
                }
                writeln!(t, "f{f} free {}", ids.join(" "))?;
                // Trigger state: results (0x58d700), elapsed seconds, next pass, switches.
                let tr = &st.trig;
                writeln!(t, "f{f} trg {:?} {} {} {:x}", &st.player_left[..8], tr.elapsed, tr.check_timer, tr.switches[0])?;
                if std::env::var("SCBW_RNGSITES_AT").is_ok_and(|v| v == f.to_string() || v == (f as i64 - 1).to_string()) {
                    let sites: Vec<String> = st.rng.per_site.iter().enumerate().filter(|(_, c)| **c != 0).map(|(i, c)| format!("{i:#x}:{c}")).collect();
                    writeln!(t, "f{f} rngsites {}", sites.join(" "))?;
                }
            }
        }
        Some("reppick") => {
            // reppick <rep> <out file> <every>: headless. Every <every> frames from frame
            // 2000 pick a selection (rotating through varied cases: training / researching /
            // upgrading / unfinished buildings, addons, loaded transports, carriers and
            // reavers, larvae and eggs, resources, hallucinations, burrowed or cloaked units,
            // groups of one type, mixed groups, one unit of each type) and write
            // "frame idx[,idx...]" (unit array indices, as the selection holds them; a bare
            // "frame" selects nothing). Used by re/native_shots.sh (CAP_SELECT) and
            // `scbw repshot` (SCBW_REPSHOT_SELECT) for the HUD pixel test.
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let every: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(500).max(1);
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let mut ci = 0;
            let mut out = String::new();
            let (mut k, mut seed) = (0usize, 12345u32);
            let mut pending: Option<(u32, Vec<(u32, u16)>)> = None;
            let mut seen = std::collections::HashSet::new();
            for frame in 0..r.header.frames {
                while ci < r.commands.len() && r.commands[ci].frame <= frame {
                    let c = &r.commands[ci];
                    scene.replay_command(c.owner, &c.data);
                    ci += 1;
                }
                scene.step();
                // The shot is at frame F: the selection is picked 24 frames earlier (where the
                // native run injects it) and kept only for the units still alive and of the
                // same type at F + 8.
                if let Some((f, sel)) = pending.take_if(|p| frame >= p.0 + 8) {
                    let st = &scene.st;
                    let keep: Vec<String> = sel.iter().filter(|&&(u, t)| st.units[u as usize].sprite != bw::list::NIL && st.unit_alive(u) && st.units[u as usize].unit_type == t).map(|(u, _)| u.to_string()).collect();
                    if keep.len() == sel.len() || !keep.is_empty() {
                        out += &format!("{f} {}\n", keep.join(","));
                    }
                }
                if frame + 24 < 2000 || (frame + 24 - 2000) % every != 0 {
                    continue;
                }
                let flags = scene.a.dat().units.flags.clone();
                let st = &scene.st;
                let live: Vec<u32> = (0..st.units.len() as u32)
                    .filter(|&u| {
                        let un = &st.units[u as usize];
                        un.sprite != bw::list::NIL && st.unit_alive(u) && un.unit_type < 0xe4 && un.status & 0x40 == 0
                    })
                    .collect();
                // The selection holds a unit with a subunit by the subunit.
                let sel_of = |u: u32| if flags[st.units[u as usize].unit_type as usize] & 0x10 != 0 { st.units[u as usize].subunit } else { u };
                let ut = |u: u32| st.units[u as usize].unit_type;
                let of = |p: &dyn Fn(u32) -> bool| live.iter().copied().filter(|&u| p(u)).collect::<Vec<u32>>();
                let b = |u: u32| flags[ut(u) as usize] & 1 != 0 && st.units[u as usize].status & 1 != 0;
                let mut cat: Vec<Vec<Vec<u32>>> = Vec::new(); // case -> candidate selections
                let singles = |v: Vec<u32>| v.into_iter().map(|u| vec![u]).collect::<Vec<_>>();
                cat.push(vec![vec![]]);
                // one unit of each type present, preferring types not shown yet
                let fresh: Vec<u32> = live.iter().copied().filter(|&u| !seen.contains(&(ut(u), st.units[u as usize].player))).collect();
                cat.push(singles(if fresh.is_empty() { live.clone() } else { fresh }));
                cat.push(singles(of(&|u| b(u) && st.units[u as usize].build_queue[st.units[u as usize].build_queue_slot as usize % 5] < 0x6a)));
                cat.push(singles(of(&|u| b(u) && st.units[u as usize].u8_at(0xc8) != 0x2c)));
                cat.push(singles(of(&|u| b(u) && st.units[u as usize].u8_at(0xc9) != 0x3d)));
                cat.push(singles(of(&|u| flags[ut(u) as usize] & 1 != 0 && st.units[u as usize].status & 1 == 0)));
                cat.push(singles(of(&|u| flags[ut(u) as usize] & 2 != 0)));
                cat.push(singles(of(&|u| st.units[u as usize].loaded_units[0] != 0)));
                cat.push(singles(of(&|u| matches!(ut(u), 0x48 | 0x53 | 0x51))));
                cat.push(singles(of(&|u| matches!(ut(u), 0x23 | 0x24 | 0x32 | 0x61))));
                cat.push(singles(of(&|u| matches!(ut(u), 0xb0..=0xb2 | 0xbc | 0x6e | 0x95 | 0x9d))));
                cat.push(singles(of(&|u| st.units[u as usize].status & 0x4000_0000 != 0)));
                cat.push(singles(of(&|u| st.units[u as usize].status & 0x110 != 0)));
                // groups of one type of one player (2..12), then mixed groups of one player
                let mut groups: std::collections::BTreeMap<(u16, u8), Vec<u32>> = Default::default();
                let mut owners: std::collections::BTreeMap<u8, Vec<u32>> = Default::default();
                for &u in &live {
                    let p = st.units[u as usize].player;
                    if p < 8 && flags[ut(u) as usize] & 1 == 0 {
                        groups.entry((ut(u), p)).or_default().push(u);
                        owners.entry(p).or_default().push(u);
                    }
                }
                cat.push(groups.values().filter(|g| g.len() >= 2).map(|g| g[..g.len().min(2 + (seed as usize >> 8) % 11)].to_vec()).collect());
                cat.push(owners.values().filter(|g| g.len() >= 3).map(|g| g.iter().copied().step_by((g.len() / 12).max(1)).take(3 + (seed as usize >> 12) % 10).collect()).collect());
                let n = cat.len();
                for i in 0..n {
                    let c = &cat[(k + i) % n];
                    if c.is_empty() {
                        continue;
                    }
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let pick = &c[(seed >> 8) as usize % c.len()];
                    let mut sel: Vec<u32> = Vec::new();
                    for &u in pick {
                        if !sel.contains(&sel_of(u)) {
                            sel.push(sel_of(u));
                        }
                    }
                    for &u in &sel {
                        seen.insert((ut(u), st.units[u as usize].player));
                    }
                    pending = Some((frame + 24, sel.iter().map(|&u| (u, ut(u))).collect::<Vec<(u32, u16)>>()));
                    break;
                }
                k += 1;
            }
            std::fs::write(&args[2], out)?;
        }
        Some("repcam") => {
            // repcam <rep> <out> [frames]: headless. The camera following a player
            // (SCBW_FOLLOW, default the first) as "frame x y" lines: the screen position
            // 1.16.1's 0x49c440 sets after that frame's draw (clamped to the map, 8-pixel
            // aligned). Fed to native_shots.sh, the emulator and scbw (SCBW_CAMERA).
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let frames: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(r.header.frames);
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let (mw, mh) = (scene.st.map_px.0 as i32 / 32, scene.st.map_px.1 as i32 / 32);
            let (maxx, maxy) = ((mw - 20) * 32, (mh - 12) * 32 + 8);
            let start = scene.st.start_locations[std::env::var("SCBW_FOLLOW").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0)];
            let mut cam = (start.0 as i32 - 320, start.1 as i32 - 200);
            let mut rp = view::ReplayPlay::new(r);
            let mut out = String::new();
            for f in 0..frames {
                rp.commands(&mut scene);
                scene.step();
                if rp.follow.focus.is_none() {
                    continue;
                }
                cam = rp.camera_step(cam, 640, 400);
                // 0x49c440
                let (cx, cy) = (cam.0.clamp(0, maxx), cam.1.clamp(0, maxy));
                scene.st.screen_tile = ((cx >> 5) as u16, (cy >> 5) as u16);
                out += &format!("{f} {} {}\n", cx & !7, cy & !7);
            }
            std::fs::write(&args[2], out)?;
        }
        Some("repshot") => {
            // repshot <rep> <shots dir>: play the replay and draw the game screen at each
            // frame listed in <dir>/native/meta.txt ("frame screen_x screen_y", captured from
            // 1.16.1 by re/native_shots.sh), writing ours and a side-by-side diff.
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let dir = std::path::Path::new(&args[2]);
            let shots: Vec<(u32, i32, i32)> = std::fs::read_to_string(dir.join("native/meta.txt"))?
                .lines()
                .filter_map(|l| {
                    let v: Vec<i64> = l.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                    (v.len() == 3).then(|| (v[0] as u32, v[1] as i32, v[2] as i32))
                })
                .collect();
            std::fs::create_dir_all(dir.join("ours"))?;
            std::fs::create_dir_all(dir.join("diff"))?;
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let ui = ui::Ui::load_with(&a.files, ["zerg", "terran", "protoss"][scene.local_race()], true).ok();
            // re/native_shots.sh plays at Fastest x 16.
            scene.st.replay_mult = 16;
            // 0x487100: commands name the sender by storm id (0x57eee4); find its player.
            let camera = load_camera_or(Some(&dir.join("camera.txt")));
            let last = shots.iter().map(|s| s.0).max().unwrap_or(0);
            let mut report = String::new();
            let mut ci = 0;
            let mut total = 0.0;
            let events = load_events(&dir.join("native/events.txt"));
            let mut ei = 0;
            // HUD-only compare (SCBW_REPSHOT_HUD=1) and the selections to set: native/sel.txt
            // ("inject_frame shot_frame idx,...") else the SCBW_REPSHOT_SELECT file (frame idx,...)
            // applied 24 frames early, as re/native_shots_gdb.py does.
            let hud = std::env::var("SCBW_REPSHOT_HUD").is_ok_and(|v| v != "0");
            let mut sels: Vec<(u32, Vec<u32>)> = Vec::new();
            let mut nat_sel = false;
            if let Ok(p) = std::env::var("SCBW_REPSHOT_SELECT") {
                let nat = dir.join("native/sel.txt");
                let text = std::fs::read_to_string(&nat).or_else(|_| std::fs::read_to_string(&p))?;
                let from_native = nat.exists();
                nat_sel = from_native;
                for l in text.lines() {
                    let v: Vec<&str> = l.split_whitespace().collect();
                    let (at, ids) = if from_native { (v.first(), v.get(2)) } else { (v.first(), v.get(1)) };
                    let Some(at) = at.and_then(|n| n.parse::<u32>().ok()) else { continue };
                    let at = if from_native { at } else { at.saturating_sub(24) };
                    sels.push((at, ids.map(|s| s.split(',').filter_map(|n| n.parse().ok()).collect()).unwrap_or_default()));
                }
            }
            let mut si = 0;
            let mut dirty_screen = std::env::var_os("SCBW_DIRTY").map(|_| screen::Screen::new());
            let mut cur_cam = (0, 0);
            let draws = if dirty_screen.is_some() { load_draws(&dir.join("native/draws.txt")) } else { Vec::new() };
            let mut di = 0;
            let mut shot_done: std::collections::HashSet<u32> = Default::default();
            // (draws, identical dirty sets, our cells native did not flag, native cells we did not)
            let mut dstats = (0u32, 0u32, 0u32, 0u32);
            for frame in 0..last {
                // 0x4d9670: commands of frame F run while the counter is F, then it advances
                // and the game steps.
                while ci < r.commands.len() && r.commands[ci].frame <= frame {
                    let c = &r.commands[ci];
                    scene.replay_command(c.owner, &c.data);
                    ci += 1;
                }
                scene.step();
                // 0x4deb90: the message lines' clock runs at the replay's frame time.
                if let Some(u) = ui.as_ref() {
                    scene.text_tick(u, bw::triggers::replay_frame_ms(scene.st.replay_speed as usize, scene.st.replay_mult as u32), true);
                }
                if let Some(&(x, y)) = camera.get(&frame) {
                    scene.st.screen_tile = ((x >> 5) as u16, (y >> 5) as u16);
                }
                let f = scene.st.frame;
                // SCBW_DIRTY=1 (screen.rs): the map area is kept between frames and only the cells
                // 1.16.1 would redraw change, as in its stale blocks.
                if let Some(sc) = dirty_screen.as_mut() {
                    if draws.is_empty() {
                        if let Some(&(x, y)) = shots.iter().find(|s| s.0 == f).map(|s| (s.1, s.2)).as_ref().or_else(|| camera.get(&frame)) {
                            cur_cam = (x, y);
                        }
                        scene.native_frame(sc, cur_cam.0, cur_cam.1);
                    }
                    // native/draws.txt (CAP_DRAWLOG): each draw of the game, at its frame and
                    // position, with the cells it flagged.
                    while let Some((df, dx, dy, bits)) = draws.get(di).filter(|d| d.0 <= f) {
                        di += 1;
                        if *dx == i32::MIN {
                            scene.ts.cycle.step();
                            continue;
                        }
                        let ours = scene.native_frame(sc, *dx, *dy);
                        let _ = df;
                        let (mut extra, mut missing) = (0, 0);
                        for c in 0..1000 {
                            extra += (ours[c] != 0 && bits[c] == 0) as u32;
                            missing += (ours[c] == 0 && bits[c] != 0) as u32;
                        }
                        // The shot was taken at the first draw of its frame counter: compare here, before the
                        // later draws and palette steps of the same counter.
                        if !hud && !shot_done.contains(df) {
                            if let Some(&(_, sx, sy)) = shots.iter().find(|s| s.0 == *df) {
                                shot_done.insert(*df);
                                let pct = map_compare(&scene, dir, *df, (sx, sy), Some(&sc.pix[..]))?;
                                total += pct;
                                report += &format!("f{df} {pct:.2}%\n");
                            }
                        }
                        dstats.0 += 1;
                        dstats.1 += (extra == 0 && missing == 0) as u32;
                        dstats.2 += extra;
                        dstats.3 += missing;
                        if std::env::var_os("SCBW_DIRTY_LOG").is_some() && (extra != 0 || missing != 0) {
                            let list = |a: &[u8], b: &[u8]| (0..1000).filter(|&c| a[c] != 0 && b[c] == 0).map(|c| format!("{},{}", c % 40, c / 40)).collect::<Vec<_>>().join(" ");
                            eprintln!("draw f{f} ({dx},{dy}): ours-only {extra} [{}], native-only {missing} [{}]", list(&ours[..], bits), list(bits, &ours[..]));
                        }
                    }
                }
                if let Some(v) = std::env::var("SCBW_TILE").ok().map(|v| v.split(',').filter_map(|n| n.parse::<i32>().ok()).collect::<Vec<_>>()).filter(|v| v.len() == 3 && v[0] as u32 == f) {
                    let w = scene.st.terrain.width as i32;
                    let fl = scene.st.terrain.tile_flags[(v[2] * w + v[1]) as usize];
                    eprintln!("tile ({},{}) flags {:#06x} mask {:#04x} reveal_all {} types {:?} left {:?}", v[1], v[2], fl, scene.st.local_vision_mask, scene.st.reveal_all, &scene.st.player_types[..8], &scene.st.player_left[..8]);
                }
                // SCBW_REPSHOT_SELECT: the selection native/sel.txt (CAP_SELECT) set at that frame.
                while let Some((_, idx)) = sels.get(si).filter(|e| e.0 <= f) {
                    // A unit that died since the pick has no sprite: skip it (and drop dead
                    // units of the old selection, which a real selection would have lost).
                    let alive = |u: &u32| scene.st.units[*u as usize].sprite != bw::list::NIL;
                    let new: Vec<u32> = idx.iter().copied().filter(alive).collect();
                    if new.len() != idx.len() {
                        report += &format!("select@f{f}: dropped units without a sprite: {:?}\n", idx.iter().filter(|u| !new.contains(u)).collect::<Vec<_>>());
                    }
                    let old: Vec<u32> = scene.st.selected.iter().copied().filter(alive).collect();
                    scene.st.selected = old;
                    scene.set_selected(new);
                    // native/sel.txt writes the selection array only (no sprite flag 8), so 0x4ebe10
                    // never deselects a unit that leaves vision: do the same.
                    if nat_sel {
                        for &u in &scene.st.selected {
                            let sp = scene.st.units[u as usize].sprite as usize;
                            scene.st.sprites[sp].flags &= !8;
                        }
                    }
                    let desc: Vec<String> = scene.st.selected.iter().map(|&u| format!("{:#x}/p{}", scene.st.units[u as usize].unit_type, scene.st.units[u as usize].player)).collect();
                    report += &format!("select@f{f} {}\n", desc.join(" "));
                    si += 1;
                }
                if events.is_empty() {
                    scene.run_minimap_timers();
                }
                // native/events.txt (native_shots.sh, NATIVE_FULL): the minimap's timers
                // where 1.16.1 ran them, and its whole-screen grabs, in order.
                let mut map_done = false;
                while let Some(e) = events.get(ei).filter(|e| e.frame() <= f) {
                    ei += 1;
                    match e {
                        // 256: a palette cycling step (0x41e900).
                        Event::Timer(_, 256) => scene.ts.cycle.step(),
                        Event::Timer(_, id) => scene.minimap_timer(*id),
                        Event::Grab { name, cursor, mouse, .. } => {
                            // The screen of the captured frame (in the file name): at the grab
                            // 0x62848c has already moved on for the camera's next step.
                            let shot: Option<u32> = name.get(1..7).and_then(|n| n.parse().ok());
                            // The buffer dump of that frame was taken at the same point: the
                            // timers logged after it run after the map-only compare too.
                            if let (Some(sf), false, false) = (shot, map_done || shot.is_some_and(|x| shot_done.contains(&x)), hud) {
                                if let Some(&(_, sx, sy)) = shots.iter().find(|s| s.0 == sf && sf == f) {
                                    let pct = map_compare(&scene, dir, f, (sx, sy), dirty_screen.as_ref().map(|d| &d.pix[..]))?;
                                    total += pct;
                                    report += &format!("f{f} {pct:.2}%\n");
                                    map_done = true;
                                }
                            }
                            if let (Some(ui), Some(&(_, sx, sy))) = (ui.as_ref(), shots.iter().find(|s| Some(s.0) == shot)) {
                                let pct = full_compare(&scene, ui, dir, name, (0, *cursor as usize, mouse.0, mouse.1), (sx, sy), hud)?;
                                total += if hud { pct } else { 0.0 };
                                report += &format!("{} {}{pct:.2}%\n", name.trim_end_matches(".png"), if hud { "HUD " } else { "" });
                            }
                        }
                    }
                }
                // Debug: SCBW_SHOT_SPRITES="frame,x0,y0,x1,y1": the sprites in that map box
                // with their images (row lists), as re/ probes print 1.16.1's.
                if let Some(v) = std::env::var("SCBW_SHOT_SPRITES").ok().map(|v| v.split(',').filter_map(|n| n.parse::<i32>().ok()).collect::<Vec<_>>()).filter(|v| v.len() == 5 && v[0] as u32 == f) {
                    eprintln!("frame {f}");
                    for (row, l) in scene.st.sprite_rows.iter().enumerate() {
                        let mut sp = l.head;
                        while sp != bw::list::NIL {
                            let s = &scene.st.sprites[sp as usize];
                            if (v[1]..=v[3]).contains(&(s.x as i32)) && (v[2]..=v[4]).contains(&(s.y as i32)) {
                                eprintln!("row {row} sprite idx {sp} type {} vis {:#x} elev {} flags {:#x} pos ({},{})", s.sprite_id, s.visibility, s.elevation, s.flags, s.x, s.y);
                                if let Some((ui_, un)) = scene.st.units.iter().enumerate().find(|(_, un)| un.sprite == sp) {
                                    eprintln!("  (unit {ui_} type {:#x} status {:#x} order {:#x} resource {} anim {})", un.unit_type, un.status, un.order, un.resource_amount(), un.u8_at(0xd2));
                                }
                                let mut c = s.images.head;
                                while c != bw::list::NIL {
                                    let im = &scene.st.images[c as usize];
                                    eprintln!("  image {} mod {} flags {:#x} off ({},{}) frameset {} frame {}", im.image_id, im.modifier, im.flags, im.x, im.y, im.frameset, im.frame);
                                    c = im.link.next;
                                }
                            }
                            sp = s.link.next;
                        }
                    }
                }
                // The map-only shot: here unless the frame's grab came first (below).
                if !map_done && !hud && !shot_done.contains(&f) {
                    if let Some(&(_, sx, sy)) = shots.iter().find(|s| s.0 == f) {
                        let pct = map_compare(&scene, dir, f, (sx, sy), dirty_screen.as_ref().map(|d| &d.pix[..]))?;
                        total += pct;
                        report += &format!("f{f} {pct:.2}%\n");
                    }
                }
            }
            if dirty_screen.is_some() && !draws.is_empty() {
                println!("dirty cells: {} draws, {} identical, ours-only {}, native-only {}", dstats.0, dstats.1, dstats.2, dstats.3);
            }
            let n = report.lines().filter(|l| if hud { l.contains("HUD") } else { !l.contains("_full") }).count().max(1);
            report += &format!("mean {:.2}% over {n} shots\n", total / n as f64);
            std::fs::write(dir.join("report.txt"), &report)?;
            println!("mean {:.2}% over {n} shots; ours/, diff/ (native | ours | red = differs), report.txt in {}", total / n as f64, dir.display());
        }
        Some("repview") => {
            // repview <rep> <out dir> <frame>...: debug: play the replay as the viewer sees it
            // (commands, steps, message lines, minimap timers) and write the whole screen
            // at each listed frame (the camera follows SCBW_CAMERA_TILE x,y or the start).
            let mut a = view::Assets::load(files)?;
            let r = replay::Replay::parse(&std::fs::read(&args[1])?)?;
            let dir = std::path::Path::new(&args[2]);
            std::fs::create_dir_all(dir)?;
            let want: Vec<u32> = args[3..].iter().filter_map(|v| v.parse().ok()).collect();
            view::prepare_replay(&mut a, &r);
            let mut scene = view::Scene::from_replay(&a, &r)?;
            let mut ui = ui::Ui::load_with(&a.files, ["zerg", "terran", "protoss"][scene.local_race()], true)?;
            ui.skin.fx = Some(dlg::Effects::in_game(&scene.ts.cycle.pal, &ui.skin.tile, &bw::minimap::excluded_colors(scene.st.tileset)));
            eprintln!("slot colors {:?}, unit rows {:?}, minimap {:?}", r.header.slots.iter().take(8).map(|s| s.color).collect::<Vec<_>>(), (0..8).map(|p| scene.player_colors[p][4]).collect::<Vec<_>>(), &scene.minimap.player_colors[..8]);
            eprintln!("rgb unit {:?} minimap {:?}", (0..8).map(|p| scene.palette()[scene.player_colors[p][4] as usize]).collect::<Vec<_>>(), (0..8).map(|p| scene.palette()[scene.minimap.player_colors[p] as usize]).collect::<Vec<_>>());
            let (cx, cy) = std::env::var("SCBW_CAMERA_TILE").ok().and_then(|v| { let (x, y) = v.split_once(',')?; Some((x.parse::<i32>().ok()?, y.parse::<i32>().ok()?)) }).unwrap_or_else(|| { let s = scene.st.start_locations[std::env::var("SCBW_FOLLOW").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0)]; ((s.0 as i32 / 32 - 10).max(0), (s.1 as i32 / 32 - 6).max(0)) });
            let mut ci = 0;
            for frame in 0..=want.iter().copied().max().unwrap_or(0) {
                while ci < r.commands.len() && r.commands[ci].frame <= frame {
                    let c = &r.commands[ci];
                    if c.data[0] == 0x5c {
                        eprintln!("chat at frame {} owner {} sender {} {:?}", c.frame, c.owner, c.data[1], String::from_utf8_lossy(&c.data[2..]));
                    }
                    scene.replay_command(c.owner, &c.data);
                    ci += 1;
                }
                scene.st.screen_tile = (cx as u16, cy as u16);
                scene.step();
                scene.text_tick(&ui, bw::triggers::replay_frame_ms(scene.st.replay_speed as usize, scene.st.replay_mult as u32), true);
                scene.run_minimap_timers();
                if want.contains(&frame) {
                    let (mut idx, mut out) = (vec![0u8; 640 * 480], vec![0u32; 640 * 480]);
                    view::compose_with_cursor(&scene, Some(&ui), cx * 32, cy * 32, None, None, &mut idx, &mut out);
                    { let mut h = std::collections::BTreeMap::new(); for &v in &scene.minimap.pixels { *h.entry(v).or_insert(0) += 1; } eprintln!("minimap hist {h:?} geom {:?} wh {}x{}", view::minimap_geom(&scene), scene.minimap.w, scene.minimap.h); }
                    eprintln!("map rows nonzero {} terrain {:?} vis {}", idx[..640 * 380].iter().filter(|&&v| v != 0).count(), (scene.terrain.0, scene.terrain.1), scene.st.local_vision_mask);
                    eprintln!("frame {frame}: idx nonzero {} pal[100] {:?} mm nonzero {} cyc {:?} grey {}", idx.iter().filter(|&&v| v != 0).count(), scene.palette()[100], scene.minimap.pixels.iter().filter(|&&v| v != 0).count(), scene.ts.cycle.pal[100], scene.st.palette_grey);
                    {
                        let pal = &scene.ts.cycle.pal;
                        let (mw, mh) = (scene.minimap.w as usize, scene.minimap.h as usize);
                        let mut big = vec![0u32; mw * 4 * mh * 4];
                        for y in 0..mh * 4 {
                            for x in 0..mw * 4 {
                                let [r, g, b] = pal[scene.minimap.pixels[(y / 4) * mw + x / 4] as usize];
                                big[y * mw * 4 + x] = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                            }
                        }
                        write_png_rgb(dir.join(format!("mm{frame:06}.png")).to_str().unwrap(), mw * 4, mh * 4, &big)?;
                    }
                    write_png_rgb(dir.join(format!("f{frame:06}.png")).to_str().unwrap(), 640, 480, &out)?;
                }
            }
        }
        Some("smk") => {
            // smk <mpq path> <out prefix>: decode a Smacker video's frames to PNGs.
            let d = files.read(&args[1])?;
            let mut v = smk::Smk::parse(d).ok_or_else(|| std::io::Error::other("not a smacker file"))?;
            let mut i = 0;
            while v.next_frame() {
                let rgb: Vec<u32> = v.pixels.iter().map(|&c| { let [r, g, b] = v.palette[c as usize]; (r as u32) << 16 | (g as u32) << 8 | b as u32 }).collect();
                write_png_rgb(&format!("{}{i:02}.png", args[2]), v.w, v.h, &rgb)?;
                i += 1;
            }
            eprintln!("{}x{} {} frames, {} ms", v.w, v.h, v.frames, v.ms);
            let mut used: Vec<u8> = v.pixels.clone();
            used.sort();
            used.dedup();
            eprintln!("indices {used:?}");
        }
        Some("shot") => {
            let mut a = view::Assets::load(files)?;
            let chk = load_chk(&args[1])?;
            view::prepare_map(&mut a, &chk);
            let mut scene = view::Scene::new(&a, chk)?;
            // A .rep as the map: its header's players (the real game has them in 0x57eee0).
            if let Ok(r) = std::fs::read(&args[1]).and_then(|d| replay::Replay::parse(&d)) {
                for (p, s) in r.header.slots.iter().enumerate().take(8) {
                    scene.st.player_types[p] = s.kind;
                    scene.st.player_names[p] = s.name.clone();
                }
            }
            eprintln!("local player {} start {:?}", scene.local_player(), scene.st.start_locations[scene.local_player() as usize]);
            let frames: usize = args.get(5).and_then(|f| f.parse().ok()).unwrap_or(24);
            let (x, y) = (args[3].parse().unwrap_or(0), args[4].parse().unwrap_or(0));
            // 0x57f1d0: the screen position in tiles (the shown tiles refresh there).
            scene.st.screen_tile = (((x as i32).max(0) >> 5) as u16, ((y as i32).max(0) >> 5) as u16);
            // Debug: SCBW_SPAWN="kind,owner,x,y;..." creates units before stepping.
            if let Ok(spec) = std::env::var("SCBW_SPAWN") {
                for e in spec.split(';').filter(|e| !e.is_empty()) {
                    let v: Vec<i32> = e.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    if let [k, o, sx, sy] = v[..] {
                        scene.spawn(k as u16, o as u8, sx as i16, sy as i16);
                    }
                }
            }
            if let Some(m) = std::env::var("SCBW_MINERALS").ok().and_then(|v| v.parse().ok()) {
                let me = scene.local_player() as usize;
                scene.st.players.minerals[me] = m;
            }
            // Vision is computed by the first frame; selection and commands see only
            // visible units.
            scene.step();
            if let Some(n) = args.get(6).and_then(|v| v.parse::<usize>().ok()) {
                // Debug: select up to n of the local player's units in view.
                let me = scene.local_player();
                let mut sel: Vec<u32> = scene.units_in_rect(x, y, x + 640, y + 360).into_iter().filter(|&u| scene.st.units[u as usize].player == me).collect();
                sel.truncate(n.min(12));
                scene.set_selected(sel);
            }
            // Debug: SCBW_MOVE=x,y right-clicks there with the selection before stepping.
            if let Some((mx, my)) = std::env::var("SCBW_MOVE").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
            }) {
                scene.right_click((mx, my), false);
            }
            // Debug: SCBW_SELECT=x,y selects the unit at that map point.
            if let Some((sx, sy)) = std::env::var("SCBW_SELECT").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
            }) {
                let sel = scene.unit_at(sx, sy).into_iter().collect();
                scene.set_selected(sel);
            }
            // Debug: SCBW_PANEL_CLICK="x,y[,shift|ctrl]" clicks the status panel there.
            if let Ok(v) = std::env::var("SCBW_PANEL_CLICK") {
                let p: Vec<&str> = v.split(',').collect();
                if let (Some(x), Some(y), Ok(ui)) = (p.first().and_then(|s| s.parse().ok()), p.get(1).and_then(|s| s.parse().ok()), ui::Ui::load(&a.files, ["zerg", "terran", "protoss"][scene.local_race()])) {
                    let m = p.get(2).copied().unwrap_or("");
                    scene.status_click(&ui, x, y, m == "shift", m == "ctrl");
                    eprintln!("selected {:?}", scene.st.selected);
                }
            }
            // Debug: SCBW_KEYS="sm..." presses command card hotkeys with the selection.
            if let Ok(keys) = std::env::var("SCBW_KEYS") {
                let ui = ui::Ui::load(&a.files, ["zerg", "terran", "protoss"][scene.local_race()]).ok();
                for c in keys.chars() {
                    let card = scene.card();
                    let hit = card.iter().flatten().find(|(b, en)| {
                        *en && ui.as_ref().and_then(|u| u.stat_txt.get((b.enabled_str as usize).wrapping_sub(1))).and_then(|s| s.chars().next()).map(|h| h.to_ascii_lowercase()) == Some(c)
                    });
                    eprintln!("key {c}: {:?}", hit.map(|(b, _)| (b.pos, b.act)));
                    if let Some((b, _)) = hit {
                        let b = *b;
                        scene.press(&b, false);
                    }
                }
            }
            // Debug: SCBW_CLICK=x,y clicks the map while targeting (after SCBW_KEYS).
            if let Some((px, py)) = std::env::var("SCBW_CLICK").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
            }) {
                eprintln!("targeting {:?}", scene.targeting);
                scene.target_click((px, py), false);
                eprintln!("click error {}", scene.error);
            }
            // Debug: SCBW_PLACE=x,y places the building chosen with SCBW_KEYS.
            if let Some((px, py)) = std::env::var("SCBW_PLACE").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
            }) {
                scene.check_placement_tile(((px / 32) as i16, (py / 32) as i16));
                eprintln!("placing {:?} ok {}", scene.placing, scene.place_ok);
                scene.build();
            }
            // Debug: SCBW_TRAIN=type trains with the first selected unit; SCBW_BUILD=type,x,y
            // builds with it.
            if let Some(t) = std::env::var("SCBW_TRAIN").ok().and_then(|v| v.parse::<u16>().ok()) {
                scene.st.selected.retain(|&u| scene.st.units[u as usize].status & 2 != 0);
                if let Some(&u) = scene.st.selected.first() {
                    let me = scene.local_player();
                    let st = &mut scene.st;
                    eprintln!("train check {:?}", crate::view::with_data(&a, |d| st.can_make_unit(d, u, t, me)));
                }
                scene.send(&[0x1f, t as u8, (t >> 8) as u8]);
            }
            if let Some((t, bx, by)) = std::env::var("SCBW_BUILD").ok().and_then(|v| {
                let n: Vec<i32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                Some((*n.first()? as u16, *n.get(1)?, *n.get(2)?))
            }) {
                scene.st.selected.retain(|&u| scene.st.units[u as usize].unit_type == 7);
                scene.st.selected.truncate(1);
                let (tx, ty) = ((bx / 32) as i16, (by / 32) as i16);
                if let Some(&u) = scene.st.selected.first() {
                    let me = scene.local_player();
                    let st = &mut scene.st;
                    crate::view::with_data(&a, |d| eprintln!("build {tx},{ty} make {:?} order {:?} place {}", st.can_make_unit(d, u, t, me), st.can_issue_order(d, u, 0x1e, me), st.placement_check(d, u, me, tx, ty, t, 1, false, false, false)));
                }
                scene.placing = Some((0x1e, t));
                scene.check_placement_tile((tx, ty));
                scene.build();
            }
            for f in 0..frames {
                scene.turn_tick();
                scene.step();
                if std::env::var("SCBW_DEBUG").is_ok() && f % 50 == 0 {
                    for &u in &scene.st.selected {
                        let un = &scene.st.units[u as usize];
                        let s = &scene.st.sprites[un.sprite as usize];
                        eprintln!("f{f} u{u} order {:#x} st {} pos ({},{}) tgt {} res {}", un.order, un.order_state, s.x, s.y, un.order_target_unit as i32, un.resource_type);
                    }
                }
            }
            if std::env::var("SCBW_DEBUG").is_ok() {
                for (i, slot) in scene.card().iter().enumerate() {
                    if let Some((b, en)) = slot {
                        eprintln!("card {} icon {} cond {:#x} act {:#x} enabled {en}", i + 1, b.icon, b.cond, b.act);
                    }
                }
            }
            let ui = ui::Ui::load(&a.files, ["zerg", "terran", "protoss"][scene.local_race()]).ok();
            let (w, h) = (view::SCREEN_W as usize, view::SCREEN_H as usize);
            let (mut idx, mut rgb) = (vec![0u8; w * h], vec![0u32; w * h]);
            // Debug: SCBW_HOVER=type,sx,sy shows the placement box of `type` with the
            // cursor at screen point (sx, sy).
            let hover = std::env::var("SCBW_HOVER").ok().and_then(|v| {
                let n: Vec<i32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                Some((*n.first()? as u16, *n.get(1)?, *n.get(2)?))
            });
            // Debug: SCBW_ERROR=id shows stat_txt line id as an error.
            if let Some(e) = std::env::var("SCBW_ERROR").ok().and_then(|v| v.parse().ok()) {
                scene.show_error(e);
            }
            if let Some((t, sx, sy)) = hover {
                scene.placing = Some((0x1e, t));
                scene.check_placement((sx, sy), (x, y));
            }
            // Debug: SCBW_CURSOR=sx,sy draws the cursor the game would show there.
            let at = std::env::var("SCBW_CURSOR").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
            });
            let cursor = match at {
                Some((sx, sy)) => Some((scene.cursor_kind(ui.as_ref(), sx, sy, x, y, false), 0, sx, sy)),
                None => hover.map(|(_, sx, sy)| (0, 0, sx, sy)),
            };
            // Debug: SCBW_MENU=game|options|speed|sound|video|help|end opens that menu
            // (SCBW_MENU_REPLAY=1: as while watching a replay).
            let menu = std::env::var("SCBW_MENU").ok().and_then(|k| {
                use menu::Kind::*;
                let kind = match k.as_str() { "game" => Game, "options" => Options, "speed" => Speed, "sound" => Sound, "video" => Video, "help" => Help, "end" => EndMission, "objectives" => Objectives, "tips" => Tips, "vision" => ReplayVision, "save" => SaveGame, "load" => LoadGame, "fatal" => { menu::set_fatal(Some(b"The save failed.".to_vec())); Fatal }, _ => return None };
                let ctx = menu::Ctx { replay: std::env::var("SCBW_MENU_REPLAY").is_ok(), multiplayer: false, replay_speed: 6, ..Default::default() };
                let skin = &ui.as_ref()?.skin;
                let mut set = menu::Settings::default();
                let mut m = menu::Menu::open(kind, 0, &a.files, skin, ctx, &set);
                if let Some(m) = m.as_mut().filter(|m| m.kind == ReplayVision) {
                    scene.init_vision_menu(m, ctx.replay);
                }
                if let (Some(m), Some(u)) = (m.as_mut().filter(|m| m.kind == Objectives), ui.as_ref()) {
                    m.set_text(2, &view::objectives_text(&scene, u));
                }
                if let (Some(m), Some(u)) = (m.as_mut().filter(|m| m.kind == Tips), ui.as_ref()) {
                    m.open_tip(&u.skin, &u.tips, &mut set, None, scene.st.is_expansion);
                }
                // SCBW_MENU_INPUT="c x y;k s;..." clicks / presses keys (k esc, k enter).
                for step in std::env::var("SCBW_MENU_INPUT").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
                    let Some(cur) = m.as_mut() else { break };
                    let v: Vec<&str> = step.split_whitespace().collect();
                    let id = match v[..] {
                        ["c", x, y] => {
                            let (x, y) = (x.parse().unwrap_or(0), y.parse().unwrap_or(0));
                            cur.mouse(skin, x, y, true, &mut set);
                            cur.mouse(skin, x, y, false, &mut set)
                        }
                        ["k", "esc"] => cur.key(0x1b, &mut set),
                        ["k", "enter"] => cur.key(b'\r', &mut set),
                        ["k", c] => cur.key(c.as_bytes()[0], &mut set),
                        _ => None,
                    };
                    if let Some(id) = id.filter(|&id| !(cur.kind == Tips && cur.tips_button(skin, &ui.as_ref().unwrap().tips, id, &mut set, scene.st.is_expansion))) {
                        let (next, action) = cur.on_activate(id, &mut set, ctx);
                        eprintln!("menu {:?}: {id} -> {next:?} {action:?}", cur.kind);
                        m = next.and_then(|(k, depth)| menu::Menu::open(k, depth, &a.files, skin, ctx, &set));
                        if let Some(t) = m.as_mut().filter(|m| m.kind == Tips) {
                            t.open_tip(skin, &ui.as_ref().unwrap().tips, &mut set, None, scene.st.is_expansion);
                        }
                    }
                }
                eprintln!("settings {set:?}");
                m
            });
            if let Some(u) = ui.as_ref() {
                // Debug: SCBW_PTICKS=n runs n more 42 ms portrait ticks (the static fades, the video moves).
                scene.portrait_tick(u, 0, 2);
                for _ in 0..std::env::var("SCBW_PTICKS").ok().and_then(|v| v.parse().ok()).unwrap_or(0) {
                    scene.portrait_tick(u, 42, 2);
                }
                scene.text_tick(u, 0, true);
            }
            view::compose_with_cursor(&scene, ui.as_ref(), x, y, cursor, menu.as_ref(), &mut idx, &mut rgb);
            write_png_rgb(&args[2], w, h, &rgb)?;
        }
        Some("path") => {
            let chk = load_chk(&args[1])?;
            let ts = map::Tileset::load(&files, chk.tileset())?;
            let (w, h, walk) = map::walk_grid(&chk, &ts);
            let g = game::path::WalkGrid { w, h, walk };
            let n: Vec<i32> = args[2..6].iter().map(|v| v.parse().unwrap_or(0)).collect();
            let t = web_time::Instant::now();
            println!("{:?} in {:?}", g.find((n[0], n[1]), (n[2], n[3])), t.elapsed());
        }
        Some("sndcheck") => {
            // sndcheck: read and decode every sfxdata.dat sound (headless); print failures.
            let a = view::Assets::load(files)?;
            let names = dat::parse_tbl(&a.files.read("arr/sfxdata.tbl")?);
            let (mut ok, mut bad) = (0, 0);
            for (id, &file) in a.dat().sfxdata.file.iter().enumerate() {
                let Some(name) = (file as usize).checked_sub(1).and_then(|i| names.get(i)) else { continue };
                let path = format!("sound/{}", name.replace('\\', "/"));
                match a.files.read(&path) {
                    Ok(data) => match rodio::Decoder::new(std::io::Cursor::new(data)) {
                        Ok(dec) => {
                            use rodio::Source;
                            let (sr, ch) = (dec.sample_rate(), dec.channels());
                            let n = dec.count();
                            if n == 0 {
                                bad += 1;
                                println!("{id:#x} {path}: no samples ({sr} Hz, {ch} ch)");
                            } else {
                                ok += 1;
                                if id < 3 || std::env::var("SND_ALL").is_ok() {
                                    println!("{id:#x} {path}: {n} samples {sr} Hz {ch} ch");
                                }
                            }
                        }
                        Err(e) => {
                            bad += 1;
                            println!("{id:#x} {path}: decode: {e}");
                        }
                    },
                    Err(e) => {
                        bad += 1;
                        println!("{id:#x} {path}: read: {e}");
                    }
                }
            }
            println!("{ok} ok, {bad} failed");
            // The mixing path the viewer uses, without a device.
            if let Ok(data) = a.files.read("sound/Misc/Buzz.wav") {
                use rodio::Source;
                let (mx, src) = rodio::mixer::mixer(std::num::NonZero::new(2).unwrap(), std::num::NonZero::new(48000).unwrap());
                mx.add(rodio::Decoder::new(std::io::Cursor::new(data)).unwrap().amplify(0.6));
                let v: Vec<f32> = src.take(48000).collect();
                let peak = v.iter().fold(0f32, |m, x| m.max(x.abs()));
                println!("mixer: {} samples, peak {peak}", v.len());
            }
        }
        Some("units") => {
            let chk = load_chk(&args[1])?;
            for r in chk.section(b"UNIT").unwrap_or(&[]).chunks_exact(36) {
                let r16 = |o: usize| u16::from_le_bytes([r[o], r[o + 1]]);
                let res = u32::from_le_bytes(r[20..24].try_into().unwrap());
                println!("kind {:3} owner {:2} at ({:4},{:4}) resources {res}", r16(8), r[16], r16(4), r16(6));
            }
        }
        Some("walk") => {
            let chk = load_chk(&args[1])?;
            let ts = map::Tileset::load(&files, chk.tileset())?;
            let (w, h, g) = map::walk_grid(&chk, &ts);
            let mut pal = [[0u8; 3]; 256];
            pal[1] = [255, 255, 255];
            let img: Vec<u8> = g.iter().map(|&b| b as u8).collect();
            write_png(&args[2], w, h, &img, &pal)?;
        }
        Some("mapdump") => {
            // Differential-test inputs/outputs for re/emu_map.py: mapdump <map> <dir>
            let chk = load_chk(&args[1])?;
            let dir = std::path::Path::new(&args[2]);
            std::fs::create_dir_all(dir)?;
            let name = map::TILESETS[chk.tileset()];
            let vf4 = files.read(&format!("tileset/{name}.vf4"))?;
            let cv5 = files.read(&format!("tileset/{name}.cv5"))?;
            let ts = bw::map::TilesetData {
                vf4: vf4.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
                cv5: cv5.clone(),
            };
            let (w, h) = chk.dims();
            let mtxm = chk.mtxm();
            let mut m = bw::map::GameMap::new(w as u16, h as u16, &ts);
            m.load_mtxm(&ts, &mtxm);
            m.build_minitiles(&ts);
            let le16 = |v: &[u16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            let le32 = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            std::fs::write(dir.join("dims"), le16(&[w as u16, h as u16]))?;
            std::fs::write(dir.join("mtxm"), &mtxm)?;
            std::fs::write(dir.join("chk"), load_chk_raw(&args[1])?)?;
            std::fs::write(dir.join("tileset"), [chk.tileset() as u8])?;
            std::fs::write(dir.join("vf4"), &vf4)?;
            std::fs::write(dir.join("cv5"), &cv5)?;
            std::fs::write(dir.join("tile_flags"), le32(&m.tile_flags[..w * h]))?;
            std::fs::write(dir.join("megatiles"), le16(&m.megatiles[..w * h]))?;
            std::fs::write(dir.join("minitiles"), &m.minitiles)?;
            if let Some(mut sai) = bw::sai::create(&mut m, &ts) {
                // Region path searches between pseudo-random points.
                let mut seed = 12345u32;
                let mut rnd = |n: u32| {
                    seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                    (seed >> 8) % n
                };
                let (pw, ph) = (w as u32 * 32, h as u32 * 32);
                let mut tests = Vec::new();
                let mut out = Vec::new();
                for _ in 0..200 {
                    let mut ctx = bw::path::PathCtx::default();
                    ctx.start = (rnd(pw) as i16, rnd(ph) as i16);
                    ctx.target = (rnd(pw) as i16, rnd(ph) as i16);
                    tests.extend_from_slice(&le16(&[ctx.start.0 as u16, ctx.start.1 as u16, ctx.target.0 as u16, ctx.target.1 as u16]));
                    bw::path::find_path_regions(&mut sai, &mut ctx, [0; 4]);
                    out.extend_from_slice(&ctx.layout());
                }
                std::fs::write(dir.join("path_tests"), &tests)?;
                std::fs::write(dir.join("path_regions"), out)?;
                // Full searches for a marine.
                let dat = dat::Dat::load(&files)?;
                let dims = |t: u16| {
                    let d = dat.units.dimensions[t as usize];
                    [d as i16, (d >> 16) as i16, (d >> 32) as i16, (d >> 48) as i16]
                };
                let unit_type = 0u16;
                let mut out = Vec::new();
                let mut walker = bw::short_path::Walker::default();
                for t in tests.chunks_exact(8) {
                    let r = |i: usize| i16::from_le_bytes([t[i], t[i + 1]]);
                    let mut ctx = bw::path::PathCtx { start: (r(0), r(2)), target: (r(4), r(6)), ..Default::default() };
                    let mut env = bw::short_path::Env { sai: &mut sai, st: None, unit: None, search: None, map_w: w as u16 * 32, map_h: h as u16 * 32, dims: &dims, unit_type };
                    bw::path::find_path(&mut env, &mut walker, &mut ctx);
                    out.extend_from_slice(&ctx.layout());
                }
                let d = dims(unit_type);
                std::fs::write(dir.join("path_unit"), le16(&[unit_type, d[0] as u16, d[1] as u16, d[2] as u16, d[3] as u16]))?;
                std::fs::write(dir.join("path_full"), out)?;
                std::fs::write(dir.join("sai"), bw::sai::layout(&sai))?;
                std::fs::write(dir.join("contours"), bw::sai::contours_layout(sai.contours.as_ref().unwrap()))?;
            }
        }
        Some("render") => {
            let chk = load_chk(&args[1])?;
            let ts = map::Tileset::load(&files, chk.tileset())?;
            let (w, h, img) = map::render_terrain(&chk, &ts);
            write_png(&args[2], w, h, &img, &ts.palette)?;
        }
        _ => eprintln!(
            "usage: scbw extract <path> <out> | dat | render <map> <out.png> | view <map> | shot <map> <out.png> <x> <y> [frames]"
        ),
    }
    Ok(())
}

/// One line of unit state, matching re/emu_game.py's trace of 1.16.1 memory.
fn bullet_trace(st: &bw::State, f: u32) -> String {
    let mut out = format!("f{f} bul");
    let mut b = st.bullets.active.head;
    while b != bw::list::NIL {
        let bu = &st.bullets.pool[b as usize];
        let t = if bu.target == bw::list::NIL { "-".to_string() } else { bu.target.to_string() };
        out += &format!(
            " w{},st{},{},{},t{},tm{},fl{},s{}",
            bu.weapon, bu.state, bu.fl.pos.0, bu.fl.pos.1, t, bu.remaining_time, bu.flags, (bu.sprite != bw::list::NIL) as u8
        );
        b = bu.link.next;
    }
    out
}

/// FNV-1a over the per-tile fog bytes (low byte of each tile flag).
fn fog_trace(st: &bw::State, f: u32) -> String {
    let (w, h) = (st.terrain.width as usize, st.terrain.height as usize);
    let mut x = 0x811c9dc5u32;
    for &t in &st.terrain.tile_flags[..w * h] {
        x = (x ^ (t & 0xff)).wrapping_mul(0x01000193);
    }
    format!("f{f} fog {x:#x}")
}

fn tile_trace(st: &bw::State, f: u32) -> String {
    let m = &st.terrain;
    if let Ok(path) = std::env::var("TILEDUMP") {
        // Raw tile map + tile flags at frame TILEDUMP_AT, as re/emu_game.py writes them.
        if std::env::var("TILEDUMP_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(0) == f {
            let n = m.width as usize * m.height as usize;
            let mut out: Vec<u8> = m.mtxm[..n].iter().flat_map(|t| t.to_le_bytes()).collect();
            out.extend(m.tile_flags[..n].iter().flat_map(|t| t.to_le_bytes()));
            let _ = std::fs::write(path, out);
        }
    }
    let mut x = 0x811c9dc5u32;
    for i in 0..m.width as usize * m.height as usize {
        let [a, b] = m.mtxm[i].to_le_bytes();
        let [_, _, c, e] = m.tile_flags[i].to_le_bytes();
        for v in [a, b, c, e] {
            x = (x ^ v as u32).wrapping_mul(0x01000193);
        }
    }
    format!("f{f} tile {x:#x}")
}

fn thingy_trace(st: &bw::State, f: u32) -> String {
    let mut out = format!("f{f} th");
    let mut t = st.active_thingies.head;
    while t != bw::list::NIL {
        let s = &st.sprites[st.thingies[t as usize].sprite as usize];
        let im = &st.images[s.main_image as usize];
        out += &format!(" {},{},{},{},{},{}", s.sprite_id, s.x, s.y, im.iscript.pc, im.iscript.wait, im.frameset);
        t = st.thingies[t as usize].link.next;
    }
    out
}

fn unit_trace(st: &bw::State, f: u32, u: u32) -> String {
    let un = &st.units[u as usize];
    if un.sprite == bw::list::NIL {
        return format!("f{f} u{u} gone");
    }
    let s = &st.sprites[un.sprite as usize];
    let fl = &un.fl;
    format!(
        "f{f} u{u} pos {},{} order {:#x} ost {} mv {:#x} mt {},{} nw {},{} ntw {},{} fl {:#x} dir {} vdir {} ddir {} spd {} nspd {} top {} exact {},{} vel {},{} status {:#x} path {} ot {} mot {} hp {} sh {} gcd {} tgt {} vis {} str {},{}",
        s.x, s.y, un.order, un.order_state, un.movement_state, fl.move_target.0, fl.move_target.1,
        fl.next_waypoint.0, fl.next_waypoint.1, fl.next_target_waypoint.0, fl.next_target_waypoint.1,
        fl.flags, fl.heading, fl.velocity_dir_prev, fl.desired_dir, fl.speed, fl.next_speed, fl.top_speed,
        fl.exact.0, fl.exact.1, fl.velocity.0, fl.velocity.1, un.status, (un.path != bw::list::NIL) as u8, un.order_process_timer, un.main_order_timer,
        un.hp, un.shields, un.ground_cooldown,
        if un.order_target_unit == bw::list::NIL { "-".to_string() } else { un.order_target_unit.to_string() },
        s.visibility,
        un.air_strength,
        un.ground_strength
    )
}

/// SCBW_CAMERA: a `scbw repcam` file; the screen position set after each frame.
fn load_camera() -> std::collections::HashMap<u32, (i32, i32)> {
    load_camera_or(None)
}

/// SCBW_CAMERA, else `default` (repshot: <shots dir>/camera.txt, written by
/// native_shots.sh, so ours follows the same camera as the native shots).
fn load_camera_or(default: Option<&std::path::Path>) -> std::collections::HashMap<u32, (i32, i32)> {
    let path = match std::env::var("SCBW_CAMERA") {
        Ok(p) => std::path::PathBuf::from(p),
        Err(_) => match default {
            Some(p) if p.exists() => p.to_path_buf(),
            _ => return Default::default(),
        },
    };
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let v: Vec<i32> = l.split_whitespace().filter_map(|n| n.parse().ok()).collect();
            (v.len() == 3).then(|| (v[0] as u32, (v[1], v[2])))
        })
        .collect()
}

/// Headless game from the glue (`scbw glue out.png`, game started): steps
/// SCBW_GLUE_SHOT_FRAMES (default 24) frames, then writes the game screen centered on the
/// local player's start location.
pub(crate) fn shot_setup(a: &mut view::Assets, mut g: view::GameSetup, out: &str) -> std::io::Result<()> {
    view::prepare_setup(a, &mut g);
    let a: &view::Assets = a;
    let mut scene = view::Scene::for_setup(a, &g)?;
    let frames: usize = std::env::var("SCBW_GLUE_SHOT_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(24);
    scene.step();
    for _ in 0..frames {
        scene.step();
    }
    // SCBW_END_AT=<frame>[d]: run on to the victory (defeat) dialog and show it.
    let mut end = 0;
    if std::env::var_os("SCBW_END_AT").is_some() {
        for _ in 0..3000 {
            end = std::mem::take(&mut scene.st.trig.end_request);
            if end != 0 {
                break;
            }
            scene.step();
        }
    }
    let (sx, sy) = scene.st.start_locations[scene.local_player() as usize];
    let (x, y) = ((sx as i32 - 320).max(0), (sy as i32 - 180).max(0));
    scene.st.screen_tile = ((x >> 5) as u16, (y >> 5) as u16);
    let ui = ui::Ui::load(&a.files, ["zerg", "terran", "protoss"][scene.local_race()]).ok();
    let (w, h) = (view::SCREEN_W as usize, view::SCREEN_H as usize);
    let (mut idx, mut rgb) = (vec![0u8; w * h], vec![0u32; w * h]);
    // SCBW_MENU=objectives: the in-game Objectives menu (0x4c9de0) over the game start.
    let objectives = std::env::var("SCBW_MENU").is_ok_and(|k| k == "objectives");
    let menu = ui.as_ref().filter(|_| end != 0 || objectives).and_then(|u| {
        let ctx = menu::Ctx { replay: false, multiplayer: false, replay_speed: 0, ..Default::default() };
        if end == 0 {
            let mut m = menu::Menu::open(menu::Kind::Objectives, 0, &a.files, &u.skin, ctx, &menu::Settings::default())?;
            m.set_text(2, &view::objectives_text(&scene, u));
            return Some(m);
        }
        let kind = if end == 2 { menu::Kind::Defeat } else { menu::Kind::Victory };
        menu::Menu::open(kind, 0, &a.files, &u.skin, ctx, &menu::Settings::default())
    });
    view::compose_with_cursor(&scene, ui.as_ref(), x, y, None, menu.as_ref(), &mut idx, &mut rgb);
    write_png_rgb(out, w, h, &rgb)
}

/// Test hook (`scbw glue <png>` with SCBW_GLUE_GAME="<frames>[ win|lose]"): runs the game
/// headless for that many frames, ends it for the local player like the 0x6d5a6c cheat
/// bits 0x80 (victory, "there is no cow level") / 0x40 (defeat) do in 0x48a200, runs on to
/// the end dialog request (0x48a410) and takes the dialog's OK (result 6 / 7, 0x4e0710).
pub(crate) fn headless_game(a: &mut view::Assets, mut g: view::GameSetup, spec: &str) -> std::io::Result<Option<view::GameEnd>> {
    view::prepare_setup(a, &mut g);
    let a: &view::Assets = a;
    let mut scene = view::Scene::for_setup(a, &g)?;
    let mut it = spec.split_whitespace();
    let frames: usize = it.next().and_then(|f| f.parse().ok()).unwrap_or(0);
    for _ in 0..=frames {
        scene.step();
    }
    let mut word = it.next();
    // "save <name>": the game saved as the in-game dialog's Ok would (command 6), then
    // the glue goes on (no game end).
    if word == Some("save") {
        let name = it.next().unwrap_or("save");
        let env = crate::menu::save_env();
        let path = crate::saveload::save_path(&env.exe_dir, &env.profile, env.multi, env.expansion, false, name)
            
            .ok_or_else(|| std::io::Error::other("no save path"))?;
        let f = scene.save_file(name.as_bytes(), env.multi).ok_or_else(|| std::io::Error::other("save failed"))?;
        std::fs::write(crate::saveload::host(&path), f)?;
        eprintln!("saved {path}");
        return Ok(None);
    }
    match word.take() {
        Some("win") => scene.st.game_options |= 0x80,
        Some("lose") => scene.st.game_options |= 0x40,
        _ => {}
    }
    for _ in 0..3000 {
        if std::mem::take(&mut scene.st.trig.end_request) != 0 {
            return Ok(Some(scene.game_end()));
        }
        scene.step();
    }
    Ok(None)
}

fn load_chk(path: &str) -> std::io::Result<map::Chk> {
    Ok(map::Chk::parse(&load_chk_raw(path)?))
}

fn load_chk_raw(path: &str) -> std::io::Result<Vec<u8>> {
    if path.to_ascii_lowercase().ends_with(".rep") {
        return Ok(replay::Replay::parse(&std::fs::read(path)?)?.chk);
    }
    if path.to_ascii_lowercase().ends_with(".chk") {
        return std::fs::read(path);
    }
    mpq::Mpq::open(path.as_ref())?.read("staredit\\scenario.chk")
}

pub(crate) fn write_png(path: &str, w: usize, h: usize, idx: &[u8], pal: &[[u8; 3]; 256]) -> std::io::Result<()> {
    let mut enc = png::Encoder::new(std::fs::File::create(path)?, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    let rgb: Vec<u8> = idx.iter().flat_map(|&i| pal[i as usize]).collect();
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

pub(crate) fn write_png_rgb(path: &str, w: usize, h: usize, px: &[u32]) -> std::io::Result<()> {
    let mut enc = png::Encoder::new(std::fs::File::create(path)?, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    let rgb: Vec<u8> = px.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8]).collect();
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

/// Apply a bwsim SCBW_MOVE spec to the created units (see `bwsim`).
fn apply_moves(st: &mut bw::State, d: &bw::Data, made: &[u32], m: &str) {
    // "x,y" for every unit, or "x,y;x,y;..." cycled over the units.
    // "@k" attacks the k-th created unit (AttackUnit, order 0xa).
    let v: Vec<&str> = m.split(';').filter(|p| !p.is_empty()).collect();
    if v.is_empty() {
        return;
    }
    // Group commands: "R<x>,<y>[q]" / "R@k[q]" right-click, "T<order>:<x>,<y>[q]" /
    // "T<order>:@k[q]" targeted order, with every created player-0 unit selected.
    let mut sel: Vec<u32> = made.iter().copied().filter(|&u| st.units[u as usize].player == 0).take(12).collect();
    if made.is_empty() {
        // Melee start: player 0's workers.
        sel = (0..st.units.len() as u32)
            .filter(|&u| {
                let un = &st.units[u as usize];
                un.sprite != bw::list::NIL && un.player == 0 && matches!(un.unit_type, 7 | 0x29 | 0x40)
            })
            .take(12)
            .collect();
    }
    for p in v.iter().filter(|p| p.starts_with(['S', 'A', 'D', 'H', 'P'])) {
        // "S<i>,<j>,..." select / add / remove created units (0x09-0x0b); "H<action>:<group>" hotkey 0x13.
        let units = if made.is_empty() { &sel[..] } else { made };
        if let Some(h) = p.strip_prefix('P') {
            // "P<hex>": a raw command packet from player 0 (0x4865d0), in order with the selections.
            let pkt: Vec<u8> = (0..h.len()).step_by(2).filter_map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok()).collect();
            let cur = bw::select::selection_units(&st.selections[0]).to_vec();
            st.rng.enabled = true;
            st.execute_command(d, 0, 0, &cur, &pkt);
            st.rng.enabled = false;
            continue;
        }
        let pkt: Vec<u8> = if let Some(b) = p.strip_prefix('H') {
            let (a, g) = b.split_once(':').unwrap_or(("0", "0"));
            vec![0x13, a.parse().unwrap_or(0), g.parse().unwrap_or(0)]
        } else {
            // "#n" is unit array index n rather than the n-th created unit.
            let ids: Vec<u32> = p[1..]
                .split(',')
                .filter_map(|n| match n.strip_prefix('#') {
                    Some(r) => r.parse().ok(),
                    None => n.parse::<usize>().ok().map(|i| units[i]),
                })
                .collect();
            let mut pkt = vec![[9, 10, 11]["SAD".find(&p[..1]).unwrap_or(0)], ids.len() as u8];
            for u in ids {
                pkt.extend((st.unit_handle(u) as u16).to_le_bytes());
            }
            pkt
        };
        st.execute_command(d, 0, 0, &[], &pkt);
    }
    for p in v.iter().filter(|p| p.starts_with('K')) {
        // "K<op>[:<u16>]": cancel command 0x18 / 0x19 / 0x20 with player 0's selection.
        let (op, arg) = p[1..].split_once(':').unwrap_or((&p[1..], "0"));
        let num = |s: &str| s.strip_prefix("0x").map_or_else(|| s.parse().unwrap_or(0), |h| u16::from_str_radix(h, 16).unwrap_or(0));
        let mut pkt = vec![num(op) as u8];
        pkt.extend(num(arg).to_le_bytes());
        let sel = bw::select::selection_units(&st.selections[0]).to_vec();
        st.execute_command(d, 0, 0, &sel, &pkt);
    }
    for p in v.iter().filter(|p| p.starts_with('M')) {
        // "M<type>": every player-0 larva morphs into <type> (0x4c1990).
        let t = p[1..].strip_prefix("0x").map_or_else(|| p[1..].parse().unwrap_or(0), |h| u16::from_str_radix(h, 16).unwrap_or(0));
        let larvae: Vec<u32> = (0..st.units.len() as u32)
            .filter(|&u| {
                let un = &st.units[u as usize];
                un.sprite != bw::list::NIL && un.player == 0 && un.unit_type == 0x23
            })
            .take(12)
            .collect();
        st.command_unit_morph(&d, 0, &larvae, t);
    }
    for p in v.iter().filter(|p| p.starts_with(['R', 'T'])) {
        let q = p.ends_with('q');
        let mut body = p[1..].trim_end_matches('q');
        let mut order = 0u8;
        if p.starts_with('T') {
            let (o, b) = body.split_once(':').unwrap_or(("0", body));
            order = o.strip_prefix("0x").map_or_else(|| o.parse().unwrap_or(0), |h| u8::from_str_radix(h, 16).unwrap_or(0));
            body = b;
        }
        let (pos, t) = if let Some(k) = body.strip_prefix('@') {
            let t = made[k.parse::<usize>().unwrap_or(0)];
            let s = &st.sprites[st.units[t as usize].sprite as usize];
            ((s.x, s.y), t)
        } else {
            let xy: Vec<i16> = body.split(',').filter_map(|n| n.parse().ok()).collect();
            ((xy[0], xy[1]), bw::list::NIL)
        };
        if p.starts_with('R') {
            st.command_right_click(&d, 0, &sel, pos, t, 0xe4, q);
        } else {
            st.command_targeted_order(&d, 0, &sel, pos, t, 0xe4, order, q);
        }
    }
    let units = if made.is_empty() { sel.clone() } else { made.to_vec() };
    for (i, &u) in units.iter().enumerate() {
        let p = v[i % v.len()];
        if p.starts_with(['R', 'T', 'M', 'S', 'A', 'D', 'H', 'K', 'P']) {
            continue;
        }
        if let Some(t) = p.strip_prefix('t') {
            // "t<type>[x<count>]"
            let (t, n) = t.split_once('x').map_or((t, 1), |(a, b)| (a, b.parse().unwrap_or(1)));
            let t: u16 = t.parse().unwrap_or(0);
            for _ in 0..n {
                st.command_train(&d, u, t);
            }
            continue;
        }
        if let Some(rest) = p.strip_prefix('b') {
            // "b<order>:<type>:<tx>,<ty>"
            let f: Vec<i32> = rest.split([':', ',']).map(|n| n.strip_prefix("0x").map_or_else(|| n.parse().unwrap_or(0), |h| i32::from_str_radix(h, 16).unwrap_or(0))).collect();
            if let [o, t, tx, ty] = f[..] {
                st.command_build(&d, u, o as u8, tx as i16, ty as i16, t as u16);
            }
            continue;
        }
        if let Some(rest) = p.strip_prefix('o') {
            let (o, xy) = rest.split_once(':').unwrap_or(("0", "0,0"));
            let o = if let Some(h) = o.strip_prefix("0x") { u8::from_str_radix(h, 16).unwrap_or(0) } else { o.parse().unwrap_or(0) };
            if let Some(k) = xy.strip_prefix('@') {
                let t = made[k.parse::<usize>().unwrap_or(0)];
                let s = &st.sprites[st.units[t as usize].sprite as usize];
                let pos = (s.x, s.y);
                st.order_target(&d, u, o, pos, t);
                continue;
            }
            let v: Vec<i16> = xy.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            let mut t = bw::list::NIL;
            let mut a = st.visible_units.head;
            while a != bw::list::NIL {
                let s = &st.sprites[st.units[a as usize].sprite as usize];
                if (s.x, s.y) == (v[0], v[1]) {
                    t = a;
                }
                a = st.units[a as usize].link.next;
            }
            let pos = (v[0], v[1]);
            st.order_target(&d, u, o, pos, t);
            continue;
        }
        if let Some(k) = p.strip_prefix('@') {
            let t = made[k.parse::<usize>().unwrap_or(0)];
            let s = &st.sprites[st.units[t as usize].sprite as usize];
            let pos = (s.x, s.y);
            st.order_target(&d, u, 0xa, pos, t);
            continue;
        }
        let t: Vec<i16> = p.split(',').filter_map(|n| n.trim().parse().ok()).collect();
        st.order_target(&d, u, 6, (t[0], t[1]), bw::list::NIL);
    }
}

/// The VER chunk of a scenario.chk (0 when missing).
fn map_ver(chk: &[u8]) -> u16 {
    let mut o = 0;
    while o + 8 <= chk.len() {
        let len = i32::from_le_bytes(chk[o + 4..o + 8].try_into().unwrap());
        if &chk[o..o + 4] == b"VER " && len >= 2 && o + 10 <= chk.len() {
            return u16::from_le_bytes([chk[o + 8], chk[o + 9]]);
        }
        if len < 0 {
            break;
        }
        o += 8 + len as usize;
    }
    0
}

/// A line of native/events.txt (re/native_shots_gdb.py).
enum Event {
    /// "T frame id": a minimap timer fired.
    Timer(u32, u16),
    /// "G frame file cursor mx my sx sy": the X screen was grabbed.
    Grab { frame: u32, name: String, cursor: u32, mouse: (i32, i32), screen: (i32, i32) },
}

impl Event {
    fn frame(&self) -> u32 {
        match self {
            Event::Timer(f, _) | Event::Grab { frame: f, .. } => *f,
        }
    }
}

fn load_events(p: &std::path::Path) -> Vec<Event> {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let v: Vec<&str> = l.split_whitespace().collect();
            let n = |i: usize| v.get(i).and_then(|s| s.parse::<i64>().ok());
            match v.first()? {
                &"T" => Some(Event::Timer(n(1)? as u32, n(2)? as u16)),
                &"G" => Some(Event::Grab { frame: n(1)? as u32, name: v.get(2)?.to_string(), cursor: n(3)? as u32, mouse: (n(4)? as i32, n(5)? as i32), screen: (n(6)? as i32, n(7)? as i32) }),
                _ => None,
            }
        })
        .collect()
}

/// Compare native/<name> (a whole-screen grab) with our whole screen now (screen at
/// `screen`, the cursor drawn): writes diff_full/<name>, returns the share that differs.
fn full_compare(scene: &view::Scene, ui: &ui::Ui, dir: &std::path::Path, name: &str, cursor: (usize, usize, i32, i32), screen: (i32, i32), hud: bool) -> std::io::Result<f64> {
    let file = std::fs::File::open(dir.join("native").join(name))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    // ImageMagick writes paletted / gray PNGs: expand to RGB(A).
    dec.set_transformations(png::Transformations::EXPAND);
    let mut rd = dec.read_info()?;
    let mut nb = vec![0; rd.output_buffer_size().unwrap_or(0)];
    let info = rd.next_frame(&mut nb)?;
    let (fw, fh) = (640usize, 480usize);
    let ch = info.line_size / info.width as usize;
    let mut idx = vec![0u8; fw * fh];
    let mut ours = vec![0u32; fw * fh];
    view::compose_with_cursor(scene, Some(ui), screen.0, screen.1, Some(cursor), None, &mut idx, &mut ours);
    let mut side = vec![0u32; fw * 3 * fh];
    let (mut bad, mut seen) = (0, 0);
    // HUD mode (SCBW_REPSHOT_HUD): only the console's opaque pixels, minus the portrait box
    // (it animates on real time) and the minimap, plus the resource bar at the top right.
    let mut mask = vec![!hud; fw * fh];
    if hud {
        let y0 = fh - ui.console.h;
        for y in 0..ui.console.h {
            for x in 0..ui.console.w.min(fw) {
                mask[(y0 + y) * fw + x] = ui.console.px[y * ui.console.w + x] != 0;
            }
        }
        let (ox, oy, _) = view::minimap_geom(scene);
        let mut hole = vec![(ox - 3, oy - 3, ox + scene.minimap.w as i32 + 3, oy + scene.minimap.h as i32 + 3)];
        if let Some((l, t, r, b)) = ui.statport.screen_rect(1) {
            hole.push((l, t, r + 1, b + 1));
        }
        for (l, t, r, b) in hole {
            for y in t.max(0)..b.min(fh as i32) {
                for x in l.max(0)..r.min(fw as i32) {
                    mask[y as usize * fw + x as usize] = false;
                }
            }
        }
        for y in 0..18 {
            for x in 340..fw {
                mask[y * fw + x] = true;
            }
        }
    }
    for y in 0..fh.min(info.height as usize) {
        for x in 0..fw.min(info.width as usize) {
            let o = (y * info.width as usize + x) * ch;
            let n = (nb[o] as u32) << 16 | (nb[o + 1] as u32) << 8 | nb[o + 2] as u32;
            let us = ours[y * fw + x] & 0xffffff;
            side[y * fw * 3 + x] = n;
            side[y * fw * 3 + fw + x] = us;
            let m = mask[y * fw + x];
            side[y * fw * 3 + 2 * fw + x] = if !m { n >> 3 & 0x1f1f1f } else if n == us { n >> 2 & 0x3f3f3f } else { 0xff0000 };
            bad += (m && n != us) as usize;
            seen += m as usize;
        }
    }
    std::fs::create_dir_all(dir.join("diff_full"))?;
    write_png_rgb(dir.join("diff_full").join(name).to_str().unwrap(), fw * 3, fh, &side)?;
    Ok(bad as f64 * 100.0 / seen.max(1) as f64)
}

/// Compare native/fNNNNNN.png (1.16.1's game buffer: the map, rows 0..400) with ours at
/// `screen`: writes ours/ and diff/, returns the share that differs.
/// native/draws.txt: "D <frame> <x> <y> <hex bits>" per draw; the bits are the 40 x 25 flagged
/// cells, row major, cell 0 the lowest bit. Draws before the game starts (frame 0) are left out.
fn load_draws(path: &std::path::Path) -> Vec<(u32, i32, i32, Vec<u8>)> {
    let Ok(t) = std::fs::read_to_string(path) else { return Vec::new() };
    t.lines()
        .filter_map(|l| {
            let v: Vec<&str> = l.split_whitespace().collect();
            let f: u32 = v.get(1)?.parse().ok()?;
            // "C <frame>": a palette cycling step (0x41e900), kept as a draw at x = i32::MIN.
            if v.first() == Some(&"C") {
                return (f > 0).then_some((f, i32::MIN, 0, Vec::new()));
            }
            let (x, y) = (v.get(2)?.parse().ok()?, v.get(3)?.parse().ok()?);
            let hex = v.get(4)?;
            let mut bits = vec![0u8; 1000];
            for (i, ch) in hex.chars().rev().enumerate() {
                let n = ch.to_digit(16)?;
                for b in 0..4 {
                    if n >> b & 1 != 0 && i * 4 + b < 1000 {
                        bits[i * 4 + b] = 1;
                    }
                }
            }
            (f > 0).then_some((f, x, y, bits))
        })
        .collect()
}

fn map_compare(scene: &view::Scene, dir: &std::path::Path, f: u32, (sx, sy): (i32, i32), kept: Option<&[u8]>) -> std::io::Result<f64> {
    let (w, h) = (640usize, 400usize);
    let mut idx = vec![0u8; w * h];
    match kept {
        Some(k) => idx.copy_from_slice(k),
        None => scene.draw(sx, sy, w as i32, h as i32, &mut idx),
    }
    let pal = &scene.ts.cycle.pal;
    let ours: Vec<[u8; 3]> = idx.iter().map(|&i| pal[i as usize]).collect();
    let name = format!("f{f:06}.png");
    write_png(dir.join("ours").join(&name).to_str().unwrap(), w, h, &idx, pal)?;
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(dir.join("native").join(&name))?));
    let mut rd = dec.read_info()?;
    let mut buf = vec![0; rd.output_buffer_size().unwrap_or(0)];
    let info = rd.next_frame(&mut buf)?;
    let nw = info.width as usize;
    let native = |x: usize, y: usize| [buf[(y * nw + x) * 3], buf[(y * nw + x) * 3 + 1], buf[(y * nw + x) * 3 + 2]];
    let mut side = vec![0u32; w * 3 * h];
    let mut bad = 0;
    for y in 0..h {
        for x in 0..w {
            let (n, o) = (native(x, y), ours[y * w + x]);
            let rgb = |c: [u8; 3]| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
            side[y * w * 3 + x] = rgb(n);
            side[y * w * 3 + w + x] = rgb(o);
            side[y * w * 3 + 2 * w + x] = if n == o { rgb(n) >> 2 & 0x3f3f3f } else { 0xff0000 };
            bad += (n != o) as usize;
        }
    }
    write_png_rgb(dir.join("diff").join(&name).to_str().unwrap(), w * 3, h, &side)?;
    // SCBW_REPSHOT_IDX=1: where the differing pixels are in palette terms (our index): the
    // share inside the tileset's color-cycling ranges is phase, not drawing.
    if std::env::var_os("SCBW_REPSHOT_IDX").is_some() {
        let ts = scene.st.tileset;
        let (mut cyc, mut other) = (0, 0);
        let mut hist = std::collections::BTreeMap::new();
        for (i, &ix) in idx.iter().enumerate() {
            let n = native(i % w, i / w);
            if n != ours[i] {
                if palette::in_cycle_range(ts, ix as usize) {
                    cyc += 1;
                } else {
                    other += 1;
                    // The native index: the first palette entry of its color.
                    let ni = pal.iter().position(|&c| c == n).map_or(-1, |v| v as i32);
                    *hist.entry((ix, ni)).or_insert(0) += 1;
                }
            }
        }
        let mut top: Vec<_> = hist.into_iter().collect();
        top.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
        println!("f{f}: diff in cycle ranges {cyc}, other {other}, top (ours,native) {:?}", &top[..top.len().min(8)]);
    }
    let pct = bad as f64 * 100.0 / (w * h) as f64;
    println!("f{f}: {pct:.2}% of pixels differ");
    Ok(pct)
}
