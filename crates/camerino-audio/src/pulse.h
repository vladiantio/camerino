#ifndef CAMERINO_PULSE_H
#define CAMERINO_PULSE_H

#ifdef __cplusplus
extern "C" {
#endif

typedef struct CamerinoPulseRec CamerinoPulseRec;
typedef struct CamerinoPulsePlay CamerinoPulsePlay;
typedef void (*CamerinoPcmCb)(void *user, const float *samples, int frames);

CamerinoPulseRec *camerino_pulse_record_start(const char *source, int rate, int channels,
                                              CamerinoPcmCb cb, void *user);
void camerino_pulse_record_stop(CamerinoPulseRec *rec);

CamerinoPulsePlay *camerino_pulse_play_start(const char *sink, int rate, int channels);
void camerino_pulse_play_write(CamerinoPulsePlay *play, const float *samples, int frames);
void camerino_pulse_play_stop(CamerinoPulsePlay *play);

#ifdef __cplusplus
}
#endif

#endif
