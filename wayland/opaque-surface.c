/* The native fullscreen window composites the RGBA optical layers onto an opaque final image. */
#include <SDL2/SDL.h>
#define SDL_VIDEO_DRIVER_WAYLAND 1
#include <SDL2/SDL_syswm.h>
#include <EGL/egl.h>
#include <wayland-client.h>
#include <stdint.h>
#include <string.h>

struct globals { struct wl_compositor *compositor; };
static void global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version) {
    struct globals *g = data;
    if (!g->compositor && !strcmp(interface, "wl_compositor"))
        g->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 1);
}
static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {}
static const struct wl_registry_listener globals_listener = {global, global_remove};

int c6h_window_opaque(SDL_Window *window, int32_t *info) {
    SDL_SysWMinfo wm = {0};
    SDL_GetVersion(&wm.version);
    SDL_GetWindowSize(window, &info[0], &info[1]);
    SDL_GL_GetDrawableSize(window, &info[2], &info[3]);
    EGLDisplay display = eglGetCurrentDisplay();
    EGLSurface surface = eglGetCurrentSurface(EGL_DRAW);
    EGLint config_id, found;
    if (eglQuerySurface(display, surface, EGL_CONFIG_ID, &config_id) == EGL_TRUE) {
        const EGLint wanted[] = {EGL_CONFIG_ID, config_id, EGL_NONE};
        EGLConfig config = 0;
        if (eglChooseConfig(display, wanted, &config, 1, &found) == EGL_TRUE && found == 1) {
            EGLint attrs[] = {EGL_RED_SIZE, EGL_GREEN_SIZE, EGL_BLUE_SIZE, EGL_ALPHA_SIZE,
                            EGL_NATIVE_VISUAL_ID, EGL_BUFFER_SIZE, EGL_CONFIG_ID};
            for (unsigned i=0; i<sizeof(attrs)/sizeof(attrs[0]); ++i)
                eglGetConfigAttrib(display, config, attrs[i], &info[4+i]);
        }
    }
    SDL_GL_GetAttribute(SDL_GL_ALPHA_SIZE, &info[11]);
    /* The diagnostics below the region call also work if this output has a different logical size. */
    if (!SDL_GetWindowWMInfo(window, &wm) || wm.subsystem != SDL_SYSWM_WAYLAND ||
        !wm.info.wl.display || !wm.info.wl.surface) return -1;
    if (info[0] != 1920 || info[1] != 1080) return -2;

    struct wl_event_queue *queue = wl_display_create_queue(wm.info.wl.display);
    if (!queue) return -3;
    struct wl_display *wrapper = wl_proxy_create_wrapper(wm.info.wl.display);
    if (!wrapper) { wl_event_queue_destroy(queue); return -4; }
    wl_proxy_set_queue((struct wl_proxy *)wrapper, queue);
    struct wl_registry *registry = wl_display_get_registry(wrapper);
    wl_proxy_wrapper_destroy(wrapper);
    struct globals g = {0};
    int result = -5;
    if (registry && wl_registry_add_listener(registry, &globals_listener, &g) == 0 &&
        wl_display_roundtrip_queue(wm.info.wl.display, queue) >= 0 && g.compositor) {
        struct wl_region *region = wl_compositor_create_region(g.compositor);
        if (region) {
            wl_region_add(region, 0, 0, info[0], info[1]);
            wl_surface_set_opaque_region(wm.info.wl.surface, region);
            wl_region_destroy(region);
            info[12] = (int32_t)wl_proxy_get_id((struct wl_proxy *)wm.info.wl.surface);
            result = 0;
        }
    }
    if (g.compositor) wl_compositor_destroy(g.compositor);
    if (registry) wl_registry_destroy(registry);
    wl_event_queue_destroy(queue);
    return result;
}
