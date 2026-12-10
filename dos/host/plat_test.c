/* Headless test platform (macOS / Linux): no screen, no real input. The test hooks of
 * debug.c (SCBW_SHOTS, SCBW_FRAMES, SCBW_SCRIPT) drive it. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "host.h"

u64 plat_monotonic_ns(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (u64)ts.tv_sec * 1000000000ull + ts.tv_nsec;
}

void plat_sleep_ns(u64 ns) {
  if (getenv("SCBW_NOSLEEP")) return;
  struct timespec ts = {ns / 1000000000ull, ns % 1000000000ull};
  nanosleep(&ts, NULL);
}

void plat_console(int fd, const char *s, u32 len) { fwrite(s, 1, len, fd == 1 ? stdout : stderr); }
void plat_init(void) {}
void plat_shutdown(void) {}

/* SCBW_TEST_FPS=n: at most n presented frames a second (scripts then run at game pace). */
static void pace(void) {
  static u64 next;
  const char *f = getenv("SCBW_TEST_FPS");
  if (!f) return;
  u64 now = plat_monotonic_ns();
  if (next > now) plat_sleep_ns(next - now);
  next = (next > now ? next : now) + 1000000000ull / atoi(f);
}

void w2c_dos_present(struct w2c_dos *d, u32 rgb, u32 w, u32 h) {
  (void)d;
  pace();
  debug_frame((const u32 *)(host_mem->data + rgb), w, h);
}

void w2c_dos_present8(struct w2c_dos *d, u32 idx_p, u32 pal_p, u32 w, u32 h) {
  (void)d;
  pace();
  if (!debug_wants_shot()) {
    debug_frame(NULL, w, h);
    return;
  }
  const u8 *idx = host_mem->data + idx_p, *pal = host_mem->data + pal_p;
  u32 *rgb = malloc(w * h * 4);
  for (u32 i = 0; i < w * h; i++) rgb[i] = pal[3 * idx[i]] << 16 | pal[3 * idx[i] + 1] << 8 | pal[3 * idx[i] + 2];
  debug_frame(rgb, w, h);
  free(rgb);
}

void w2c_dos_mouse(struct w2c_dos *d, u32 out) {
  (void)d;
  int v[3] = {320, 240, 0};
  debug_mouse(v);
  memcpy(host_mem->data + out, v, 12);
}

void w2c_dos_audio_pump(struct w2c_dos *d) { (void)d; }

u32 w2c_dos_audio_ahead(struct w2c_dos *d) { (void)d; return 0; }

u32 w2c_dos_key(struct w2c_dos *d) {
  (void)d;
  return (u32)debug_key();
}
