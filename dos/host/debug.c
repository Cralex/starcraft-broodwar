/* Test hooks shared by the platforms, all off unless their variable is set:
 *   SCBW_SHOTS="frame:file.ppm,..."  write those presented frames as PPM
 *   SCBW_FRAMES=n                    exit after n presented frames
 *   SCBW_SCRIPT=file                 input lines, applied when that frame is presented:
 *       <frame> mouse <x> <y> <buttons>
 *       <frame> key <scancode>       (press, released on the next frame)
 *       <frame> quit
 * At exit, the frame count and mean time per frame go to stderr (scbw.log on DOS). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "host.h"

static u32 frame;
static u64 t_start, t_last_report;
static u32 f_last_report;
static FILE *script;
static char line[256];
static int line_ready;
static int scripted_mouse, sm[3];
static int keyq[64], kq_head, kq_tail;
static int pending_release = -1;
static const char *shots;
static u32 frame_limit;
FILE *debug_log;
u64 prof_ns[PROF_N], prof_calls[PROF_N];
static const char *prof_names[PROF_N] = {"present", "mouse", "key", "clock", "sleep", "file"};

void debug_init(FILE *log) {
  debug_log = log;
  const char *s = getenv("SCBW_SCRIPT");
  if (s && !(script = fopen(s, "r")) && debug_log) fprintf(debug_log, "[host] no script %s\n", s);
  shots = getenv("SCBW_SHOTS");
  s = getenv("SCBW_FRAMES");
  frame_limit = s ? atoi(s) : 0;
  t_start = t_last_report = plat_monotonic_ns();
}

void debug_report(void) {
  double secs = (plat_monotonic_ns() - t_start) / 1e9;
  if (debug_log)
    fprintf(debug_log, "[host] %u frames in %.2f s (%.2f ms/frame), guest memory %lu KB\n", frame, secs, frame ? secs * 1000 / frame : 0,
            host_mem ? (unsigned long)(host_mem->size / 1024) : 0ul), fflush(debug_log);
}

static void pushkey(int k) {
  keyq[kq_tail] = k;
  kq_tail = (kq_tail + 1) % 64;
}

static void run_script(void) {
  if (pending_release >= 0) pushkey(pending_release | 0x8000), pending_release = -1;
  while (script) {
    if (!line_ready) {
      if (!fgets(line, sizeof line, script)) { fclose(script); script = NULL; return; }
      if (line[0] == '#' || line[0] == '\n' || line[0] == '\r') continue;
      line_ready = 1;
    }
    u32 f;
    char cmd[16];
    int a = 0, b = 0, c = 0;
    if (sscanf(line, "%u %15s %i %i %i", &f, cmd, &a, &b, &c) < 2) { line_ready = 0; continue; }
    if (f > frame) return;
    line_ready = 0;
    if (!strcmp(cmd, "mouse")) scripted_mouse = 1, sm[0] = a, sm[1] = b, sm[2] = c;
    else if (!strcmp(cmd, "key")) pushkey(a), pending_release = a;
    else if (!strcmp(cmd, "quit")) host_exit(0);
  }
}

static void shot(const u32 *rgb, u32 w, u32 h) {
  char want[32];
  snprintf(want, sizeof want, "%u:", frame);
  for (const char *p = shots; p && *p;) {
    const char *end = strchr(p, ',');
    size_t n = end ? (size_t)(end - p) : strlen(p);
    if (!strncmp(p, want, strlen(want))) {
      char path[256];
      snprintf(path, sizeof path, "%.*s", (int)(n - strlen(want)), p + strlen(want));
      FILE *o = fopen(path, "wb");
      if (!o) return;
      fprintf(o, "P6\n%u %u\n255\n", w, h);
      u8 *row = malloc(w * 3);
      for (u32 y = 0; y < h; y++) {
        for (u32 x = 0; x < w; x++) {
          u32 c = rgb[y * w + x];
          row[3 * x] = c >> 16, row[3 * x + 1] = c >> 8, row[3 * x + 2] = c;
        }
        fwrite(row, 1, w * 3, o);
      }
      free(row);
      fclose(o);
      if (debug_log) fprintf(debug_log, "[host] frame %u -> %s\n", frame, path), fflush(debug_log);
    }
    p = end ? end + 1 : NULL;
  }
}

int debug_wants_shot(void) {
  if (!shots) return 0;
  char want[32];
  int n = snprintf(want, sizeof want, "%u:", frame);
  for (const char *p = shots; p && *p; p = strchr(p, ',') ? strchr(p, ',') + 1 : NULL)
    if (!strncmp(p, want, n)) return 1;
  return 0;
}

static u64 snap_ns[PROF_N], snap_calls[PROF_N];

unsigned debug_frame_no(void) { return frame; }

void debug_frame(const u32 *rgb, u32 w, u32 h) {
  if (shots && rgb) shot(rgb, w, h);
  {
    static u64 prev;
    u64 now = plat_monotonic_ns();
    static u64 gap_ns;
    if (!gap_ns) gap_ns = (getenv("SCBW_GAP_MS") ? atoi(getenv("SCBW_GAP_MS")) : 500) * 1000000ull;
    if (prev && now - prev > gap_ns && debug_log) {
      fprintf(debug_log, "[host] %.2f s without a frame before frame %u (at %.2f s); of it", (now - prev) / 1e9, frame, (now - t_start) / 1e9);
      for (int i = 0; i < PROF_N; i++)
        if (prof_calls[i] > snap_calls[i])
          fprintf(debug_log, " %s %.2f s/%llu", prof_names[i], (prof_ns[i] - snap_ns[i]) / 1e9, (unsigned long long)(prof_calls[i] - snap_calls[i]));
      fprintf(debug_log, "\n"), fflush(debug_log);
    }
    prev = now;
  }
  if (frame == 0 && debug_log)
    fprintf(debug_log, "[host] first frame after %.2f s\n", (plat_monotonic_ns() - t_start) / 1e9), fflush(debug_log);
  frame++;
  /* Every 240 frames: the recent rate, to see the speed while it runs. */
  if (frame - f_last_report >= 240 && debug_log) {
    u64 now = plat_monotonic_ns();
    u32 nf = frame - f_last_report;
    fprintf(debug_log, "[host] frame %u: %.2f ms/frame;", frame, (now - t_last_report) / 1e6 / nf);
    for (int i = 0; i < PROF_N; i++)
      fprintf(debug_log, " %s %.2f ms/%llu", prof_names[i], prof_ns[i] / 1e6 / nf, (unsigned long long)(prof_calls[i] / nf)), prof_ns[i] = prof_calls[i] = 0;
    fprintf(debug_log, " (per frame: ms/calls)\n");
    fflush(debug_log);
    t_last_report = now, f_last_report = frame;
  }
  /* The counters as of this frame, for the next long gap's report. */
  memcpy(snap_ns, prof_ns, sizeof snap_ns), memcpy(snap_calls, prof_calls, sizeof snap_calls);
  if (frame_limit && frame >= frame_limit) host_exit(0);
  run_script();
}

int debug_mouse(int v[3]) {
  if (!scripted_mouse) return 0;
  memcpy(v, sm, sizeof sm);
  return 1;
}

int debug_key(void) {
  if (kq_head == kq_tail) return -1;
  int k = keyq[kq_head];
  kq_head = (kq_head + 1) % 64;
  return k;
}
