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
typedef void (*CamerinoWebCursorCb)(void *user, const char *name, const uint8_t *bytes,
                                    int width, int height, int stride, int hotspot_x,
                                    int hotspot_y);
typedef void (*CamerinoWebScriptDialogCb)(void *user, int id, int type, const char *message,
                                          const char *default_text);
typedef void (*CamerinoWebAuthCb)(void *user, int id, const char *host, int port,
                                  const char *realm, int is_proxy, int retry);
typedef void (*CamerinoWebFileChooserCb)(void *user, int id, int select_multiple);
/* state: 0 = load started, 1 = load finished, 2 = load failed */
typedef void (*CamerinoWebLoadStateCb)(void *user, int state);

typedef struct {
    CamerinoWebFrameCb frame;
    CamerinoWebCursorCb cursor;
    CamerinoWebScriptDialogCb script_dialog;
    CamerinoWebAuthCb auth;
    CamerinoWebFileChooserCb file_chooser;
    CamerinoWebLoadStateCb load_state;
    void *user;
} CamerinoWebCallbacks;

int camerino_web_init(void *egl_display, const char *drm_card, const char *drm_render,
                      CamerinoGlPrepareCb prepare_cb, void *prepare_user,
                      const char *data_dir, const char *cache_dir);
CamerinoWeb *camerino_web_new(const char *url, int width, int height, int transparent,
                              const char *css, const char *js, int muted,
                              const CamerinoWebCallbacks *callbacks);
void camerino_web_set_muted(CamerinoWeb *web, int muted);
void camerino_web_set_visible(CamerinoWeb *web, int visible);
void camerino_web_reload(CamerinoWeb *web);
void camerino_web_load_uri(CamerinoWeb *web, const char *uri);
void camerino_web_load_html(CamerinoWeb *web, const char *content, const char *base_uri);
void camerino_web_go_back(CamerinoWeb *web);
void camerino_web_go_forward(CamerinoWeb *web);
void camerino_web_set_focus(CamerinoWeb *web, int focused);
void camerino_web_destroy(CamerinoWeb *web);

/* Pointer event kind: 0 = move, 1 = enter, 2 = leave. Modifiers use WPEModifiers bits. */
void camerino_web_pointer_move(CamerinoWeb *web, int kind, double x, double y,
                               double delta_x, double delta_y, unsigned int modifiers);
void camerino_web_pointer_button(CamerinoWeb *web, int pressed, unsigned int button,
                                 double x, double y, unsigned int modifiers,
                                 unsigned int press_count);
void camerino_web_scroll(CamerinoWeb *web, double x, double y, double delta_x,
                         double delta_y, int precise, unsigned int modifiers);
void camerino_web_key(CamerinoWeb *web, int pressed, unsigned int keycode,
                      unsigned int keyval, unsigned int modifiers);
void camerino_web_insert_text(CamerinoWeb *web, const char *text);

void camerino_web_script_dialog_response(CamerinoWeb *web, int id, int confirmed,
                                         const char *text);
void camerino_web_auth_response(CamerinoWeb *web, int id, int use_credentials,
                                const char *username, const char *password);
void camerino_web_file_chooser_response(CamerinoWeb *web, int id, const char **files,
                                        int n_files);

void camerino_web_clear_data(void);
int camerino_web_poll_data_cleared(void);
void camerino_web_set_clipboard_text(const char *text);
char *camerino_web_take_clipboard_write(void);
void camerino_web_free_string(char *str);

#ifdef __cplusplus
}
#endif

#endif
