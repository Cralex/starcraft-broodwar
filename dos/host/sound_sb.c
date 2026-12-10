/* Sound Blaster 16 output (DOS): 16-bit stereo at 22050 Hz from an auto-initialize DMA ring
 * in conventional memory. Nothing of the game runs in the interrupt: sb_pump(), called once a
 * presented frame, reads the DMA position and refills the ring ahead of it from the game's
 * mixer (the export scbw_audio_take); the game also calls it while it waits or sleeps, and
 * between MPQ sectors while it loads. The
 * IRQ handler acknowledges the DSP and clears the half of the ring that just played, so
 * while nothing refills it (loading) the card plays silence, not the old sound again.
 * BLASTER (A220 I5 D1 H5) gives the card's settings; SCBW_MUTE or no card: no sound.
 * Debug: SCBW_WAV=file also writes the samples sent to the card to a WAV file. */
#include <dos.h>
#include <dpmi.h>
#include <go32.h>
#include <pc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/nearptr.h>
#include <time.h>

#include "host.h"

#define RATE 22050
#define RING 16384      /* frames (4 bytes each): 64 KB, 740 ms */
#define AHEAD_MIN 3072  /* frames kept written ahead of the play position: 140 ms ... */
#define AHEAD_MAX 7680  /* ... up to 350 ms while frames come slowly (less than half the ring:
                         * the IRQ clears each half after it plays) */

static int sb_on;
static int base, irq, dma16;
static u8 *ring;      /* near pointer to the DMA buffer */
static u32 ring_phys;
static int wpos;      /* next frame to write */
static int ahead_target = AHEAD_MIN; /* frames to keep written ahead (follows the refill gaps) */
static int dos_seg, dos_sel;
static _go32_dpmi_seginfo old_irq, new_irq;
static FILE *wav;
static u32 wav_bytes;

static void wav_header(void) {
  u32 h[11] = {0x46464952, 36 + wav_bytes, 0x45564157, 0x20746d66, 16, 0x00020001, RATE, RATE * 4, 0x00100004, 0x61746164, wav_bytes};
  fseek(wav, 0, SEEK_SET);
  fwrite(h, 4, 11, wav);
  fseek(wav, 0, SEEK_END);
}
static int irq_vec;

static int dsp_reset(void) {
  outportb(base + 6, 1);
  for (int i = 0; i < 100; i++) inportb(base + 6); /* > 3 us */
  outportb(base + 6, 0);
  for (int i = 0; i < 10000; i++)
    if ((inportb(base + 0xe) & 0x80) && inportb(base + 0xa) == 0xaa) return 1;
  return 0;
}

static void dsp_write(u8 v) {
  for (int i = 0; i < 65536 && (inportb(base + 0xc) & 0x80); i++) {}
  outportb(base + 0xc, v);
}

static u8 dsp_read(void) {
  for (int i = 0; i < 65536 && !(inportb(base + 0xe) & 0x80); i++) {}
  return inportb(base + 0xa);
}

static volatile int irq_halves; /* halves played */

static void sb_irq(void) {
  /* The half that just played: pump only writes ahead of the play position, which is now at
   * the start of the other half, and less than a half ahead. */
  u32 *h = (u32 *)ring + (irq_halves & 1) * (RING / 2);
  for (int i = 0; i < RING / 2; i++) h[i] = 0;
  irq_halves++;
  inportb(base + 0xf); /* acknowledge a 16-bit interrupt */
  if (irq >= 8) outportb(0xa0, 0x20);
  outportb(0x20, 0x20);
}
static void sb_irq_end(void) {}

/* Frames the card has played into the ring (0..RING-1): from the DMA word count left. */
static int play_pos(void) {
  int ch = dma16 - 4, port = 0xc2 + 4 * ch; /* count register: 0xc6 for channel 5 */
  disable();
  outportb(0xd8, 0);
  int lo = inportb(port), hi = inportb(port);
  enable();
  int left = (hi << 8 | lo) + 1; /* words */
  int done = RING * 2 - left;
  if (done < 0) done = 0;
  return (done / 2) % RING;
}

static int parse_blaster(void) {
  const char *b = getenv("BLASTER");
  if (!b) return 0;
  base = 0x220, irq = 5, dma16 = 5;
  for (const char *p = b; *p; p++) {
    if (*p == 'A' || *p == 'a') base = strtol(p + 1, NULL, 16);
    else if (*p == 'I' || *p == 'i') irq = strtol(p + 1, NULL, 10);
    else if (*p == 'H' || *p == 'h') dma16 = strtol(p + 1, NULL, 10);
  }
  return dma16 >= 5 && dma16 <= 7;
}

void sb_init(void) {
  if (getenv("SCBW_MUTE") || !parse_blaster()) return;
  if (!dsp_reset()) return;
  dsp_write(0xe1);
  int major = dsp_read();
  dsp_read();
  if (major < 4) {
    if (debug_log) fprintf(debug_log, "[host] Sound Blaster DSP %d: a Sound Blaster 16 (DSP 4) is needed, no sound\n", major);
    return;
  }
  /* The ring must not cross a 128 KB boundary (16-bit DMA): take twice its size, use the
   * half that does not. */
  int bytes = RING * 4;
  dos_seg = __dpmi_allocate_dos_memory((bytes * 2 + 15) / 16, &dos_sel);
  if (dos_seg < 0) return;
  ring_phys = (u32)dos_seg << 4;
  if ((ring_phys >> 17) != ((ring_phys + bytes - 1) >> 17)) ring_phys = (ring_phys + bytes) & ~0x1ffffu;
  ring = (u8 *)(ring_phys + __djgpp_conventional_base);
  memset(ring, 0, bytes);

  /* IRQ handler. */
  irq_vec = irq < 8 ? 8 + irq : 0x70 + irq - 8;
  _go32_dpmi_lock_code(sb_irq, (char *)sb_irq_end - (char *)sb_irq);
  _go32_dpmi_lock_data(&base, sizeof base);
  _go32_dpmi_lock_data(&irq, sizeof irq);
  _go32_dpmi_lock_data(&ring, sizeof ring);
  _go32_dpmi_lock_data((void *)&irq_halves, sizeof irq_halves);
  _go32_dpmi_get_protected_mode_interrupt_vector(irq_vec, &old_irq);
  new_irq.pm_offset = (unsigned long)sb_irq;
  new_irq.pm_selector = _go32_my_cs();
  _go32_dpmi_allocate_iret_wrapper(&new_irq);
  _go32_dpmi_set_protected_mode_interrupt_vector(irq_vec, &new_irq);
  if (irq < 8) outportb(0x21, inportb(0x21) & ~(1 << irq));
  else outportb(0xa1, inportb(0xa1) & ~(1 << (irq - 8))), outportb(0x21, inportb(0x21) & ~4);

  /* DMA: channel dma16, auto-initialize, memory to card. */
  int ch = dma16 - 4;
  static const int page_port[4] = {0, 0x8b, 0x89, 0x8a};
  u32 words = bytes / 2;
  outportb(0xd4, 4 | ch);
  outportb(0xd8, 0);
  outportb(0xd6, 0x58 | ch);
  outportb(0xc0 + 4 * ch, (ring_phys >> 1) & 0xff);
  outportb(0xc0 + 4 * ch, (ring_phys >> 9) & 0xff);
  outportb(page_port[ch], (ring_phys >> 16) & 0xfe);
  outportb(0xc2 + 4 * ch, (words - 1) & 0xff);
  outportb(0xc2 + 4 * ch, (words - 1) >> 8);
  outportb(0xd4, ch);

  /* DSP: rate, then 16-bit auto-initialize output, signed stereo; an interrupt each half. */
  dsp_write(0x41);
  dsp_write(RATE >> 8);
  dsp_write(RATE & 0xff);
  u32 half = words / 2 - 1;
  dsp_write(0xb6);
  dsp_write(0x30);
  dsp_write(half & 0xff);
  dsp_write(half >> 8);
  wpos = AHEAD_MIN / 2;
  sb_on = 1;
  if (getenv("SCBW_WAV") && (wav = fopen(getenv("SCBW_WAV"), "wb"))) wav_header();
  if (debug_log) fprintf(debug_log, "[host] Sound Blaster 16 at %#x, IRQ %d, DMA %d\n", base, irq, dma16), fflush(debug_log);
}

static void sb_fill(void);

/* Writes the game's mixer output from wpos up to ahead_target frames past the play position, and
 * silence after it (what plays if no frame comes in time). */
void sb_pump(void) {
  static int busy;
  if (!sb_on || busy) return;
  busy = 1;
  sb_fill();
  busy = 0;
}

/* Frames written but not yet played (0 without a card): what the mixer gives now is heard
 * this much later. */
int sb_ahead(void) {
  if (!sb_on) return 0;
  return (wpos - play_pos() + RING) % RING;
}

/* The time between refills sets how far ahead to write: the longest gap of the last two
 * 2-second windows, with a margin. Fast frames keep the delay of new sounds short; slow
 * ones (screens with movies, the briefing) get the room they need. Stalls of over a second
 * (loading) are left out: no buffer covers them. */
static void track_gaps(void) {
  static uclock_t last_fill, window_start;
  static int gap_max, gap_prev; /* ms */
  static int trace = -1;
  if (trace < 0) trace = getenv("SCBW_TRACE") != NULL;
  uclock_t now = uclock();
  if (last_fill) {
    int gap = (int)((now - last_fill) * 1000 / UCLOCKS_PER_SEC);
    if (trace && debug_log && gap > 125)
      fprintf(debug_log, "[host] sound: %d ms without a refill (frame %u, writing %d ms ahead)\n", gap, debug_frame_no(), ahead_target * 1000 / RATE);
    if (gap < 1000 && gap > gap_max) gap_max = gap;
  }
  last_fill = now;
  if (now - window_start > 2 * UCLOCKS_PER_SEC) window_start = now, gap_prev = gap_max, gap_max = 0;
  int worst = gap_max > gap_prev ? gap_max : gap_prev;
  int t = (worst * 5 / 4 + 30) * RATE / 1000;
  ahead_target = t < AHEAD_MIN ? AHEAD_MIN : t > AHEAD_MAX ? AHEAD_MAX : t;
}

static void sb_fill(void) {
  track_gaps();
  int play = play_pos();
  int ahead = (wpos - play + RING) % RING;
  /* Behind the play position (a long stall, such as loading): start again just ahead. */
  if (ahead > AHEAD_MAX + 1024) wpos = (play + 256) % RING, ahead = 256;
  int want = ahead_target - ahead;
  if (want <= 0) return;
  u32 p = w2c_scbw_scbw_audio_take(&host_inst, want);
  const u8 *src = p ? host_mem->data + p : NULL;
  if (wav && src) fwrite(src, 4, want, wav), wav_bytes += want * 4;
  for (int done = 0; done < want;) {
    int n = want - done;
    if (n > RING - wpos) n = RING - wpos;
    if (src) memcpy(ring + wpos * 4, src + done * 4, n * 4);
    else memset(ring + wpos * 4, 0, n * 4);
    done += n;
    wpos = (wpos + n) % RING;
  }
  /* Silence from wpos up to shortly before the play position. */
  int quiet = (play - wpos + RING) % RING - 64;
  for (int q = wpos; quiet > 0;) {
    int n = quiet < RING - q ? quiet : RING - q;
    memset(ring + q * 4, 0, n * 4);
    quiet -= n;
    q = (q + n) % RING;
  }
}

void sb_shutdown(void) {
  if (!sb_on) return;
  if (wav) wav_header(), fclose(wav), wav = NULL;
  dsp_write(0xd5); /* pause 16-bit output */
  dsp_write(0xd9); /* end auto-initialize */
  dsp_reset();
  outportb(0xd4, 4 | (dma16 - 4));
  if (irq < 8) outportb(0x21, inportb(0x21) | (1 << irq));
  _go32_dpmi_set_protected_mode_interrupt_vector(irq_vec, &old_irq);
  _go32_dpmi_free_iret_wrapper(&new_irq);
  __dpmi_free_dos_memory(dos_sel);
  sb_on = 0;
}
