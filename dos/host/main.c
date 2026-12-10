#include <setjmp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "host.h"
#include "wasm-rt-exceptions.h"
#include "wasm-rt-impl.h"

wasm_rt_memory_t *host_mem;
char **host_argv, **host_envp;
w2c_scbw host_inst;
static jmp_buf exit_jmp;
static volatile int exit_code;

void host_exit(int code) {
  exit_code = code;
  longjmp(exit_jmp, 1);
}

extern char **environ;

int main(int argc, char **argv) {
  /* Guest arguments: "scbw" then ours, or the front end ("glue") when none are given. */
  host_argv = calloc(argc + 2, sizeof(char *));
  int n = 0;
  host_argv[n++] = "scbw";
  if (argc < 2) host_argv[n++] = "glue";
  for (int i = 1; i < argc; i++) host_argv[n++] = argv[i];

  /* Guest environment: the install is the preopened root, IDs and saves under /save, and
   * any SCBW_* variable of the real environment passed through (it wins). */
  static char *defaults[] = {"SCBW_INSTALL=/", "HOME=/", "SCBW_CHARACTERS=/save/chars"};
  int ne = 0;
  for (char **e = environ; e && *e; e++) ne++;
  host_envp = calloc(ne + 4, sizeof(char *));
  n = 0;
  for (char **e = environ; e && *e; e++)
    if (!strncmp(*e, "SCBW_", 5)) host_envp[n++] = *e;
  for (int i = 0; i < 3; i++) {
    size_t kl = strchr(defaults[i], '=') - defaults[i] + 1;
    int have = 0;
    for (int j = 0; j < n; j++) have |= !strncmp(host_envp[j], defaults[i], kl);
    if (!have) host_envp[n++] = defaults[i];
  }

  FILE *log = fopen("scbw.log", "w");
  wasi_init(log);
  debug_init(log);
  plat_init();
  wasm_rt_init();
  wasm2c_scbw_instantiate(&host_inst, NULL, NULL);
  host_mem = w2c_scbw_memory(&host_inst);
  if (!setjmp(exit_jmp)) {
    wasm_rt_trap_t trap = wasm_rt_impl_try();
    if (trap == WASM_RT_TRAP_NONE) {
      w2c_scbw_0x5Fstart(&host_inst);
      exit_code = 0;
    } else {
      debug_report();
      plat_shutdown();
      fprintf(stderr, "scbw: trap: %s (see scbw.log)\n", wasm_rt_strerror(trap));
      return 99;
    }
  }
  debug_report();
  plat_shutdown();
  if (exit_code) fprintf(stderr, "scbw: exit %d (see scbw.log)\n", exit_code);
  return exit_code;
}
