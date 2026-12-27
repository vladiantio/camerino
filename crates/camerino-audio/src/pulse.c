#define _GNU_SOURCE
#include "pulse.h"

#include <pulse/error.h>
#include <pulse/simple.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

struct CamerinoPulseRec {
    pa_simple *pa;
    pthread_t thread;
    atomic_int stop;
    CamerinoPcmCb cb;
    void *user;
    int rate;
    int channels;
    int frames;
};

static void *rec_thread(void *arg)
{
    CamerinoPulseRec *r = arg;
    int bytes = r->frames * r->channels * (int)sizeof(float);
    float *buf = malloc((size_t)bytes);
    if (!buf)
        return NULL;
    while (!atomic_load(&r->stop)) {
        int err = 0;
        if (pa_simple_read(r->pa, buf, (size_t)bytes, &err) < 0) {
            fprintf(stderr, "camerino: pulse read error: %s\n", pa_strerror(err));
            usleep(100000);
            if (atomic_load(&r->stop))
                break;
            continue;
        }
        if (r->cb)
            r->cb(r->user, buf, r->frames);
    }
    free(buf);
    return NULL;
}

CamerinoPulseRec *camerino_pulse_record_start(const char *source, int rate, int channels,
                                              CamerinoPcmCb cb, void *user)
{
    pa_sample_spec ss = {
        .format = PA_SAMPLE_FLOAT32LE,
        .rate = (uint32_t)rate,
        .channels = (uint8_t)channels,
    };
    pa_buffer_attr attr;
    memset(&attr, 0, sizeof(attr));
    attr.maxlength = (uint32_t)-1;
    attr.fragsize = (uint32_t)(480 * channels * (int)sizeof(float));
    int err = 0;
    pa_simple *pa = pa_simple_new(NULL, "Camerino", PA_STREAM_RECORD, source, "capture", &ss, NULL, &attr, &err);
    if (!pa) {
        fprintf(stderr, "camerino: pa_simple_new(record, %s) failed: %s\n", source ? source : "(default)", pa_strerror(err));
        return NULL;
    }
    CamerinoPulseRec *r = calloc(1, sizeof(*r));
    if (!r) {
        pa_simple_free(pa);
        return NULL;
    }
    r->pa = pa;
    r->cb = cb;
    r->user = user;
    r->rate = rate;
    r->channels = channels;
    r->frames = 480;
    atomic_init(&r->stop, 0);
    if (pthread_create(&r->thread, NULL, rec_thread, r) != 0) {
        pa_simple_free(pa);
        free(r);
        return NULL;
    }
    return r;
}

void camerino_pulse_record_stop(CamerinoPulseRec *r)
{
    if (!r)
        return;
    atomic_store(&r->stop, 1);
    pthread_join(r->thread, NULL);
    if (r->pa)
        pa_simple_free(r->pa);
    free(r);
}

struct CamerinoPulsePlay {
    pa_simple *pa;
    pthread_t thread;
    atomic_int stop;
    int rate;
    int channels;
    int frames;
    pthread_mutex_t lock;
    float *ring;
    int capacity; // in frames
    int read_pos;
    int write_pos;
    int count;
};

static void *play_thread(void *arg)
{
    CamerinoPulsePlay *p = arg;
    const int chunk = 480;
    float *out = malloc((size_t)chunk * (size_t)p->channels * sizeof(float));
    float *mix = calloc((size_t)chunk * (size_t)p->channels, sizeof(float));
    if (!out || !mix) {
        free(out);
        free(mix);
        return NULL;
    }
    while (!atomic_load(&p->stop)) {
        pthread_mutex_lock(&p->lock);
        int avail = p->count;
        int take = avail > chunk ? chunk : avail;
        for (int i = 0; i < take; i++) {
            int src = (p->read_pos + i) % p->capacity;
            for (int c = 0; c < p->channels; c++)
                out[i * p->channels + c] = p->ring[src * p->channels + c];
        }
        p->read_pos = (p->read_pos + take) % p->capacity;
        p->count -= take;
        pthread_mutex_unlock(&p->lock);
        for (int i = take * p->channels; i < chunk * p->channels; i++)
            out[i] = 0.0f;
        int err = 0;
        if (pa_simple_write(p->pa, out, (size_t)chunk * p->channels * sizeof(float), &err) < 0) {
            fprintf(stderr, "camerino: pulse write error: %s\n", pa_strerror(err));
            usleep(50000);
        }
    }
    free(out);
    free(mix);
    return NULL;
}

CamerinoPulsePlay *camerino_pulse_play_start(const char *sink, int rate, int channels)
{
    pa_sample_spec ss = {
        .format = PA_SAMPLE_FLOAT32LE,
        .rate = (uint32_t)rate,
        .channels = (uint8_t)channels,
    };
    pa_buffer_attr attr;
    memset(&attr, 0, sizeof(attr));
    attr.maxlength = (uint32_t)-1;
    attr.tlength = (uint32_t)(rate * channels * (int)sizeof(float) * 40 / 1000);
    attr.prebuf = (uint32_t)(rate * channels * (int)sizeof(float) * 10 / 1000);
    attr.minreq = (uint32_t)(480 * channels * (int)sizeof(float));
    int err = 0;
    pa_simple *pa = pa_simple_new(NULL, "Camerino", PA_STREAM_PLAYBACK, sink, "monitor", &ss, NULL, &attr, &err);
    if (!pa) {
        fprintf(stderr, "camerino: pa_simple_new(playback, %s) failed: %s\n", sink ? sink : "(default)", pa_strerror(err));
        return NULL;
    }
    CamerinoPulsePlay *p = calloc(1, sizeof(*p));
    if (!p) {
        pa_simple_free(pa);
        return NULL;
    }
    p->pa = pa;
    p->rate = rate;
    p->channels = channels;
    p->capacity = rate; // 1 second
    p->ring = calloc((size_t)p->capacity * (size_t)channels, sizeof(float));
    if (!p->ring) {
        pa_simple_free(pa);
        free(p);
        return NULL;
    }
    pthread_mutex_init(&p->lock, NULL);
    atomic_init(&p->stop, 0);
    if (pthread_create(&p->thread, NULL, play_thread, p) != 0) {
        pthread_mutex_destroy(&p->lock);
        free(p->ring);
        pa_simple_free(pa);
        free(p);
        return NULL;
    }
    return p;
}

void camerino_pulse_play_write(CamerinoPulsePlay *p, const float *samples, int frames)
{
    if (!p || !samples || frames <= 0)
        return;
    pthread_mutex_lock(&p->lock);
    if (frames > p->capacity)
        frames = p->capacity;
    // Drop oldest frames if overflowing.
    if (p->count + frames > p->capacity) {
        int drop = p->count + frames - p->capacity;
        p->read_pos = (p->read_pos + drop) % p->capacity;
        p->count -= drop;
    }
    for (int i = 0; i < frames; i++) {
        int dst = (p->write_pos + i) % p->capacity;
        for (int c = 0; c < p->channels; c++)
            p->ring[dst * p->channels + c] = samples[i * p->channels + c];
    }
    p->write_pos = (p->write_pos + frames) % p->capacity;
    p->count += frames;
    pthread_mutex_unlock(&p->lock);
}

void camerino_pulse_play_stop(CamerinoPulsePlay *p)
{
    if (!p)
        return;
    atomic_store(&p->stop, 1);
    pthread_join(p->thread, NULL);
    if (p->pa)
        pa_simple_free(p->pa);
    pthread_mutex_destroy(&p->lock);
    free(p->ring);
    free(p);
}
