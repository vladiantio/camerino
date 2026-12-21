#ifndef CAMERINO_WPE_PLATFORM_H
#define CAMERINO_WPE_PLATFORM_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct CamerinoWeb CamerinoWeb;
typedef void (*CamerinoWebFrameCb)(void *user, CamerinoWeb *web, int width, int height,
                                   void *egl_image, const uint8_t *shm_pixels, int stride);
typedef void (*CamerinoGlPrepareCb)(void *user);

int camerino_web_init(void *egl_display, const char *drm_card, const char *drm_render,
                      CamerinoGlPrepareCb prepare_cb, void *prepare_user);
CamerinoWeb *camerino_web_new(const char *url, int width, int height, int transparent,
                              const char *css, const char *js, int muted,
                              CamerinoWebFrameCb cb, void *user);
void camerino_web_set_muted(CamerinoWeb *web, int muted);
void camerino_web_reload(CamerinoWeb *web);
void camerino_web_destroy(CamerinoWeb *web);

#ifdef __cplusplus
}
#endif

#endif
