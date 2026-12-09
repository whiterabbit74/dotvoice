/*
 * Minimal libpulse.so.0 FIFO shim for Spotify Soloist on Echo Dot 2 (emOS/ARMv7).
 *
 * Implements the ~45 PulseAudio client functions dynamically loaded by Soloist
 * and converts any incoming PCM format (S16LE, S24LE, S24_32LE, S32LE, FLOAT32LE)
 * into S16LE stereo 44100 Hz written into PULSE_FIFO_PATH
 * (default: /data/local/tmp/dotvoice-spotify) at real-time playback rate.
 *
 * Real-time pacing ensures Soloist does not flood the FIFO and keeps playback
 * position / timing_info accurate in Spotify Connect.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#include <pulse/pulseaudio.h>

#define SHIM_LOG(fmt, ...) \
    do { if (getenv("PULSE_SHIM_DEBUG")) fprintf(stderr, "[pulse-shim] " fmt "\n", ##__VA_ARGS__); } while (0)

/* Атомарные счётчики ссылок: Soloist зовёт unref из разных потоков. */
#define REF_INC(x) __atomic_add_fetch(&(x), 1, __ATOMIC_ACQ_REL)
#define REF_DEC(x) __atomic_sub_fetch(&(x), 1, __ATOMIC_ACQ_REL)

/* Запись в fifo, у которого закрылся читатель, даёт SIGPIPE и по умолчанию
   убивает Soloist. Если хозяин процесса сам не поставил обработчик — игнорируем
   (write вернёт EPIPE, и мы просто закроем fifo). */
__attribute__((constructor)) static void shim_init(void) {
    struct sigaction old;
    if (sigaction(SIGPIPE, NULL, &old) == 0 && old.sa_handler == SIG_DFL) {
        signal(SIGPIPE, SIG_IGN);
    }
}

static uint64_t mono_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
}

/* ---------------- mainloop ---------------- */

struct pa_threaded_mainloop {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    pa_mainloop_api api;
    int running;
};

pa_threaded_mainloop *pa_threaded_mainloop_new(void) {
    pa_threaded_mainloop *m = calloc(1, sizeof(*m));
    if (!m) return NULL;
    pthread_mutexattr_t attr;
    pthread_mutexattr_init(&attr);
    pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_RECURSIVE);
    pthread_mutex_init(&m->mu, &attr);
    pthread_mutexattr_destroy(&attr);
    /* Ожидание по монотонным часам: перевод системных часов (SNTP с 2010 на
       2026) не должен вешать wait. */
    pthread_condattr_t ca;
    pthread_condattr_init(&ca);
    pthread_condattr_setclock(&ca, CLOCK_MONOTONIC);
    pthread_cond_init(&m->cv, &ca);
    pthread_condattr_destroy(&ca);
    m->api.userdata = m;
    return m;
}

void pa_threaded_mainloop_free(pa_threaded_mainloop *m) {
    if (!m) return;
    pthread_cond_destroy(&m->cv);
    pthread_mutex_destroy(&m->mu);
    free(m);
}

int pa_threaded_mainloop_start(pa_threaded_mainloop *m) {
    if (!m) return -1;
    m->running = 1;
    return 0;
}

void pa_threaded_mainloop_stop(pa_threaded_mainloop *m) {
    if (!m) return;
    m->running = 0;
}

void pa_threaded_mainloop_lock(pa_threaded_mainloop *m) {
    if (m) pthread_mutex_lock(&m->mu);
}

void pa_threaded_mainloop_unlock(pa_threaded_mainloop *m) {
    if (m) pthread_mutex_unlock(&m->mu);
}

void pa_threaded_mainloop_wait(pa_threaded_mainloop *m) {
    if (!m) return;
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    ts.tv_nsec += 50000000L; /* 50ms safety wakeup */
    if (ts.tv_nsec >= 1000000000L) { ts.tv_sec += 1; ts.tv_nsec -= 1000000000L; }
    pthread_cond_timedwait(&m->cv, &m->mu, &ts);
}

void pa_threaded_mainloop_signal(pa_threaded_mainloop *m, int wait_for_accept) {
    (void)wait_for_accept;
    if (m) pthread_cond_broadcast(&m->cv);
}

pa_mainloop_api *pa_threaded_mainloop_get_api(pa_threaded_mainloop *m) {
    return m ? &m->api : NULL;
}

/* ---------------- operation ---------------- */

struct pa_operation {
    int ref;
    pa_operation_state_t state;
};

static pa_operation *op_done(void) {
    pa_operation *o = calloc(1, sizeof(*o));
    if (o) { o->ref = 1; o->state = PA_OPERATION_DONE; }
    return o;
}

pa_operation_state_t pa_operation_get_state(const pa_operation *o) {
    return o ? o->state : PA_OPERATION_CANCELLED;
}

void pa_operation_unref(pa_operation *o) {
    if (!o) return;
    if (REF_DEC(o->ref) <= 0) free(o);
}

/* ---------------- proplist ---------------- */

struct pa_proplist { int dummy; };

pa_proplist *pa_proplist_new(void) { return calloc(1, sizeof(pa_proplist)); }
void pa_proplist_free(pa_proplist *p) { free(p); }
int pa_proplist_sets(pa_proplist *p, const char *key, const char *value) {
    (void)p; (void)key; (void)value;
    return 0;
}

/* ---------------- volume & helpers ---------------- */

pa_cvolume *pa_cvolume_set(pa_cvolume *a, unsigned channels, pa_volume_t v) {
    if (!a) return NULL;
    if (channels > PA_CHANNELS_MAX) channels = PA_CHANNELS_MAX;
    a->channels = (uint8_t)channels;
    for (unsigned i = 0; i < channels; i++) a->values[i] = v;
    return a;
}

pa_volume_t pa_cvolume_avg(const pa_cvolume *a) {
    if (!a || a->channels == 0) return PA_VOLUME_NORM;
    unsigned n = a->channels > PA_CHANNELS_MAX ? PA_CHANNELS_MAX : a->channels;
    uint64_t sum = 0;
    for (unsigned i = 0; i < n; i++) sum += a->values[i];
    return (pa_volume_t)(sum / n);
}

struct timeval *pa_gettimeofday(struct timeval *tv) {
    if (tv) gettimeofday(tv, NULL);
    return tv;
}

pa_usec_t pa_timeval_diff(const struct timeval *a, const struct timeval *b) {
    if (!a || !b) return 0;
    int64_t da = (int64_t)a->tv_sec * 1000000LL + a->tv_usec;
    int64_t db = (int64_t)b->tv_sec * 1000000LL + b->tv_usec;
    return (pa_usec_t)(da > db ? da - db : db - da);
}

size_t pa_sample_size_local(pa_sample_format_t f) {
    switch (f) {
        case PA_SAMPLE_U8:
        case PA_SAMPLE_ALAW:
        case PA_SAMPLE_ULAW: return 1;
        case PA_SAMPLE_S16LE:
        case PA_SAMPLE_S16BE: return 2;
        case PA_SAMPLE_S24LE:
        case PA_SAMPLE_S24BE: return 3;
        case PA_SAMPLE_FLOAT32LE:
        case PA_SAMPLE_FLOAT32BE:
        case PA_SAMPLE_S32LE:
        case PA_SAMPLE_S32BE:
        case PA_SAMPLE_S24_32LE:
        case PA_SAMPLE_S24_32BE: return 4;
        default: return 2;
    }
}

size_t pa_usec_to_bytes(pa_usec_t t, const pa_sample_spec *spec) {
    if (!spec || spec->rate == 0 || spec->channels == 0) return 0;
    size_t fs = pa_sample_size_local(spec->format) * spec->channels;
    uint64_t frames = ((uint64_t)t * (uint64_t)spec->rate) / 1000000ULL;
    return (size_t)(frames * fs);
}

const char *pa_strerror(int error) {
    (void)error;
    return "OK";
}

/* ---------------- context ---------------- */

struct pa_context {
    int ref;
    pa_threaded_mainloop *ml;
    pa_context_state_t state;
    pa_context_notify_cb_t state_cb;
    void *state_ud;
    pa_context_subscribe_cb_t sub_cb;
    void *sub_ud;
    pa_cvolume vol;
    int err;
};

pa_context *pa_context_new(pa_mainloop_api *mainloop, const char *name) {
    (void)name;
    pa_context *c = calloc(1, sizeof(*c));
    if (!c) return NULL;
    c->ref = 1;
    c->ml = mainloop ? (pa_threaded_mainloop *)mainloop->userdata : NULL;
    c->state = PA_CONTEXT_UNCONNECTED;
    pa_cvolume_set(&c->vol, 2, PA_VOLUME_NORM);
    return c;
}

void pa_context_unref(pa_context *c) {
    if (!c) return;
    if (REF_DEC(c->ref) <= 0) free(c);
}

/* Коллбэк может сделать unref: держим свою ссылку, пока он идёт. */
static void context_notify(pa_context *c) {
    REF_INC(c->ref);
    if (c->state_cb) c->state_cb(c, c->state_ud);
    if (c->ml) pa_threaded_mainloop_signal(c->ml, 0);
    pa_context_unref(c);
}

void pa_context_set_state_callback(pa_context *c, pa_context_notify_cb_t cb, void *userdata) {
    if (!c) return;
    c->state_cb = cb;
    c->state_ud = userdata;
}

void pa_context_set_subscribe_callback(pa_context *c, pa_context_subscribe_cb_t cb, void *userdata) {
    if (!c) return;
    c->sub_cb = cb;
    c->sub_ud = userdata;
}

pa_operation *pa_context_subscribe(pa_context *c, pa_subscription_mask_t m, pa_context_success_cb_t cb, void *userdata) {
    (void)m;
    if (cb) cb(c, 1, userdata);
    return op_done();
}

int pa_context_connect(pa_context *c, const char *server, pa_context_flags_t flags, const pa_spawn_api *api) {
    (void)server; (void)flags; (void)api;
    if (!c) return -1;
    SHIM_LOG("context_connect -> READY");
    c->state = PA_CONTEXT_READY;
    context_notify(c);
    return 0;
}

void pa_context_disconnect(pa_context *c) {
    if (!c) return;
    c->state = PA_CONTEXT_TERMINATED;
    context_notify(c);
}

pa_context_state_t pa_context_get_state(const pa_context *c) {
    return c ? c->state : PA_CONTEXT_FAILED;
}

int pa_context_errno(const pa_context *c) {
    return c ? c->err : 0;
}

pa_operation *pa_context_get_sink_input_info(pa_context *c, uint32_t idx, pa_sink_input_info_cb_t cb, void *userdata) {
    if (cb && c) {
        pa_sink_input_info info;
        memset(&info, 0, sizeof(info));
        info.index = idx;
        info.name = "soloist";
        info.volume = c->vol;
        info.has_volume = 1;
        info.volume_writable = 1;
        info.mute = 0;
        cb(c, &info, 0, userdata);
        cb(c, NULL, 1, userdata);
    }
    return op_done();
}

pa_operation *pa_context_set_sink_input_volume(pa_context *c, uint32_t idx, const pa_cvolume *volume, pa_context_success_cb_t cb, void *userdata) {
    (void)idx;
    if (c && volume) c->vol = *volume;
    if (cb) cb(c, 1, userdata);
    return op_done();
}

/* ---------------- stream ---------------- */

struct pa_stream {
    int ref;
    pa_context *ctx;
    pa_sample_spec spec;
    pa_stream_state_t state;
    pa_stream_notify_cb_t state_cb;
    void *state_ud;
    pa_stream_notify_cb_t started_cb;
    void *started_ud;
    pa_stream_notify_cb_t underflow_cb;
    void *underflow_ud;
    int corked;
    int started;
    int fifo_fd;
    uint64_t bytes_written;
    uint64_t bytes_read_est;
    uint64_t play_origin_us;
    uint64_t play_origin_bytes;
    size_t tlength;
    pa_timing_info timing;
    double rs_pos;
    int16_t prev_l;
    int16_t prev_r;
    int has_prev;
};

static const char *fifo_path(void) {
    const char *p = getenv("PULSE_FIFO_PATH");
    return (p && p[0]) ? p : "/data/local/tmp/dotvoice-spotify";
}

static void stream_close_fifo(pa_stream *s) {
    if (s->fifo_fd >= 0) {
        close(s->fifo_fd);
        s->fifo_fd = -1;
    }
}

static int stream_open_fifo(pa_stream *s) {
    if (s->fifo_fd >= 0) return s->fifo_fd;
    const char *p = fifo_path();
    /* fifo создаёт dotvoice (0600). Здесь — только если его ещё нет. */
    mkfifo(p, 0600);
    /* Non-blocking write open: succeeds only if a reader (dotvoice) holds fifo open.
       If no reader yet, we drop gracefully instead of deadlocking Soloist.
       O_NOFOLLOW + S_ISFIFO: симлинк или обычный файл на этом месте не пишем. */
    int fd = open(p, O_WRONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC);
    if (fd >= 0) {
        struct stat st;
        if (fstat(fd, &st) != 0 || !S_ISFIFO(st.st_mode)) {
            close(fd);
            return -1;
        }
        s->fifo_fd = fd;
        SHIM_LOG("opened fifo %s fd=%d", p, fd);
    }
    return s->fifo_fd;
}

static void stream_advance_clock(pa_stream *s) {
    if (s->corked || !s->started || s->play_origin_us == 0) return;
    size_t fs = pa_sample_size_local(s->spec.format) * s->spec.channels;
    uint64_t bps = (uint64_t)s->spec.rate * (uint64_t)fs;
    if (bps == 0) return;
    uint64_t now = mono_us();
    if (now <= s->play_origin_us) return;
    uint64_t elapsed_us = now - s->play_origin_us;
    uint64_t played = s->play_origin_bytes + (elapsed_us * bps) / 1000000ULL;
    if (played > s->bytes_written) {
        played = s->bytes_written;
        s->play_origin_us = now;
        s->play_origin_bytes = played;
    }
    s->bytes_read_est = played;
}

pa_stream *pa_stream_new_with_proplist(pa_context *c, const char *name, const pa_sample_spec *ss, const pa_channel_map *map, pa_proplist *p) {
    (void)name; (void)map; (void)p;
    /* Как настоящий libpulse: неверный формат — ошибка (rate 0 зациклил бы
       ресемплер, channels > 32 вышли бы за values[]). */
    if (ss && (ss->rate == 0 || ss->rate > 384000 || ss->channels == 0 ||
               ss->channels > PA_CHANNELS_MAX)) {
        fprintf(stderr, "[pulse-shim] bad sample spec rate=%u ch=%u\n", ss->rate, (unsigned)ss->channels);
        return NULL;
    }
    pa_stream *s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    s->ref = 1;
    s->ctx = c;
    if (c) REF_INC(c->ref);
    if (ss) {
        s->spec = *ss;
    } else {
        s->spec.format = PA_SAMPLE_S16LE;
        s->spec.rate = 44100;
        s->spec.channels = 2;
    }
    s->state = PA_STREAM_UNCONNECTED;
    s->fifo_fd = -1;
    s->tlength = pa_usec_to_bytes(200000, &s->spec); /* 200ms target buffer */
    if (s->tlength < 16384) s->tlength = 16384;
    fprintf(stderr, "[pulse-shim] stream_new format=%d rate=%u ch=%u tlength=%zu\n",
            (int)s->spec.format, s->spec.rate, (unsigned)s->spec.channels, s->tlength);
    return s;
}

pa_stream *pa_stream_new(pa_context *c, const char *name, const pa_sample_spec *ss, const pa_channel_map *map) {
    return pa_stream_new_with_proplist(c, name, ss, map, NULL);
}

void pa_stream_unref(pa_stream *s) {
    if (!s) return;
    if (REF_DEC(s->ref) <= 0) {
        stream_close_fifo(s);
        if (s->ctx) pa_context_unref(s->ctx);
        free(s);
    }
}

void pa_stream_set_state_callback(pa_stream *s, pa_stream_notify_cb_t cb, void *userdata) {
    if (!s) return;
    s->state_cb = cb;
    s->state_ud = userdata;
}

void pa_stream_set_started_callback(pa_stream *s, pa_stream_notify_cb_t cb, void *userdata) {
    if (!s) return;
    s->started_cb = cb;
    s->started_ud = userdata;
}

void pa_stream_set_underflow_callback(pa_stream *s, pa_stream_notify_cb_t cb, void *userdata) {
    if (!s) return;
    s->underflow_cb = cb;
    s->underflow_ud = userdata;
}

/* Коллбэк может сделать unref: держим свою ссылку, пока он идёт. */
static void stream_notify(pa_stream *s, pa_stream_notify_cb_t cb, void *ud) {
    REF_INC(s->ref);
    if (cb) cb(s, ud);
    if (s->ctx && s->ctx->ml) pa_threaded_mainloop_signal(s->ctx->ml, 0);
    pa_stream_unref(s);
}

int pa_stream_connect_playback(
    pa_stream *s, const char *dev, const pa_buffer_attr *attr,
    pa_stream_flags_t flags, const pa_cvolume *volume, pa_stream *sync_stream
) {
    (void)dev; (void)sync_stream;
    if (!s) return -1;
    if (attr && attr->tlength != (uint32_t)-1 && attr->tlength >= 8192) {
        s->tlength = attr->tlength;
    }
    if (volume && s->ctx) s->ctx->vol = *volume;
    s->corked = (flags & PA_STREAM_START_CORKED) ? 1 : 0;
    s->state = PA_STREAM_READY;
    SHIM_LOG("stream_connect_playback corked=%d tlength=%zu", s->corked, s->tlength);
    stream_notify(s, s->state_cb, s->state_ud);
    return 0;
}

int pa_stream_disconnect(pa_stream *s) {
    if (!s) return -1;
    stream_close_fifo(s);
    s->state = PA_STREAM_TERMINATED;
    stream_notify(s, s->state_cb, s->state_ud);
    return 0;
}

pa_stream_state_t pa_stream_get_state(const pa_stream *s) {
    return s ? s->state : PA_STREAM_FAILED;
}

uint32_t pa_stream_get_index(const pa_stream *s) {
    (void)s;
    return 1;
}

int pa_stream_is_corked(const pa_stream *s) {
    return s ? s->corked : 1;
}

pa_operation *pa_stream_cork(pa_stream *s, int b, pa_stream_success_cb_t cb, void *userdata) {
    if (s) {
        stream_advance_clock(s);
        s->corked = b ? 1 : 0;
        if (s->corked) {
            stream_close_fifo(s);
        } else {
            s->play_origin_us = mono_us();
            s->play_origin_bytes = s->bytes_read_est;
        }
        SHIM_LOG("stream_cork b=%d", s->corked);
    }
    if (cb) cb(s, 1, userdata);
    return op_done();
}

pa_operation *pa_stream_flush(pa_stream *s, pa_stream_success_cb_t cb, void *userdata) {
    if (s) {
        s->bytes_read_est = s->bytes_written;
        s->play_origin_us = mono_us();
        s->play_origin_bytes = s->bytes_read_est;
        s->has_prev = 0;
        s->rs_pos = 0.0;
    }
    if (cb) cb(s, 1, userdata);
    return op_done();
}

size_t pa_stream_writable_size(const pa_stream *cs) {
    pa_stream *s = (pa_stream *)cs;
    if (!s || s->state != PA_STREAM_READY) return 0;
    stream_advance_clock(s);
    uint64_t queued = (s->bytes_written > s->bytes_read_est) ? (s->bytes_written - s->bytes_read_est) : 0;
    if (queued >= s->tlength) return 0;
    return (size_t)(s->tlength - queued);
}

static inline int16_t clamp_s16(int32_t v) {
    if (v > 32767) return 32767;
    if (v < -32768) return -32768;
    return (int16_t)v;
}

static inline int16_t sample_to_s16(const uint8_t *p, pa_sample_format_t fmt, double gain) {
    double f = 0.0;
    switch (fmt) {
        case PA_SAMPLE_S16LE: {
            int16_t v;
            memcpy(&v, p, 2);
            f = (double)v;
            break;
        }
        case PA_SAMPLE_FLOAT32LE: {
            float v;
            memcpy(&v, p, 4);
            f = (double)v * 32767.0;
            break;
        }
        case PA_SAMPLE_S32LE: {
            int32_t v;
            memcpy(&v, p, 4);
            f = (double)(v >> 16);
            break;
        }
        case PA_SAMPLE_S24_32LE: {
            uint32_t u;
            memcpy(&u, p, 4);
            /* Сдвиг беззнаковый (знаковый влево — UB), знак берём из 24-го бита. */
            int32_t v = (int32_t)(u << 8);
            f = (double)(v >> 16);
            break;
        }
        case PA_SAMPLE_U8:
            f = (double)(((int)p[0] - 128) * 256);
            break;
        case PA_SAMPLE_ALAW:
        case PA_SAMPLE_ULAW:
            /* Однобайтные сжатые форматы Soloist не шлёт: тишина вместо
               чтения двух байт за краем кадра. */
            f = 0.0;
            break;
        case PA_SAMPLE_S24LE: {
            int32_t v = (int32_t)p[0] | ((int32_t)p[1] << 8) | ((int32_t)(int8_t)p[2] << 16);
            f = (double)(v >> 8);
            break;
        }
        default: {
            int16_t v;
            memcpy(&v, p, 2);
            f = (double)v;
            break;
        }
    }
    double g = f * gain;
    /* NaN/Inf из FLOAT32 и огромные значения: lrint на них — UB. */
    if (!isfinite(g)) g = 0.0;
    if (g > 32767.0) g = 32767.0;
    if (g < -32768.0) g = -32768.0;
    return (int16_t)lrint(g);
}

static void write_fifo_best_effort(pa_stream *s, const void *buf, size_t len) {
    int fd = stream_open_fifo(s);
    if (fd < 0) return;
    const uint8_t *p = (const uint8_t *)buf;
    size_t left = len;
    int tries = 0;
    while (left > 0 && tries < 20) {
        ssize_t w = write(fd, p, left);
        if (w > 0) {
            p += w;
            left -= (size_t)w;
        } else if (w < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            usleep(2000);
            tries++;
        } else if (w < 0 && errno == EINTR) {
            continue;
        } else {
            /* EPIPE: reader closed */
            stream_close_fifo(s);
            break;
        }
    }
}

int pa_stream_write(pa_stream *s, const void *data, size_t nbytes, pa_free_cb_t free_cb, int64_t offset, pa_seek_mode_t seek) {
    (void)offset; (void)seek;
    if (!s || !data || nbytes == 0) {
        if (free_cb && data) free_cb((void *)data);
        return 0;
    }

    REF_INC(s->ref);
    if (!s->started) {
        s->started = 1;
        s->play_origin_us = mono_us();
        s->play_origin_bytes = s->bytes_read_est;
        if (s->started_cb) s->started_cb(s, s->started_ud);
    }

    size_t ss = pa_sample_size_local(s->spec.format);
    unsigned ch = s->spec.channels ? s->spec.channels : 2;
    size_t fs = ss * ch;
    size_t frames = nbytes / fs;

    double gain = 1.0;
    if (s->ctx) {
        pa_volume_t v = pa_cvolume_avg(&s->ctx->vol);
        if (v < PA_VOLUME_NORM) {
            double lin = (double)v / (double)PA_VOLUME_NORM;
            gain = lin * lin * lin; /* PulseAudio cubic volume curve */
        }
    }

    /* Convert incoming frames to S16LE stereo 44100 Hz */
    if (frames > 0) {
        int16_t out[4096];
        size_t opos = 0;
        const uint8_t *src = (const uint8_t *)data;
        if (s->spec.rate == 44100 && s->spec.format == PA_SAMPLE_S16LE && ch == 2 && gain >= 0.999) {
            write_fifo_best_effort(s, data, frames * 4);
        } else if (s->spec.rate == 44100) {
            for (size_t i = 0; i < frames; i++) {
                int16_t l = sample_to_s16(src + i * fs, s->spec.format, gain);
                int16_t r = (ch >= 2) ? sample_to_s16(src + i * fs + ss, s->spec.format, gain) : l;
                out[opos++] = l;
                out[opos++] = r;
                if (opos >= 4094) {
                    write_fifo_best_effort(s, out, opos * sizeof(int16_t));
                    opos = 0;
                }
            }
            if (opos > 0) write_fifo_best_effort(s, out, opos * sizeof(int16_t));
        } else {
            /* Linear resample spec.rate -> 44100 Hz */
            double step = (double)s->spec.rate / 44100.0;
            if (!(step > 0.0)) step = 1.0; /* spec проверен в stream_new; на всякий случай */
            for (size_t i = 0; i < frames; i++) {
                int16_t l = sample_to_s16(src + i * fs, s->spec.format, gain);
                int16_t r = (ch >= 2) ? sample_to_s16(src + i * fs + ss, s->spec.format, gain) : l;
                if (!s->has_prev) {
                    s->prev_l = l; s->prev_r = r; s->has_prev = 1;
                }
                while (s->rs_pos < 1.0) {
                    double t = s->rs_pos;
                    out[opos++] = clamp_s16((int32_t)lrint(s->prev_l * (1.0 - t) + l * t));
                    out[opos++] = clamp_s16((int32_t)lrint(s->prev_r * (1.0 - t) + r * t));
                    s->rs_pos += step;
                    if (opos >= 4094) {
                        write_fifo_best_effort(s, out, opos * sizeof(int16_t));
                        opos = 0;
                    }
                }
                s->rs_pos -= 1.0;
                s->prev_l = l;
                s->prev_r = r;
            }
            if (opos > 0) write_fifo_best_effort(s, out, opos * sizeof(int16_t));
        }
    }

    s->bytes_written += nbytes;
    stream_advance_clock(s);

    if (free_cb) free_cb((void *)data);
    pa_stream_unref(s);
    return 0;
}

pa_operation *pa_stream_update_timing_info(pa_stream *s, pa_stream_success_cb_t cb, void *userdata) {
    if (s) {
        stream_advance_clock(s);
        gettimeofday(&s->timing.timestamp, NULL);
        s->timing.synchronized_clocks = 1;
        s->timing.sink_usec = 50000;
        s->timing.transport_usec = 0;
        s->timing.playing = (!s->corked && s->started) ? 1 : 0;
        s->timing.write_index_corrupt = 0;
        s->timing.write_index = (int64_t)s->bytes_written;
        s->timing.read_index_corrupt = 0;
        s->timing.read_index = (int64_t)s->bytes_read_est;
        s->timing.configured_sink_usec = 200000;
    }
    if (cb) cb(s, 1, userdata);
    return op_done();
}

const pa_timing_info *pa_stream_get_timing_info(pa_stream *s) {
    if (!s) return NULL;
    stream_advance_clock(s);
    gettimeofday(&s->timing.timestamp, NULL);
    s->timing.synchronized_clocks = 1;
    s->timing.sink_usec = 50000;
    s->timing.playing = (!s->corked && s->started) ? 1 : 0;
    s->timing.write_index = (int64_t)s->bytes_written;
    s->timing.read_index = (int64_t)s->bytes_read_est;
    return &s->timing;
}
