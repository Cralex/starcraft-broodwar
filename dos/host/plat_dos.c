/* DOS platform (DJGPP, under CWSDPMI): VESA 2.0 linear framebuffer at 640x480 in 32, 24,
 * 16 or 15 bits, the INT 33h mouse, an IRQ 1 keyboard handler for key downs and ups, and
 * uclock() (the PIT) for time. */
#include <dpmi.h>
#include <go32.h>
#include <pc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/farptr.h>
#include <sys/movedata.h>
#include <sys/nearptr.h>
#include <time.h>

#include "host.h"

void sb_init(void);
void sb_pump(void);
int sb_ahead(void);
void sb_shutdown(void);

/* The C stack runs the translated game's calls; the default 256 KB is too small. */
unsigned _stklen = 8 * 1024 * 1024;

/* ---- time ---- */

u64 plat_monotonic_ns(void) {
  /* uclock: UCLOCKS_PER_SEC (1193180) ticks a second since the first call. */
  uclock_t t = uclock();
  return (u64)t / UCLOCKS_PER_SEC * 1000000000ull + (u64)t % UCLOCKS_PER_SEC * 1000000000ull / UCLOCKS_PER_SEC;
}

void sb_pump(void);

/* The sound card is kept fed while the game sleeps (fades, waits). */
/* Waits, refilling the sound card. It gives up the time slice only while more than a timer
 * tick (55 ms) is left: DOSBox-X idles until the next tick on a yield, which made the 20 ms
 * waits (the music's fade-out steps, frame pacing) last 55 ms. */
void plat_sleep_ns(u64 ns) {
  u64 now = plat_monotonic_ns(), end = now + ns;
  for (; now < end; now = plat_monotonic_ns()) {
    sb_pump();
    if (end - now > 60000000ull) __dpmi_yield();
  }
}

void w2c_dos_audio_pump(struct w2c_dos *d) {
  (void)d;
  sb_pump();
}

u32 w2c_dos_audio_ahead(struct w2c_dos *d) {
  (void)d;
  return (u32)sb_ahead();
}

/* ---- video ---- */

static int video_on;
static u8 *lfb;
static u32 pitch, bpp;
static u32 *shadow; /* the last frame shown, so only changed rows are written */
static u8 *shadow8;
static u8 dac[768];   /* the palette loaded (8-bit mode), 6 bits a component */
static int dac_valid;
static int rshift, gshift, bshift, rbits, gbits, bbits;

#pragma pack(push, 1)
typedef struct {
  char sig[4];
  u16 version;
  u32 oem;
  u32 caps;
  u32 modes; /* real-mode seg:off of a 0xffff-terminated list */
  u16 total_mem;
  u8 rest[492];
} VbeInfo;
typedef struct {
  u16 attr;
  u8 wina, winb;
  u16 gran, winsize, sega, segb;
  u32 winfunc;
  u16 pitch, w, h;
  u8 cw, ch, planes, bpp, banks, model, banksize, pages, res1;
  u8 rmask, rpos, gmask, gpos, bmask, bpos, xmask, xpos, dcm;
  u32 lfb;
  u32 off, offsize;
  u16 lin_pitch;
  u8 rest[206];
} ModeInfo;
#pragma pack(pop)

static int get_mode_info(u16 mode, ModeInfo *mi) {
  __dpmi_regs r;
  memset(&r, 0, sizeof r);
  r.x.ax = 0x4f01;
  r.x.cx = mode;
  r.x.es = __tb >> 4;
  r.x.di = __tb & 15;
  __dpmi_int(0x10, &r);
  if (r.x.ax != 0x004f) return 0;
  dosmemget(__tb, sizeof *mi, mi);
  return 1;
}

static int video_init(void) {
  VbeInfo vi;
  __dpmi_regs r;
  memset(&vi, 0, sizeof vi);
  memcpy(vi.sig, "VBE2", 4);
  dosmemput(&vi, sizeof vi, __tb);
  memset(&r, 0, sizeof r);
  r.x.ax = 0x4f00;
  r.x.es = __tb >> 4;
  r.x.di = __tb & 15;
  __dpmi_int(0x10, &r);
  dosmemget(__tb, sizeof vi, &vi);
  if (r.x.ax != 0x004f || memcmp(vi.sig, "VESA", 4)) {
    fprintf(stderr, "No VESA BIOS found (a VBE 2.0 video card or driver is needed).\n");
    return 0;
  }
  if (vi.version < 0x200) {
    fprintf(stderr, "VESA %d.%d found; 2.0 or later is needed for a linear framebuffer.\n", vi.version >> 8, vi.version & 0xff);
    return 0;
  }
  /* Copy the mode list first: get_mode_info overwrites the transfer buffer it may be in. */
  u16 modes[256];
  int n = 0;
  u32 lin = ((vi.modes >> 16) << 4) + (vi.modes & 0xffff);
  for (; n < 255; n++) {
    modes[n] = _farpeekw(_dos_ds, lin + 2 * n);
    if (modes[n] == 0xffff) break;
  }
  int best = -1, best_bpp = 0;
  ModeInfo mi, chosen;
  for (int i = 0; i < n; i++) {
    if (!get_mode_info(modes[i], &mi)) continue;
    if (mi.w != 640 || mi.h != 480 || !(mi.attr & 0x80) || !(mi.attr & 1)) continue; /* LFB, supported */
    /* 8-bit first (the game's own format: a quarter of the writes, no conversion), then
     * direct color, 24-bit last (the slowest to write). SCBW_TRUECOLOR skips 8-bit. */
    int rank;
    if (mi.model == 4 && mi.bpp == 8) rank = getenv("SCBW_TRUECOLOR") ? 0 : 5;
    else if (mi.model == 6 && (mi.bpp == 32 || mi.bpp == 24 || mi.bpp == 16 || mi.bpp == 15))
      rank = mi.bpp == 32 ? 4 : mi.bpp == 16 ? 3 : mi.bpp == 15 ? 2 : 1;
    else continue;
    if (rank > best_bpp) best = modes[i], best_bpp = rank, chosen = mi;
  }
  if (best < 0) {
    fprintf(stderr, "No 640x480 VESA mode with 8, 15, 16, 24 or 32-bit color and a linear framebuffer.\n");
    return 0;
  }
  bpp = chosen.bpp;
  pitch = vi.version >= 0x300 && chosen.lin_pitch ? chosen.lin_pitch : chosen.pitch;
  rshift = chosen.rpos, gshift = chosen.gpos, bshift = chosen.bpos;
  rbits = chosen.rmask, gbits = chosen.gmask, bbits = chosen.bmask;

  __dpmi_meminfo m;
  m.address = chosen.lfb;
  m.size = pitch * 480;
  if (__dpmi_physical_address_mapping(&m) != 0) {
    fprintf(stderr, "Cannot map the framebuffer.\n");
    return 0;
  }
  if (!__djgpp_nearptr_enable()) {
    fprintf(stderr, "Cannot enable near pointers.\n");
    return 0;
  }
  lfb = (u8 *)(m.address + __djgpp_conventional_base);

  memset(&r, 0, sizeof r);
  r.x.ax = 0x4f02;
  r.x.bx = best | 0x4000;
  __dpmi_int(0x10, &r);
  if (r.x.ax != 0x004f) {
    fprintf(stderr, "Cannot set VESA mode %#x.\n", best);
    return 0;
  }
  shadow = calloc(640 * 480, 4);
  shadow8 = calloc(640 * 480, 1);
  for (int y = 0; y < 480; y++) memset(lfb + y * pitch, 0, 640 * ((bpp + 7) / 8));
  if (getenv("SCBW_DEBUG_VIDEO") && debug_log)
    fprintf(debug_log, "[host] VESA %d.%d mode %#x: %ubpp, pitch %u, lfb %#lx\n", vi.version >> 8, vi.version & 0xff, best, bpp, pitch,
            (unsigned long)chosen.lfb);
  video_on = 1;
  return 1;
}

static void video_shutdown(void) {
  if (!video_on) return;
  __dpmi_regs r;
  memset(&r, 0, sizeof r);
  r.x.ax = 0x0003;
  __dpmi_int(0x10, &r);
  video_on = 0;
}

static void put_row(u8 *dst, const u32 *src, u32 w) {
  switch (bpp) {
    case 32:
      memcpy(dst, src, w * 4);
      break;
    case 24:
      for (u32 x = 0; x < w; x++) {
        u32 c = src[x];
        dst[3 * x] = c, dst[3 * x + 1] = c >> 8, dst[3 * x + 2] = c >> 16;
      }
      break;
    default: {
      u16 *d = (u16 *)dst;
      for (u32 x = 0; x < w; x++) {
        u32 c = src[x];
        d[x] = ((c >> (24 - rbits)) & ((1 << rbits) - 1)) << rshift | ((c >> (16 - gbits)) & ((1 << gbits) - 1)) << gshift |
               ((c >> (8 - bbits)) & ((1 << bbits) - 1)) << bshift;
      }
    }
  }
}

/* 8-bit mode: load `pal` (256 x 8-bit RGB) into the DAC if it changed (true then). It is
 * loaded at the start of the vertical retrace when much of it changed, so no band of the
 * screen shows the old palette and the rest the new. */
static int set_dac(const u8 *pal) {
  u8 d[768];
  for (int i = 0; i < 768; i++) d[i] = pal[i] >> 2;
  if (dac_valid && !memcmp(d, dac, 768)) return 0;
  int changed = 0;
  for (int i = 0; i < 256; i++) changed += !dac_valid || memcmp(d + 3 * i, dac + 3 * i, 3);
  memcpy(dac, d, 768);
  dac_valid = 1;
  /* A new palette (a movie's scene, a screen fading) waits for the retrace; the game's
   * color cycling (a few entries every few frames) does not wait (up to 14 ms each). */
  if (changed > 32) {
    for (int i = 0; i < 100000 && (inportb(0x3da) & 8); i++) {}   /* out of a retrace */
    for (int i = 0; i < 100000 && !(inportb(0x3da) & 8); i++) {}  /* into the next */
  }
  outportb(0x3c8, 0);
  for (int i = 0; i < 768; i++) outportb(0x3c9, d[i]);
  return 1;
}

static int shadow8_stale; /* every row is rewritten on the next frame */

static void put_rows8(const u8 *src, u32 w, u32 h) {
  int all = shadow8_stale;
  shadow8_stale = 0;
  for (u32 y = 0; y < h; y++) {
    const u8 *s = src + y * w;
    u8 *sh = shadow8 + y * w;
    if (!all && !memcmp(s, sh, w)) continue;
    memcpy(sh, s, w);
    memcpy(lfb + y * pitch, s, w);
  }
}

static void present_rgb(const u32 *src, u32 w, u32 h);

void w2c_dos_present8(struct w2c_dos *d, u32 idx_p, u32 pal_p, u32 w, u32 h) {
  PROF(PROF_PRESENT);
  (void)d;
  sb_pump();
  const u8 *idx = host_mem->data + idx_p, *pal = host_mem->data + pal_p;
  if (debug_wants_shot()) {
    u32 *rgb = malloc(w * h * 4);
    for (u32 i = 0; i < w * h; i++) rgb[i] = pal[3 * idx[i]] << 16 | pal[3 * idx[i] + 1] << 8 | pal[3 * idx[i] + 2];
    debug_frame(rgb, w, h);
    free(rgb);
  } else {
    debug_frame(NULL, w, h);
  }
  if (!video_on || w != 640 || h != 480) return;
  if (bpp == 8) {
    set_dac(pal);
    put_rows8(idx, w, h);
    return;
  }
  /* A direct-color mode: through the palette a row at a time. */
  static u32 row[640 * 480];
  for (u32 i = 0; i < w * h; i++) row[i] = pal[3 * idx[i]] << 16 | pal[3 * idx[i] + 1] << 8 | pal[3 * idx[i] + 2];
  present_rgb(row, w, h);
}

/* A 0RGB frame in 8-bit mode: its colors become the palette (the game's frames have at
 * most 256); past 256, the rest map to the nearest of a 3-3-2 palette. */
static void present_rgb_as8(const u32 *src, u32 w, u32 h) {
  static u32 keys[1024];
  static short vals[1024];
  static u8 out[640 * 480];
  u8 pal[768];
  int n = 0, over = 0;
  memset(vals, -1, sizeof vals);
  memset(pal, 0, sizeof pal);
  for (u32 i = 0; i < w * h; i++) {
    u32 c = src[i] & 0xffffff, k = (c * 2654435761u) >> 22;
    while (vals[k] >= 0 && keys[k] != c) k = (k + 1) & 1023;
    if (vals[k] < 0) {
      if (n == 256) { over = 1; break; }
      keys[k] = c, vals[k] = n;
      pal[3 * n] = c >> 16, pal[3 * n + 1] = c >> 8, pal[3 * n + 2] = c;
      n++;
    }
    out[i] = vals[k];
  }
  if (over) {
    for (int i = 0; i < 256; i++) pal[3 * i] = (i >> 5) * 255 / 7, pal[3 * i + 1] = (i >> 2 & 7) * 255 / 7, pal[3 * i + 2] = (i & 3) * 255 / 3;
    for (u32 i = 0; i < w * h; i++) {
      u32 c = src[i];
      out[i] = (c >> 21 & 7) << 5 | (c >> 13 & 7) << 2 | (c >> 6 & 3);
    }
  }
  /* Its palette is built from this frame's colors in the order they come, so the same
   * index can mean another color than last frame: a new palette rewrites every row. */
  if (set_dac(pal)) shadow8_stale = 1;
  put_rows8(out, w, h);
}

void w2c_dos_present(struct w2c_dos *d, u32 rgb, u32 w, u32 h) {
  PROF(PROF_PRESENT);
  (void)d;
  sb_pump();
  debug_frame((const u32 *)(host_mem->data + rgb), w, h);
  if (!video_on || w != 640 || h != 480) return;
  present_rgb((const u32 *)(host_mem->data + rgb), w, h);
}

static void present_rgb(const u32 *src, u32 w, u32 h) {
  if (bpp == 8) {
    present_rgb_as8(src, w, h);
    return;
  }
  for (u32 y = 0; y < h; y++) {
    const u32 *s = src + y * w;
    u32 *sh = shadow + y * w;
    if (!memcmp(s, sh, w * 4)) continue;
    memcpy(sh, s, w * 4);
    put_row(lfb + y * pitch, s, w);
  }
}

/* ---- mouse ---- */

static int have_mouse;

static void mouse_init(void) {
  __dpmi_regs r;
  memset(&r, 0, sizeof r);
  r.x.ax = 0;
  __dpmi_int(0x33, &r);
  have_mouse = r.x.ax == 0xffff;
  if (!have_mouse) return;
  memset(&r, 0, sizeof r);
  r.x.ax = 7, r.x.cx = 0, r.x.dx = 639;
  __dpmi_int(0x33, &r);
  memset(&r, 0, sizeof r);
  r.x.ax = 8, r.x.cx = 0, r.x.dx = 479;
  __dpmi_int(0x33, &r);
  memset(&r, 0, sizeof r);
  r.x.ax = 4, r.x.cx = 320, r.x.dx = 240;
  __dpmi_int(0x33, &r);
}

void w2c_dos_mouse(struct w2c_dos *d, u32 out) {
  PROF(PROF_MOUSE);
  (void)d;
  /* Polled several times a frame: ask the driver at most once a millisecond. */
  static u64 last;
  static int v[3] = {320, 240, 0};
  u64 now = plat_monotonic_ns();
  if (debug_mouse(v)) {
    memcpy(host_mem->data + out, v, 12);
    return;
  }
  if (have_mouse && now - last > 1000000) {
    __dpmi_regs r;
    memset(&r, 0, sizeof r);
    r.x.ax = 3;
    __dpmi_int(0x33, &r);
    v[0] = r.x.cx, v[1] = r.x.dx, v[2] = r.x.bx & 7;
    last = now;
  }
  memcpy(host_mem->data + out, v, 12);
}

/* ---- keyboard: IRQ 1 into a ring of scancode events ---- */

#define KQ 256
static volatile int kq[KQ];
static volatile int kq_head, kq_tail;
static volatile int kq_e0;
static _go32_dpmi_seginfo old_kb, new_kb;
static int kb_on;

static void kb_handler(void) {
  int sc = inportb(0x60);
  if (sc == 0xe0) {
    kq_e0 = 1;
  } else if (sc != 0xe1) {
    int ev = (sc & 0x7f) | (kq_e0 ? 0x100 : 0) | (sc & 0x80 ? 0x8000 : 0);
    kq_e0 = 0;
    /* Fake shifts the keyboard sends around E0 keys (E0 2A / E0 AA) are dropped. */
    if (ev & 0x100 && ((ev & 0x7f) == 0x2a || (ev & 0x7f) == 0x36)) goto eoi;
    int next = (kq_tail + 1) % KQ;
    if (next != kq_head) kq[kq_tail] = ev, kq_tail = next;
  }
eoi:
  outportb(0x20, 0x20);
}
static void kb_handler_end(void) {}

static void kb_init(void) {
  _go32_dpmi_lock_code(kb_handler, (char *)kb_handler_end - (char *)kb_handler);
  _go32_dpmi_lock_data((void *)kq, sizeof kq);
  _go32_dpmi_lock_data((void *)&kq_head, sizeof kq_head);
  _go32_dpmi_lock_data((void *)&kq_tail, sizeof kq_tail);
  _go32_dpmi_lock_data((void *)&kq_e0, sizeof kq_e0);
  _go32_dpmi_get_protected_mode_interrupt_vector(9, &old_kb);
  new_kb.pm_offset = (unsigned long)kb_handler;
  new_kb.pm_selector = _go32_my_cs();
  _go32_dpmi_allocate_iret_wrapper(&new_kb);
  _go32_dpmi_set_protected_mode_interrupt_vector(9, &new_kb);
  kb_on = 1;
}

static void kb_shutdown(void) {
  if (!kb_on) return;
  _go32_dpmi_set_protected_mode_interrupt_vector(9, &old_kb);
  _go32_dpmi_free_iret_wrapper(&new_kb);
  kb_on = 0;
}

u32 w2c_dos_key(struct w2c_dos *d) {
  PROF(PROF_KEY);
  (void)d;
  int k = debug_key();
  if (k >= 0) return (u32)k;
  if (kq_head == kq_tail) return (u32)-1;
  int ev = kq[kq_head];
  kq_head = (kq_head + 1) % KQ;
  return (u32)ev;
}

/* ---- setup ---- */

void plat_console(int fd, const char *s, u32 len) {
  if (!video_on) fwrite(s, 1, len, fd == 1 ? stdout : stderr);
}

void plat_init(void) {
  uclock();
  if (getenv("SCBW_NOVIDEO")) return;
  u64 t0 = plat_monotonic_ns();
  if (!video_init()) exit(1);
  u64 t1 = plat_monotonic_ns();
  mouse_init();
  kb_init();
  u64 t2 = plat_monotonic_ns();
  sb_init();
  u64 t3 = plat_monotonic_ns();
  if (debug_log)
    fprintf(debug_log, "[host] setup: video %.2f s, mouse+keyboard %.2f s, sound %.2f s\n", (t1 - t0) / 1e9, (t2 - t1) / 1e9, (t3 - t2) / 1e9);
}

void plat_shutdown(void) {
  sb_shutdown();
  kb_shutdown();
  video_shutdown();
}
