#define _GNU_SOURCE
#include <dlfcn.h>
#include <onnxruntime_c_api.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static __thread char g_error[1024] = "";

static void set_error(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(g_error, sizeof(g_error), fmt, ap);
    va_end(ap);
}

const char *camerino_vision_last_error(void)
{
    return g_error;
}

typedef struct CamerinoVisionSession CamerinoVisionSession;

struct CamerinoVisionSession {
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtSession *session;
    OrtMemoryInfo *memory_info;
    OrtAllocator *allocator;
    char *input_name;
    char *output_name;
    int input_width;
    int input_height;
};

typedef const OrtApiBase *(*OrtGetApiBaseFn)(void);

static int check_status(const OrtApi *api, OrtStatus *status, const char *what,
                        char *errbuf, size_t errlen)
{
    if (!status)
        return 0;
    const char *msg = api->GetErrorMessage(status);
    char buf[768];
    snprintf(buf, sizeof(buf), "%s: %s", what, (msg && *msg) ? msg : "unknown error");
    set_error("%s", buf);
    if (errbuf && errlen > 0)
        snprintf(errbuf, errlen, "%s", buf);
    api->ReleaseStatus(status);
    return -1;
}

static void *load_ort_library(void)
{
    const char *override = getenv("CAMERINO_ORT_LIB");
    const char *candidates[4];
    int n = 0;
    if (override && *override) {
        void *h = dlopen(override, RTLD_NOW | RTLD_LOCAL);
        if (h)
            return h;
        set_error("failed to load ONNX Runtime from '%s': %s", override, dlerror());
        return NULL;
    }
    candidates[n++] = "libonnxruntime.so.1";
    candidates[n++] = "libonnxruntime.so";
    candidates[n++] = "/usr/lib/libonnxruntime.so";
    const char *last = NULL;
    for (int i = 0; i < n; i++) {
        void *h = dlopen(candidates[i], RTLD_NOW | RTLD_LOCAL);
        if (h)
            return h;
        last = dlerror();
    }
    set_error("failed to load ONNX Runtime (libonnxruntime.so): %s",
              last && *last ? last : "library not found");
    return NULL;
}

static void destroy_partial(struct CamerinoVisionSession *s)
{
    if (!s)
        return;
    if (s->api) {
        if (s->memory_info)
            s->api->ReleaseMemoryInfo(s->memory_info);
        if (s->session)
            s->api->ReleaseSession(s->session);
        if (s->env)
            s->api->ReleaseEnv(s->env);
    }
    free(s->input_name);
    free(s->output_name);
    if (s->lib)
        dlclose(s->lib);
    free(s);
}

CamerinoVisionSession *camerino_vision_session_create(const uint8_t *model_data,
                                                      size_t model_len,
                                                      int input_width,
                                                      int input_height)
{
    g_error[0] = '\0';
    if (!model_data || model_len == 0) {
        set_error("empty model data");
        return NULL;
    }
    if (input_width <= 0 || input_height <= 0) {
        set_error("invalid model input dimensions (%dx%d)", input_width, input_height);
        return NULL;
    }
    struct CamerinoVisionSession *s = calloc(1, sizeof(*s));
    if (!s) {
        set_error("out of memory");
        return NULL;
    }
    s->input_width = input_width;
    s->input_height = input_height;
    s->lib = load_ort_library();
    if (!s->lib)
        goto fail;
    OrtGetApiBaseFn get_base = (OrtGetApiBaseFn)dlsym(s->lib, "OrtGetApiBase");
    if (!get_base) {
        set_error("OrtGetApiBase not found in ONNX Runtime library");
        goto fail;
    }
    const OrtApiBase *base = get_base();
    if (!base) {
        set_error("OrtGetApiBase returned null");
        goto fail;
    }
    s->api = base->GetApi(ORT_API_VERSION);
    if (!s->api) {
        const char *ver = base->GetVersionString ? base->GetVersionString() : "unknown";
        set_error("ONNX Runtime %s does not support API version %d", ver, ORT_API_VERSION);
        goto fail;
    }

    OrtStatus *st = s->api->CreateEnv(ORT_LOGGING_LEVEL_WARNING, "camerino-vision", &s->env);
    if (check_status(s->api, st, "CreateEnv", NULL, 0))
        goto fail;
    OrtSessionOptions *opts = NULL;
    st = s->api->CreateSessionOptions(&opts);
    if (check_status(s->api, st, "CreateSessionOptions", NULL, 0))
        goto fail;
    int failed = 0;
    st = s->api->SetIntraOpNumThreads(opts, 2);
    failed |= check_status(s->api, st, "SetIntraOpNumThreads", NULL, 0) != 0;
    st = s->api->SetInterOpNumThreads(opts, 1);
    failed |= check_status(s->api, st, "SetInterOpNumThreads", NULL, 0) != 0;
    st = s->api->AddSessionConfigEntry(opts, "session.intra_op.allow_spinning", "0");
    failed |= check_status(s->api, st, "AddSessionConfigEntry(allow_spinning)", NULL, 0) != 0;
    st = s->api->SetSessionGraphOptimizationLevel(opts, ORT_ENABLE_ALL);
    failed |= check_status(s->api, st, "SetSessionGraphOptimizationLevel", NULL, 0) != 0;
    if (failed) {
        s->api->ReleaseSessionOptions(opts);
        goto fail;
    }
    st = s->api->CreateSessionFromArray(s->env, model_data, model_len, opts, &s->session);
    s->api->ReleaseSessionOptions(opts);
    if (check_status(s->api, st, "CreateSessionFromArray", NULL, 0))
        goto fail;

    st = s->api->GetAllocatorWithDefaultOptions(&s->allocator);
    if (check_status(s->api, st, "GetAllocatorWithDefaultOptions", NULL, 0))
        goto fail;
    size_t input_count = 0, output_count = 0;
    st = s->api->SessionGetInputCount(s->session, &input_count);
    if (check_status(s->api, st, "SessionGetInputCount", NULL, 0))
        goto fail;
    st = s->api->SessionGetOutputCount(s->session, &output_count);
    if (check_status(s->api, st, "SessionGetOutputCount", NULL, 0))
        goto fail;
    if (input_count < 1 || output_count < 1) {
        set_error("unexpected model input/output count (%zu/%zu)", input_count, output_count);
        goto fail;
    }
    char *name = NULL;
    st = s->api->SessionGetInputName(s->session, 0, s->allocator, &name);
    if (check_status(s->api, st, "SessionGetInputName", NULL, 0))
        goto fail;
    s->input_name = strdup(name);
    s->allocator->Free(s->allocator, name);
    name = NULL;
    st = s->api->SessionGetOutputName(s->session, 0, s->allocator, &name);
    if (check_status(s->api, st, "SessionGetOutputName", NULL, 0))
        goto fail;
    s->output_name = strdup(name);
    s->allocator->Free(s->allocator, name);
    if (!s->input_name || !s->output_name) {
        set_error("out of memory");
        goto fail;
    }
    st = s->api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &s->memory_info);
    if (check_status(s->api, st, "CreateCpuMemoryInfo", NULL, 0))
        goto fail;
    return s;

fail:
    destroy_partial(s);
    return NULL;
}

int camerino_vision_session_run(CamerinoVisionSession *s, const float *input,
                                size_t input_len, float *output, size_t output_len,
                                char *errbuf, size_t errlen)
{
    g_error[0] = '\0';
    if (errbuf && errlen > 0)
        errbuf[0] = '\0';
    if (!s || !s->api || !s->session) {
        set_error("invalid vision session");
        if (errbuf && errlen > 0)
            snprintf(errbuf, errlen, "%s", g_error);
        return -1;
    }
    size_t pixels = (size_t)s->input_width * (size_t)s->input_height;
    if (!input || input_len != 3 * pixels || !output || output_len != pixels) {
        set_error("invalid buffer sizes (%zu/%zu)", input_len, output_len);
        if (errbuf && errlen > 0)
            snprintf(errbuf, errlen, "%s", g_error);
        return -1;
    }
    int64_t in_shape[4] = {1, 3, s->input_height, s->input_width};
    int64_t out_shape[4] = {1, 1, s->input_height, s->input_width};
    OrtValue *input_value = NULL;
    OrtValue *output_value = NULL;
    OrtStatus *st = s->api->CreateTensorWithDataAsOrtValue(
        s->memory_info, (void *)input, input_len * sizeof(float), in_shape, 4,
        ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &input_value);
    if (check_status(s->api, st, "CreateTensorWithDataAsOrtValue(input)", errbuf, errlen))
        return -1;
    st = s->api->CreateTensorWithDataAsOrtValue(
        s->memory_info, (void *)output, output_len * sizeof(float), out_shape, 4,
        ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &output_value);
    if (check_status(s->api, st, "CreateTensorWithDataAsOrtValue(output)", errbuf, errlen)) {
        s->api->ReleaseValue(input_value);
        return -1;
    }
    const char *input_names[1] = {s->input_name};
    const char *output_names[1] = {s->output_name};
    const OrtValue *inputs[1] = {input_value};
    OrtValue *outputs[1] = {output_value};
    st = s->api->Run(s->session, NULL, input_names, inputs, 1, output_names, 1, outputs);
    int rc = check_status(s->api, st, "Session::Run", errbuf, errlen);
    s->api->ReleaseValue(input_value);
    s->api->ReleaseValue(output_value);
    return rc ? -1 : 0;
}

void camerino_vision_session_destroy(CamerinoVisionSession *s)
{
    destroy_partial(s);
}
