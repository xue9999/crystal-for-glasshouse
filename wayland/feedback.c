/* Capture presentation feedback for an SDL2/Wayland surface's next commit. */
#define _GNU_SOURCE
#include <SDL2/SDL.h>
#define SDL_VIDEO_DRIVER_WAYLAND 1
#include <SDL2/SDL_syswm.h>
#include "presentation.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

struct audit;
struct sample {
    struct audit *owner;
    struct wp_presentation_feedback *object;
    uint64_t frame;
};
struct audit {
    int fd;
    struct wl_display *display;
    struct wl_surface *surface;
    struct wl_event_queue *queue;
    struct wl_registry *registry;
    struct wp_presentation *presentation;
    struct sample pending[64];
};
static void clock_id(void *data, struct wp_presentation *p, uint32_t clock_id) {
    struct audit *a = data;
    dprintf(a->fd, "{\"event\":\"presentation_clock\",\"clock_id\":%u}\n", clock_id);
}
static const struct wp_presentation_listener clock_listener = {clock_id};
static void global(void *data, struct wl_registry *r, uint32_t name, const char *interface, uint32_t version) {
    struct audit *a = data;
    if (strcmp(interface, "wp_presentation") == 0 && !a->presentation) {
        a->presentation = wl_registry_bind(r, name, &wp_presentation_interface, 1);
        if (a->presentation) wp_presentation_add_listener(a->presentation, &clock_listener, a);
    }
}
static void global_remove(void *data, struct wl_registry *r, uint32_t name) {}
static const struct wl_registry_listener registry_listener = {global, global_remove};

static void sync_output(void *data, struct wp_presentation_feedback *f, struct wl_output *o) {}
static void presented(void *data, struct wp_presentation_feedback *f, uint32_t hi, uint32_t lo,
                      uint32_t ns, uint32_t refresh, uint32_t seq_hi, uint32_t seq_lo, uint32_t flags) {
    struct sample *s = data;
    uint64_t sec = ((uint64_t)hi << 32) | lo;
    uint64_t seq = ((uint64_t)seq_hi << 32) | seq_lo;
    uint64_t when = sec * UINT64_C(1000000000) + ns;
    dprintf(s->owner->fd, "{\"event\":\"presentation\",\"frame\":%" PRIu64
            ",\"presented_ns\":%" PRIu64 ",\"sequence\":%" PRIu64
            ",\"refresh_ns\":%u,\"flags\":%u}\n", s->frame, when, seq, refresh, flags);
    wp_presentation_feedback_destroy(f);
    s->object = NULL;
}
static void discarded(void *data, struct wp_presentation_feedback *f) {
    struct sample *s = data;
    dprintf(s->owner->fd, "{\"event\":\"presentation_discarded\",\"frame\":%" PRIu64 "}\n", s->frame);
    wp_presentation_feedback_destroy(f);
    s->object = NULL;
}
static const struct wp_presentation_feedback_listener listener = {sync_output, presented, discarded};

void c6h_feedback_close(struct audit *a) {
    if (!a) return;
    for (unsigned i = 0; i < 64; ++i) {
        if (a->pending[i].object) wp_presentation_feedback_destroy(a->pending[i].object);
    }
    if (a->presentation) wp_presentation_destroy(a->presentation);
    if (a->registry) wl_registry_destroy(a->registry);
    if (a->queue) wl_event_queue_destroy(a->queue);
    free(a);
}
struct audit *c6h_feedback_open(SDL_Window *window, int fd) {
    SDL_SysWMinfo info = {0};
    SDL_GetVersion(&info.version);
    if (!SDL_GetWindowWMInfo(window, &info) || info.subsystem != SDL_SYSWM_WAYLAND ||
        !info.info.wl.display || !info.info.wl.surface) {
        dprintf(fd, "{\"event\":\"presentation_unavailable\",\"stage\":\"wm_info\",\"subsystem\":%d}\n", info.subsystem);
        return NULL;
    }
    struct audit *a = calloc(1, sizeof(*a));
    if (!a) return NULL;
    a->fd = fd;
    a->display = info.info.wl.display;
    a->surface = info.info.wl.surface;
    a->queue = wl_display_create_queue(a->display);
    if (!a->queue) goto fail;
    struct wl_display *wrapper = wl_proxy_create_wrapper(a->display);
    if (!wrapper) goto fail;
    wl_proxy_set_queue((struct wl_proxy *)wrapper, a->queue);
    a->registry = wl_display_get_registry(wrapper);
    wl_proxy_wrapper_destroy(wrapper);
    if (!a->registry || wl_registry_add_listener(a->registry, &registry_listener, a) < 0 ||
        wl_display_roundtrip_queue(a->display, a->queue) < 0 || !a->presentation ||
        wl_display_roundtrip_queue(a->display, a->queue) < 0) goto fail;
    dprintf(fd, "{\"event\":\"presentation_ready\",\"surface_id\":%u}\n", wl_proxy_get_id((struct wl_proxy *)a->surface));
    return a;
fail:
    dprintf(fd, "{\"event\":\"presentation_unavailable\",\"stage\":\"registry\"}\n");
    c6h_feedback_close(a);
    return NULL;
}
void c6h_feedback_poll(struct audit *a) {
    /* SDL and EGL read from the shared display. Only dispatch our own proxies. */
    wl_display_dispatch_queue_pending(a->display, a->queue);
}
void c6h_feedback_request(struct audit *a, uint64_t frame) {
    for (unsigned i = 0; i < 64; ++i) {
        struct sample *s = &a->pending[i];
        if (s->object) continue;
        s->owner = a;
        s->frame = frame;
        s->object = wp_presentation_feedback(a->presentation, a->surface);
        if (s->object) {
            if (wp_presentation_feedback_add_listener(s->object, &listener, s) == 0) return;
            wp_presentation_feedback_destroy(s->object);
            s->object = NULL;
        }
        break;
    }
    dprintf(a->fd, "{\"event\":\"presentation_request_failed\",\"frame\":%" PRIu64 "}\n", frame);
}
