/* DJGPP has no threads. The wasm2c runtime only locks shared memories, which scbw's
 * single-threaded module does not have: no-op mutexes. */
#ifndef COMPAT_PTHREAD_H
#define COMPAT_PTHREAD_H
typedef int pthread_mutex_t;
static inline int pthread_mutex_init(pthread_mutex_t *m, void *a) { (void)m, (void)a; return 0; }
static inline int pthread_mutex_lock(pthread_mutex_t *m) { (void)m; return 0; }
static inline int pthread_mutex_unlock(pthread_mutex_t *m) { (void)m; return 0; }
static inline int pthread_mutex_destroy(pthread_mutex_t *m) { (void)m; return 0; }
#endif
