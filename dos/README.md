# StarCraft: Brood War on DOS

StarCraft: Brood War 1.16.1 running as a 32-bit DOS program (DJGPP + CWSDPMI): no Windows.
The game logic and front end are [scbw](https://github.com/icedstew/starcraft-broodwar), a Rust
reimplementation of 1.16.1. Its code is built for WebAssembly, translated to C by `wasm2c`, and
compiled with the DJGPP cross compiler together with a small DOS host written in C. The game data
comes from the original installer (see Game data); it is not in the repository, and `game/`,
`build/` and `toolchain/` are ignored by git. The commands below run from the repository root.

```
scbw (Rust) --cargo--> scbw.wasm (wasm32-wasip1) --wasm2c--> C --DJGPP gcc--> SCBW.EXE
                                                                  + dos/host/*.c
```

## Game data

The game reads the original 1.16.1 files from `game/`. They come from `SC Classic Installer.exe`
(StarCraft and Brood War with every patch up to 1.16.1), which keeps its files in an MPQ archive
appended to the program. scbw takes what the game needs from it, without running the installer
(on macOS, Linux or Windows; about 1 GB, a few seconds):

```sh
cargo run --release -- installer "/path/to/SC Classic Installer.exe" game
```

It writes the data archives (`StarDat.mpq`, `BrooDat.mpq`, `StarCraft.mpq`, `BroodWar.mpq`),
`Patch_rt.mpq`, `storm.dll` and `StarCraft.exe` from 1.16.1 (the sound volume table is read from
it), `patch.txt`, the fonts (`font/`) and the maps (`maps/`). The DOS build also needs
`CWSDPMI.EXE`, which `dos/run-dosbox.sh` copies from `toolchain/cwsdpmi`; to run it elsewhere,
copy `build/dos/scbw.exe` and `CWSDPMI.EXE` into the game directory.

For DOS without long file names (no LFN driver, `lfn=false`), add `--short`: every file and
folder gets an 8.3 name. `StarCraft.mpq` and `StarCraft.exe` become `STARCRAF.MPQ` / `.EXE`,
which is what DOS opens when the game asks for the long names, and each map gets a unique
name made from its long one (`(4)Blood Bath.scm` -> `(4)BLOOD.SCM`, a clash -> `(4)BLO~1.SCM`).
Checked in DOSBox-X with `lfn=false`: the campaign, custom games, IDs, settings and replays.
What changes:
- The map list shows the short file names; the map's title, description and details are
  its own, as before.
- The files the game creates are cut to 8.3 by DOS (`scbw_registry.txt` is `SCBW_REG.TXT`,
  `LastReplay.rep` is `LASTREPL.REP`): fine, as they are opened the same way. But an ID, a
  saved game or a replay is a file named after what the player types: keep those names to 8
  letters or digits. Longer ones share a file when their first 8 characters are the same, and
  spaces or `+ , ; = [ ]` are not allowed in 8.3 names.

## Play

```sh
dos/run-dosbox.sh        # DOSBox-X on game/: copies SCBW.EXE and CWSDPMI.EXE there, starts it
```

Click into the DOSBox-X window to capture the mouse. The main menu appears after about 2
seconds; starting a mission takes about 11 seconds while its graphics load (a melee map from
the command line, about 8). IDs and saves go to `game/save/`. Options and debug output are in `game/scbw.log`.

Inside any DOS (DOSBox, DOSBox-X, or real hardware), from the game directory:

```
SCBW.EXE                       front end (main menu)
SCBW.EXE view "/maps/(4)Blood Bath.scm"   straight into a melee game
```

Requirements:
- VESA 2.0 with a 640x480 linear framebuffer mode. 8-bit is used if available; 15/16/24/32-bit
  modes also work.
- 64 MB of memory or more (the game itself uses about 30-75 MB; DOSBox-X is set to 256 MB).
  Music and movies are streamed from the MPQs, not read into memory whole.
- A Sound Blaster 16 (from the `BLASTER` variable) for sound. Set `SCBW_MUTE=1` for none.
- Long file names, which DOSBox-X provides (`lfn=true`), or a driver such as DOSLFN; without
  them, a game directory with 8.3 names (see Game data).
- `CWSDPMI.EXE` next to `SCBW.EXE`.

## Speed

Measured in DOSBox-X (dynamic core, `cycles=max`) on this Mac:

| | ms per frame |
|---|---|
| Menus | ~33 (screens with animated portraits or the briefing: 60-150) |
| In game, early melee, with sound | ~42-46 |
| In game, a fight of 9 units, with sound | ~48-51 (was 65-82) |
| In game, no sound | ~34 |
| Target at the Fastest speed | 42 |

Transitions (a campaign mission): starting it ~11 s (was 22), quitting back to the menu ~1 s
(was 13), a screen change with the music fading ~1 s (was 2).

The game is near full speed at Fastest. Each pass redraws the whole screen, because scbw has no
dirty rectangles, so slower game speeds don't save much time. Most of the cost is drawing (map,
HUD, sprites). Sound effects used to add a lot during fights; see the effects source below.

## Build

Tools: Rust (`rustup target add wasm32-wasip1`), wabt (`brew install wabt`), the DJGPP cross
compiler in `toolchain/djgpp` (andrewwutw/build-djgpp v3.4, gcc 12.2), CWSDPMI in
`toolchain/cwsdpmi`.

```sh
dos/gen.sh          # cargo (LTO) -> wasm -> build/gen/*.c
dos/build-dos.sh    # -> build/dos/scbw.exe   (CHECKED=1: keep wasm memory bounds checks, 2x slower)
dos/build-test.sh   # -> build/test/scbw-test (native headless build of the same host, for testing)
```

The scbw changes are the commits of the `dos` branch after upstream's `cb7aa8d`. The first six
fix bugs on every platform (also sent upstream as separate pull requests); the DOS port is the
commit after them:
- WASI builds take the native code paths (files, main loop). Only the browser build uses the web
  paths. Networking is left out.
- A minifb backend for DOS (`vendor/minifb/src/os/dos`) calls host functions: `present`,
  `mouse`, `key`. A fourth, `present8`, hands over the game's 8-bit frame and palette so it can be
  shown without converting it to 32-bit color.
- Sound: the mixer's output is exported as `scbw_audio_take` (22050 Hz stereo).
- `Storage` reads loose files from the install folder, as Storm does. This release keeps
  `font\font.gid` and the fonts outside the MPQs.
- Before cinematics, the front end's music fades out at once (before, it ran on under the
  movie). The glue's sound commands are applied by one function, `apply_audio`.
- The DOS backend also lets the host refill the sound card on `Window::update` (import
  `audio_pump`). Loops that wait for sound without drawing, such as the end of a movie, need it.
- Music and Smacker movies are streamed: `Storage::stream` / `MpqStream` read and decompress one
  MPQ sector at a time, so the menu music starts without first loading the whole track (that
  was a black screen of several seconds before the main menu), and movies start at once.
- Cinematics are shown through the 8-bit path too (`view::palettize`), so each frame's own
  palette goes to the VGA DAC. Before, they went through 32-bit color, and the host had to map
  them back to 256 colors, which showed as horizontal bands. Large palette changes are loaded
  during vertical retrace.
- Loading: MPQ sectors are decompressed by `blast.rs`, a table-driven PKWare DCL decoder
  (2.4x faster than the `explode` crate it replaces, which the game loads almost all its
  data through). `SCBW_BLAST_CHECK=1` runs both and logs any difference.
- Between MPQ sectors the host may refill the sound card (`minifb::pump_audio`, the import
  `audio_pump`), so loading (a briefing's speech, a mission) doesn't run it dry.
- The front end's clock restarts after a movie or a game. It used to count the whole game as
  elapsed, and the first pass afterwards stepped the screen's animations through all of it
  (about 10 s on DOS after quitting a mission).
- Light-up buttons (the main menu's) play the press sound 0xa6 (`mouse_down`, as 0x4e1970).
- Sound effects are mixed by one source (`audio::SfxSource`) from samples decoded once per
  sound and cached, with each sound's left/right gain. Before, each sound had its own rodio
  `Player`, which passed every sample through about ten wrapper sources and a rate converter,
  and a finished one kept mixing silence until its slot was reused. On DOS a group attacking
  took 20-30 ms of mixing per frame; now the cost hardly grows with the sounds playing.
- Cinematics follow the sound as heard: frames are decoded on the clock (their sound goes to
  the mixer then) and shown once the mixer has taken that much of the movie's sound, less what
  the sound card has still to play (the host import `audio_ahead`). Before, the picture ran
  ahead of the sound by the card's write-ahead (about 0.3 s on DOS).
- Settings are saved when a game ends, as the original does at exit (0x4205e0, 0x480a90,
  0x481ae0): the options (speed, scroll speeds, volumes, tips, flags), Gamma, ColorCycle,
  UnitPortraits and CPUThrottle go to the registry file (`menu::SavedSettings`,
  `registry::save_values`).
- A fix that is not specific to DOS: the cheat message ("Cheat Enabled") comes from
  network.tbl, not stat_txt.tbl, where the same number is "Protoss Probe" (`bw::NETWORK_LINE`).

Host (`dos/host/`): `wasi.c` (the WASI calls scbw uses, over POSIX/DJGPP libc), `plat_dos.c` (VESA,
INT 33h mouse, IRQ 1 keyboard, `uclock` timer), `sound_sb.c` (SB16 auto-init DMA ring, refilled
on each frame, update, sleep and MPQ sector; it writes 140 ms ahead, up to 350 ms while frames
come slowly; the IRQ clears each half after it plays, so stalls are silent), `debug.c` (test
hooks), `main.c`.

`wasi.c` keeps a 16 MB read cache (256 KB blocks) for files opened read-only, and their seek
positions: each DOS file call is a switch to real mode, and a mission load reads thousands of
small MPQ files. Sleeps busy-wait (a DPMI yield in DOSBox-X waits for the next 55 ms tick).
`build-dos.sh` sets a 63 KB transfer buffer (`stubedit`).

## Test hooks

Environment variables for unattended runs (`dos/run-dosbox.sh` passes these through: `FRAMES`,
`SHOTS`, `SCRIPT`, `WAV`, `AUTOTYPE`, `MUTE`, `ARGS`, `EXE`, `CONF_SED`, `GAME` (another game
directory), and `ENV` for any
others, e.g. `ENV="SCBW_TRACE=1"`):
- `SCBW_FRAMES=n` exits after n frames.
- `SCBW_SHOTS=100:F100.PPM,...` saves screenshots.
- `SCBW_SCRIPT=file` gives scripted mouse and key input. A single player game opens with the
  Tips dialog (if "Show Tips at Startup" is on), which takes the first key presses.
- `SCBW_WAV=file` records the audio sent to the card.
- `SCBW_TRACE=1` logs each file opened and each refill gap of the sound card over 125 ms.
- `SCBW_GAP_MS=n` reports frame gaps over n ms (default 500), with the time spent in file,
  sleep and other host calls.
- `SCBW_CHARACTERS=/dir/chars` keeps IDs and saves elsewhere (tests: `ENV=` passes it).

`scbw.log` reports the time per frame by category every 240 frames.

## Not done / known issues

- No multiplayer: scbw's networking is QUIC-based, and there is no DOS network stack here.
- Cinematics play (checked: the Blizzard logo and the intro).
- Untested on real hardware. It should need roughly a fast Pentium II or better.
- scbw's repository has no license file. Fine for personal use; ask its author before
  distributing builds. The game data is Blizzard's and must not be distributed.
