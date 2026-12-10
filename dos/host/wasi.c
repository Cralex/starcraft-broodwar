/* The WASI (preview 1) calls scbw makes, over POSIX file calls (DJGPP's libc on DOS, the
 * system libc for the test build). One preopened directory: "/" in the guest is the host's
 * game directory (the current directory). */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "host.h"

#ifndef O_BINARY
#define O_BINARY 0
#endif

enum {
  E_SUCCESS = 0, E_ACCES = 2, E_BADF = 8, E_EXIST = 20, E_INVAL = 28, E_IO = 29,
  E_ISDIR = 31, E_MFILE = 33, E_NOENT = 44, E_NOSYS = 52, E_NOTDIR = 54, E_NOTEMPTY = 55,
};
enum { FT_UNKNOWN = 0, FT_CHAR = 2, FT_DIR = 3, FT_FILE = 4 };

#define MAXFD 64
typedef struct {
  int used;
  int is_dir;
  int fd;        /* host fd for files */
  char *path;    /* host path (directories; read-only files: the read cache's key) */
  int ro;        /* a read-only file: read through the cache, its position kept here */
  u64 pos, size;
} Fd;
static Fd fds[MAXFD];
static FILE *logf;

static int errno_to_wasi(int e) {
  switch (e) {
    case ENOENT: return E_NOENT;
    case EACCES: return E_ACCES;
    case EEXIST: return E_EXIST;
    case EISDIR: return E_ISDIR;
    case ENOTDIR: return E_NOTDIR;
    case EBADF: return E_BADF;
    case EMFILE: return E_MFILE;
#ifdef ENOTEMPTY
    case ENOTEMPTY: return E_NOTEMPTY;
#endif
    case EINVAL: return E_INVAL;
    default: return E_IO;
  }
}

static u8 *M(u32 p) { return host_mem->data + p; }
static u32 rd32(u32 p) { u32 v; memcpy(&v, M(p), 4); return v; }
static void wr8(u32 p, u8 v) { *M(p) = v; }
static void wr16(u32 p, u16 v) { memcpy(M(p), &v, 2); }
static void wr32(u32 p, u32 v) { memcpy(M(p), &v, 4); }
static void wr64(u32 p, u64 v) { memcpy(M(p), &v, 8); }

void wasi_init(FILE *log) {
  memset(fds, 0, sizeof fds);
  for (int i = 0; i < 3; i++) fds[i].used = 1, fds[i].fd = i;
  fds[3].used = 1, fds[3].is_dir = 1, fds[3].path = strdup(".");
  logf = log;
}

/* The read cache: blocks of read-only files, by path, least recently used out. The game
 * reads an MPQ file as a seek and a read, each a call into DOS (a switch to real mode);
 * loading a mission makes thousands of them, mostly close together. */
#define CBLOCK (256 * 1024)
#define CSLOTS 64
static struct cslot {
  char *path;   /* NULL: free */
  u64 block;
  u32 len;
  u32 used;     /* the last use, for the LRU */
  u8 *data;
} cslots[CSLOTS];
static u32 cclock;

static void cache_forget(const char *path) {
  for (int i = 0; i < CSLOTS; i++)
    if (cslots[i].path && !strcmp(cslots[i].path, path)) free(cslots[i].path), cslots[i].path = NULL;
}

/* The cached block `block` of read-only file `f`, read in if needed; NULL on a read error. */
static struct cslot *cache_block(Fd *f, u64 block) {
  struct cslot *victim = &cslots[0];
  for (int i = 0; i < CSLOTS; i++) {
    struct cslot *c = &cslots[i];
    if (c->path && c->block == block && !strcmp(c->path, f->path)) {
      c->used = ++cclock;
      return c;
    }
    if (!c->path) victim = c;
    else if (victim->path && c->used < victim->used) victim = c;
  }
  if (!victim->data && !(victim->data = malloc(CBLOCK))) return NULL;
  if (lseek(f->fd, (off_t)(block * CBLOCK), SEEK_SET) < 0) return NULL;
  ssize_t r = read(f->fd, victim->data, CBLOCK);
  if (r < 0) return NULL;
  free(victim->path);
  victim->path = strdup(f->path), victim->block = block, victim->len = (u32)r, victim->used = ++cclock;
  return victim;
}

static Fd *getfd(u32 fd) { return fd < MAXFD && fds[fd].used ? &fds[fd] : NULL; }

static int newfd(void) {
  for (int i = 4; i < MAXFD; i++)
    if (!fds[i].used) return i;
  return -1;
}

/* The host path of `path` (guest bytes, not NUL-terminated) under directory fd `dir`. */
static char *join(Fd *dir, u32 path, u32 len) {
  size_t dl = strlen(dir->path);
  char *s = malloc(dl + len + 2);
  memcpy(s, dir->path, dl);
  s[dl] = '/';
  memcpy(s + dl + 1, M(path), len);
  s[dl + 1 + len] = 0;
  /* Strip a trailing "/." or "/" (the directory itself). */
  size_t n = strlen(s);
  while (n > 1 && (s[n - 1] == '/' || (s[n - 1] == '.' && s[n - 2] == '/'))) s[--n] = 0;
  return s;
}

static void write_filestat(u32 buf, struct stat *st) {
  memset(M(buf), 0, 64);
  wr64(buf + 0, st->st_dev);
  wr64(buf + 8, st->st_ino);
  wr8(buf + 16, S_ISDIR(st->st_mode) ? FT_DIR : S_ISREG(st->st_mode) ? FT_FILE : FT_CHAR);
  wr64(buf + 24, st->st_nlink);
  wr64(buf + 32, (u64)st->st_size);
  wr64(buf + 40, (u64)st->st_atime * 1000000000ull);
  wr64(buf + 48, (u64)st->st_mtime * 1000000000ull);
  wr64(buf + 56, (u64)st->st_ctime * 1000000000ull);
}

#define W struct w2c_wasi__snapshot__preview1 *w

/* ---- arguments and environment ---- */

static int sizes(char **v, u32 count_out, u32 size_out) {
  u32 n = 0, sz = 0;
  for (; v[n]; n++) sz += strlen(v[n]) + 1;
  wr32(count_out, n);
  wr32(size_out, sz);
  return 0;
}
static int fill(char **v, u32 ptrs, u32 buf) {
  for (u32 i = 0; v[i]; i++) {
    size_t l = strlen(v[i]) + 1;
    wr32(ptrs + 4 * i, buf);
    memcpy(M(buf), v[i], l);
    buf += l;
  }
  return 0;
}
u32 w2c_wasi__snapshot__preview1_args_sizes_get(W, u32 c, u32 s) { return sizes(host_argv, c, s); }
u32 w2c_wasi__snapshot__preview1_args_get(W, u32 p, u32 b) { return fill(host_argv, p, b); }
u32 w2c_wasi__snapshot__preview1_environ_sizes_get(W, u32 c, u32 s) { return sizes(host_envp, c, s); }
u32 w2c_wasi__snapshot__preview1_environ_get(W, u32 p, u32 b) { return fill(host_envp, p, b); }

/* ---- clocks, sleep, random, exit ---- */

u32 w2c_wasi__snapshot__preview1_clock_time_get(W, u32 id, u64 precision, u32 out) {
  PROF(PROF_CLOCK);
  (void)precision;
  if (id == 0) wr64(out, (u64)time(NULL) * 1000000000ull + plat_monotonic_ns() % 1000000000ull);
  else wr64(out, plat_monotonic_ns());
  return 0;
}

u32 w2c_wasi__snapshot__preview1_poll_oneoff(W, u32 in, u32 out, u32 nsubs, u32 nevents_out) {
  PROF(PROF_SLEEP);
  u64 now = plat_monotonic_ns(), until = now;
  for (u32 i = 0; i < nsubs; i++) {
    u32 s = in + 48 * i;
    if (*M(s + 8) != 0) continue; /* only clock subscriptions */
    u64 t;
    memcpy(&t, M(s + 24), 8);
    u16 flags;
    memcpy(&flags, M(s + 40), 2);
    u64 end = (flags & 1) ? t : now + t;
    if (end > until) until = end;
  }
  if (until > now) plat_sleep_ns(until - now);
  for (u32 i = 0; i < nsubs; i++) {
    u32 s = in + 48 * i, e = out + 32 * i;
    memset(M(e), 0, 32);
    memcpy(M(e), M(s), 8);
    wr16(e + 8, *M(s + 8) == 0 ? 0 : E_NOSYS);
    wr8(e + 10, *M(s + 8));
  }
  wr32(nevents_out, nsubs);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_random_get(W, u32 buf, u32 len) {
  static u32 x = 0x2545f491;
  x ^= (u32)plat_monotonic_ns();
  for (u32 i = 0; i < len; i++) {
    x ^= x << 13, x ^= x >> 17, x ^= x << 5;
    *M(buf + i) = (u8)x;
  }
  return 0;
}

u32 w2c_wasi__snapshot__preview1_sched_yield(W) { return 0; }

void w2c_wasi__snapshot__preview1_proc_exit(W, u32 code) { host_exit(code); }

/* ---- file descriptors ---- */

u32 w2c_wasi__snapshot__preview1_fd_prestat_get(W, u32 fd, u32 buf) {
  if (fd != 3) return E_BADF;
  wr8(buf, 0);
  wr32(buf + 4, 1); /* "/" */
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_prestat_dir_name(W, u32 fd, u32 buf, u32 len) {
  if (fd != 3) return E_BADF;
  if (len >= 1) *M(buf) = '/';
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_fdstat_get(W, u32 fd, u32 buf) {
  Fd *f = getfd(fd);
  if (!f) return E_BADF;
  memset(M(buf), 0, 24);
  wr8(buf, fd < 3 ? FT_CHAR : f->is_dir ? FT_DIR : FT_FILE);
  wr64(buf + 8, ~0ull);
  wr64(buf + 16, ~0ull);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_filestat_get(W, u32 fd, u32 buf) {
  PROF(PROF_FILE);
  Fd *f = getfd(fd);
  if (!f) return E_BADF;
  struct stat st;
  if ((f->is_dir ? stat(f->path, &st) : fstat(f->fd, &st)) != 0) return errno_to_wasi(errno);
  write_filestat(buf, &st);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_path_filestat_get(W, u32 fd, u32 flags, u32 path, u32 len, u32 buf) {
  PROF(PROF_FILE);
  (void)flags;
  Fd *d = getfd(fd);
  if (!d || !d->is_dir) return E_BADF;
  char *p = join(d, path, len);
  /* SCBW_TRACE: each open with the time and frame, to place long waits. */
  static int trace = -1;
  if (trace < 0) trace = getenv("SCBW_TRACE") != NULL;
  if (trace && debug_log) fprintf(debug_log, "[open] %.2f s frame %u %s\n", plat_monotonic_ns() / 1e9, debug_frame_no(), p);
  struct stat st;
  int r = stat(p, &st);
  free(p);
  if (r != 0) return errno_to_wasi(errno);
  write_filestat(buf, &st);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_path_open(W, u32 dirfd, u32 dirflags, u32 path, u32 len, u32 oflags,
                                           u64 rights, u64 rights_inh, u32 fdflags, u32 fd_out) {
  PROF(PROF_FILE);
  (void)dirflags, (void)rights_inh;
  Fd *d = getfd(dirfd);
  if (!d || !d->is_dir) return E_BADF;
  int nfd = newfd();
  if (nfd < 0) return E_MFILE;
  char *p = join(d, path, len);
  struct stat st;
  int exists = stat(p, &st) == 0;
  if ((oflags & 2) || (exists && S_ISDIR(st.st_mode) && !(oflags & 1))) {
    if (!exists) { free(p); return E_NOENT; }
    if (!S_ISDIR(st.st_mode)) { free(p); return E_NOTDIR; }
    fds[nfd] = (Fd){1, 1, -1, p};
    wr32(fd_out, nfd);
    return 0;
  }
  int r = rights & (1ull << 1), wr = rights & (1ull << 6);
  int fl = O_BINARY | (wr ? (r ? O_RDWR : O_WRONLY) : O_RDONLY);
  if (oflags & 1) fl |= O_CREAT;
  if (oflags & 4) fl |= O_EXCL;
  if (oflags & 8) fl |= O_TRUNC;
  if (fdflags & 1) fl |= O_APPEND;
  if (wr || (oflags & 8)) cache_forget(p);
  int h = open(p, fl, 0644);
  int e = errno;
  if (h < 0) { free(p); return errno_to_wasi(e); }
  if (!wr) {
    struct stat fst;
    fds[nfd] = (Fd){1, 0, h, p, 1, 0, fstat(h, &fst) == 0 ? (u64)fst.st_size : 0};
  } else {
    free(p);
    fds[nfd] = (Fd){1, 0, h, NULL};
  }
  wr32(fd_out, nfd);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_close(W, u32 fd) {
  PROF(PROF_FILE);
  Fd *f = getfd(fd);
  if (!f || fd < 4) return f ? 0 : E_BADF;
  if (!f->is_dir) close(f->fd);
  free(f->path);
  memset(f, 0, sizeof *f);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_read(W, u32 fd, u32 iovs, u32 n, u32 nread) {
  PROF(PROF_FILE);
  Fd *f = getfd(fd);
  if (!f || f->is_dir) return E_BADF;
  u32 total = 0;
  for (u32 i = 0; i < n; i++) {
    u32 buf = rd32(iovs + 8 * i), len = rd32(iovs + 8 * i + 4);
    if (!len) continue;
    if (fd == 0) break;
    if (f->ro) {
      /* Through the cache; a read of a block or more goes to the file directly. */
      u32 done = 0;
      while (done < len && f->pos < f->size) {
        if (len - done >= CBLOCK) {
          if (lseek(f->fd, (off_t)f->pos, SEEK_SET) < 0) return errno_to_wasi(errno);
          ssize_t r = read(f->fd, M(buf + done), len - done);
          if (r < 0) return errno_to_wasi(errno);
          done += r, f->pos += r;
          break;
        }
        struct cslot *c = cache_block(f, f->pos / CBLOCK);
        if (!c) return errno_to_wasi(errno);
        u32 off = (u32)(f->pos % CBLOCK);
        if (off >= c->len) break;
        u32 k = c->len - off < len - done ? c->len - off : len - done;
        memcpy(M(buf + done), c->data + off, k);
        done += k, f->pos += k;
      }
      total += done;
      if (done < len) break;
      continue;
    }
    ssize_t r = read(f->fd, M(buf), len);
    if (r < 0) return errno_to_wasi(errno);
    total += r;
    if ((u32)r < len) break;
  }
  wr32(nread, total);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_write(W, u32 fd, u32 iovs, u32 n, u32 nwritten) {
  Fd *f = getfd(fd);
  if (!f || f->is_dir) return E_BADF;
  u32 total = 0;
  for (u32 i = 0; i < n; i++) {
    u32 buf = rd32(iovs + 8 * i), len = rd32(iovs + 8 * i + 4);
    if (fd == 1 || fd == 2) {
      if (logf) fwrite(M(buf), 1, len, logf), fflush(logf);
      plat_console(fd, (const char *)M(buf), len);
      total += len;
      continue;
    }
    ssize_t r = write(f->fd, M(buf), len);
    if (r < 0) return errno_to_wasi(errno);
    total += r;
  }
  wr32(nwritten, total);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_fd_seek(W, u32 fd, u64 off, u32 whence, u32 out) {
  PROF(PROF_FILE);
  Fd *f = getfd(fd);
  if (!f || f->is_dir || fd < 3) return E_BADF;
  if (f->ro) {
    int64_t p = (int64_t)off + (whence == 0 ? 0 : whence == 1 ? (int64_t)f->pos : (int64_t)f->size);
    if (p < 0) return E_INVAL;
    f->pos = (u64)p;
    wr64(out, f->pos);
    return 0;
  }
  off_t r = lseek(f->fd, (off_t)(int64_t)off, whence == 0 ? SEEK_SET : whence == 1 ? SEEK_CUR : SEEK_END);
  if (r < 0) return errno_to_wasi(errno);
  wr64(out, (u64)r);
  return 0;
}

/* Entries from index `cookie` on, each a 24-byte dirent and its name; a short buffer is
 * filled completely (the guest then asks again with a bigger one). */
u32 w2c_wasi__snapshot__preview1_fd_readdir(W, u32 fd, u32 buf, u32 len, u64 cookie, u32 used_out) {
  PROF(PROF_FILE);
  Fd *f = getfd(fd);
  if (!f || !f->is_dir) return E_BADF;
  DIR *d = opendir(f->path);
  if (!d) return errno_to_wasi(errno);
  u64 idx = 0;
  u32 used = 0;
  struct dirent *e;
  while ((e = readdir(d)) && used < len) {
    if (idx++ < cookie) continue;
    u8 ent[24];
    u32 nl = strlen(e->d_name);
    memset(ent, 0, 24);
    u64 next = idx;
    memcpy(ent, &next, 8);
    memcpy(ent + 16, &nl, 4);
    ent[20] = FT_UNKNOWN;
    u32 n = len - used < 24 ? len - used : 24;
    memcpy(M(buf + used), ent, n);
    used += n;
    n = len - used < nl ? len - used : nl;
    memcpy(M(buf + used), e->d_name, n);
    used += n;
  }
  closedir(d);
  wr32(used_out, used);
  return 0;
}

u32 w2c_wasi__snapshot__preview1_path_create_directory(W, u32 fd, u32 path, u32 len) {
  Fd *d = getfd(fd);
  if (!d || !d->is_dir) return E_BADF;
  char *p = join(d, path, len);
#ifdef __DJGPP__
  int r = mkdir(p, 0755);
#else
  int r = mkdir(p, 0755);
#endif
  int e = errno;
  free(p);
  return r == 0 ? 0 : errno_to_wasi(e);
}

u32 w2c_wasi__snapshot__preview1_path_unlink_file(W, u32 fd, u32 path, u32 len) {
  Fd *d = getfd(fd);
  if (!d || !d->is_dir) return E_BADF;
  char *p = join(d, path, len);
  cache_forget(p);
  int r = unlink(p);
  int e = errno;
  free(p);
  return r == 0 ? 0 : errno_to_wasi(e);
}
