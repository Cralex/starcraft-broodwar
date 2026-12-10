/* The C host around the wasm2c-translated scbw: shared parts (main.c, wasi.c) and one
 * platform file (plat_dos.c for DOS, plat_test.c for a headless test build). */
#ifndef HOST_H
#define HOST_H
#include "wasm-rt.h"
#include "scbw.h"

extern wasm_rt_memory_t *host_mem;
extern char **host_argv, **host_envp;
extern w2c_scbw host_inst;

void host_exit(int code);
#include <stdio.h>
void wasi_init(FILE *log);

/* Platform. */
void plat_init(void);
void plat_shutdown(void);
u64 plat_monotonic_ns(void);
void plat_sleep_ns(u64 ns);
void plat_console(int fd, const char *s, u32 len);
/* Test hooks (debug.c). */
void debug_init(FILE *log);
void debug_frame(const u32 *rgb, u32 w, u32 h); /* rgb may be NULL (no shot) */
unsigned debug_frame_no(void); /* frames presented so far */
int debug_wants_shot(void);
/* Host time by category (ns) and call counts, reported with the frame rate. */
enum { PROF_PRESENT, PROF_MOUSE, PROF_KEY, PROF_CLOCK, PROF_SLEEP, PROF_FILE, PROF_N };
extern u64 prof_ns[PROF_N], prof_calls[PROF_N];
struct prof_scope { u64 t0; int cat; };
static inline void prof_end(struct prof_scope *p) { prof_ns[p->cat] += plat_monotonic_ns() - p->t0; prof_calls[p->cat]++; }
#define PROF(c) struct prof_scope prof_scope_ __attribute__((cleanup(prof_end))) = {plat_monotonic_ns(), c}
extern FILE *debug_log;
int debug_mouse(int v[3]);
int debug_key(void);
void debug_report(void);

#endif
