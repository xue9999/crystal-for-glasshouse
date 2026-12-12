/* Each callback belongs to one wl_surface commit, and gates its successor. */
#define _GNU_SOURCE
#include <SDL2/SDL.h>
#define SDL_VIDEO_DRIVER_WAYLAND 1
#include <SDL2/SDL_syswm.h>
#include <wayland-client.h>
#include <stdint.h>
#include <inttypes.h>
#include <stdio.h>
#include <time.h>
#include <stdlib.h>

struct frame_clock {
    int fd;
    struct wl_display *display;
    struct wl_surface *surface_wrapper;
    struct wl_event_queue *queue;
    struct wl_callback *pending;
    uint64_t frame;
    uint64_t requested_ns;
    int failed;
};

static uint64_t monotonic_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

static void done(void *data, struct wl_callback *callback, uint32_t callback_ms) {
    struct frame_clock *clock = data;
    /* The trace stops after 16,384 frames while callback pacing stays live. */
    if (clock->frame == UINT64_MAX || clock->frame < 16384)
        dprintf(clock->fd, "{\"event\":\"callback_done\",\"frame\":%" PRIu64
            ",\"compositor_ms\":%u,\"dispatch_ns\":%" PRIu64 "}\n",
            clock->frame, callback_ms, monotonic_ns());
    wl_callback_destroy(callback);
    clock->pending = NULL;
}
static const struct wl_callback_listener listener = {done};
void c6h_callback_close(struct frame_clock *clock) {
    if (!clock) return;
    if (clock->pending) wl_callback_destroy(clock->pending);
    if (clock->surface_wrapper) wl_proxy_wrapper_destroy(clock->surface_wrapper);
    if (clock->queue) wl_event_queue_destroy(clock->queue);
    free(clock);
}
struct frame_clock *c6h_callback_open(SDL_Window *window, int fd) {
    SDL_SysWMinfo info = {0};
    SDL_GetVersion(&info.version);
    if (!SDL_GetWindowWMInfo(window, &info) || info.subsystem != SDL_SYSWM_WAYLAND ||
        !info.info.wl.display || !info.info.wl.surface) return NULL;
    struct frame_clock *clock = calloc(1, sizeof(*clock));
    if (!clock) return NULL;
    clock->fd = fd;
    clock->display = info.info.wl.display;
    clock->queue = wl_display_create_queue(clock->display);
    clock->surface_wrapper = wl_proxy_create_wrapper(info.info.wl.surface);
    if (!clock->queue || !clock->surface_wrapper) {
        c6h_callback_close(clock);
        return NULL;
    }
    wl_proxy_set_queue((struct wl_proxy *)clock->surface_wrapper, clock->queue);
    dprintf(fd, "{\"event\":\"callback_ready\",\"surface_id\":%u}\n",
            wl_proxy_get_id((struct wl_proxy *)info.info.wl.surface));
    return clock;
}
void c6h_callback_request(struct frame_clock *clock, uint64_t frame) {
    if (clock->failed) return;
    clock->frame = frame;
    if (clock->pending || !(clock->pending = wl_surface_frame(clock->surface_wrapper)) ||
        wl_callback_add_listener(clock->pending, &listener, clock) < 0) {
        clock->failed = 1;
        dprintf(clock->fd, "{\"event\":\"callback_request_failed\",\"frame\":%" PRIu64 "}\n", frame);
    }
    clock->requested_ns = monotonic_ns();
}
/* 1 = ready, 0 = wait for compositor, -1 = timed fallback. */
int c6h_callback_poll(struct frame_clock *clock) {
    if (clock->failed) return -1;
    if (wl_display_dispatch_queue_pending(clock->display, clock->queue) < 0 ||
        (clock->pending && monotonic_ns() - clock->requested_ns > UINT64_C(150000000))) {
        clock->failed = 1;
        dprintf(clock->fd, "{\"event\":\"callback_unavailable\",\"frame\":%" PRIu64 "}\n", clock->frame);
        return -1;
    }
    return clock->pending == NULL;
}
