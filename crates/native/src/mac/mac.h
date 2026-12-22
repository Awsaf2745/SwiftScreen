/* The flat interface between SwiftScreen's Rust code and macOS. Everything is
 * for the main thread, unless it says otherwise. */
#pragma once
#include "../paint.h"

/* ---- app.m: events, the app's window and its menu bar icon ---- */
enum {
    SM_QUIT = 1, /* the user, or the system before it shuts down, wants us to quit */
    SM_SHOW,     /* the app was opened again, or "Open" chosen in its menu */
    SM_CLOSED,   /* the window was closed; the app's own is only hidden */
    SM_FRONT,    /* the window has the keyboard now */
    SM_BLUR,     /* and now it has not */
    SM_LAYOUT,   /* its size, resolution or visibility changed */
    SM_MOVE,     /* x, y: in points for the app's window, in pixels for the viewer */
    SM_LEAVE,
    SM_BUTTON,   /* code: 0 left, 1 right, 2 middle, 3 back, 4 forward */
    SM_WHEEL,    /* x, y: 120 is one notch; up and right are positive */
    SM_KEY,      /* code: the Mac's key code; flags; text */
    SM_PASTE,
};
typedef struct {
    int32_t kind, code, down;
    uint32_t flags;
    double x, y;
    char text[16];
} sm_event;

/* Once, before anything else. */
void sm_start(const char *name, int client);
/* Waits up to `ms` (forever if negative) for an event: 1 if there was one, 0
 * once the time is over or someone rang. */
int sm_next(sm_event *out, int ms);
/* Ends the wait. For any thread. */
void sm_ring(void);

void sm_window_open(int w, int h);
void sm_window_show(int on);
double sm_window_scale(void);
void sm_window_paint(ss_paint *p);
void sm_window_hand(int on);
void sm_window_close(void);
void sm_notice(const char *text);

/* ---- sys.m ---- */
void sm_computer_name(char *out, size_t n);
void sm_clipboard(char *out, size_t n);
void sm_open(const char *file_or_url);
void sm_alert(const char *title, const char *text);
/* Turns the display on, and keeps it on until the result is given back. For any
 * thread. */
void *sm_awake(void);
void sm_awake_end(void *a);
/* What the user has to allow: 0 recording the screen, 1 controlling the Mac. */
int sm_allowed(int what);
void sm_ask(int what);

/* ---- viewer.m ---- */
/* The screen that the viewer would use: its size in pixels, 0 if there is none. */
void sm_screen_mode(int *w, int *h, int *hz);
int sm_display_on(void);
/* Opens the viewer and returns the layer to draw on. */
void *sm_view_open(const char *title, int windowed);
void sm_view_close(void);
/* In pixels; 0 while nothing of it can be seen. */
void sm_view_size(int *w, int *h, double *scale);
void sm_view_front(void);
void sm_view_toggle(void);
void sm_view_hide_cursor(int hide);

/* Drawing with Metal, all on one thread of its own. Without a layer it draws a
 * picture of the given size that `sm_gpu_read` can look at. */
typedef struct sm_gpu sm_gpu;
typedef struct __CVBuffer sm_frame;
sm_gpu *sm_gpu_open(void *layer, int w, int h, char *err, size_t errlen);
const char *sm_gpu_about(sm_gpu *g);
/* Until the display has moved on since the last call. */
void sm_gpu_wait(sm_gpu *g, int hz);
void sm_gpu_rest(sm_gpu *g);
/* 0 if there is nowhere to draw at the moment. */
int sm_gpu_begin(sm_gpu *g, int w, int h, uint32_t rgb);
int sm_gpu_picture(sm_gpu *g, sm_frame *f, int x, int y, int w, int h);
/* Small premultiplied BGRA images: the cursor and lines of text. */
void sm_gpu_image(sm_gpu *g, int slot, int w, int h, const uint8_t *bgra);
void sm_gpu_draw(sm_gpu *g, int slot, float x, float y, float w, float h);
int sm_gpu_present(sm_gpu *g);
void sm_gpu_read(sm_gpu *g, int x, int y, uint8_t *rgba);
void sm_gpu_close(sm_gpu *g);

/* ---- video.m, for any thread ---- */
void sm_frame_size(sm_frame *f, int *w, int *h);
int sm_frame_nv12(sm_frame *f, uint8_t *out, size_t len);
sm_frame *sm_frame_make(const uint8_t *nv12, int w, int h);
void sm_frame_free(sm_frame *f);

/* `sets` are the stream's parameter sets. Frames come with each part's length
 * in front of it instead of a start code. */
typedef struct sm_dec sm_dec;
sm_dec *sm_dec_open(const uint8_t *const *sets, const size_t *sizes, size_t count, int hardware, char *err, size_t errlen);
int sm_dec_hardware(sm_dec *d);
/* The picture goes to `out`, which stays NULL if there is none yet. */
int sm_dec_decode(sm_dec *d, const uint8_t *data, size_t len, sm_frame **out);
void sm_dec_close(sm_dec *d);

/* Called from a thread of the system's, with no data for a skipped frame. */
typedef void (*sm_packet_cb)(void *user, const uint8_t *data, size_t len, int key, uint64_t pts);
typedef struct sm_enc sm_enc;
/* kind: 0 made for low delay, 1 any, 2 on the CPU */
sm_enc *sm_enc_open(int kind, int w, int h, int hz, int bitrate, sm_packet_cb cb, void *user, char *err, size_t errlen);
int sm_enc_encode(sm_enc *e, sm_frame *f, uint64_t pts, int key);
int sm_enc_bitrate(sm_enc *e, int bitrate);
/* Until everything put in has come out. */
void sm_enc_flush(sm_enc *e);
void sm_enc_close(sm_enc *e);

/* ---- screen.m, for any thread ---- */
typedef struct {
    uint32_t id;
    int32_t px, py; /* in pixels, 0 if this process can't tell */
    int32_t primary, ours;
    double x, y, w, h; /* on the desktop, in points */
    double hz;         /* 0 if it doesn't say */
} sm_screen;
int sm_screens(sm_screen *out, int max);

/* Adds a display that isn't there, until this process ends, and returns its id
 * or 0. Only for a process that does nothing else. */
uint32_t sm_add_screen(int w, int h, int hz, char *err, size_t errlen);

typedef struct sm_cap sm_cap;
sm_cap *sm_cap_open(uint32_t display, int w, int h, int hz, char *err, size_t errlen);
/* 1 and the newest picture if there is a new one, 0 if nothing changed for that
 * long, 2 if the user has stopped it in the menu bar, -1 and the reason if it
 * ended otherwise. */
int sm_cap_next(sm_cap *c, int ms, sm_frame **out, uint64_t *at_us, char *err, size_t errlen);
void sm_cap_close(sm_cap *c);

void sm_pointer(double *x, double *y);
/* The cursor, if it looks different since the last call. Straight alpha BGRA
 * with `scale` pixels to a point; give it back to ss_image_free. */
int sm_cursor(sm_cap *c, double scale, int *w, int *h, int *hot_x, int *hot_y, uint8_t **bgra);

/* ---- input.m, for any thread ---- */
enum { SM_MOVED, SM_PRESSED, SM_RELEASED, SM_DRAGGED };
void sm_mouse(int what, int button, double x, double y, double dx, double dy, int clicks, uint64_t flags);
void sm_wheel(int up, int right, uint64_t flags);
void sm_key(int code, int down, int again, uint64_t flags);
void sm_media(int key, int down);
int sm_caps(void);
void sm_caps_set(int on);
double sm_double_click(void);

/* ---- shared by the .m files ---- */
#ifdef __OBJC__
#import <AppKit/AppKit.h>
void sm_push(sm_event e);
void sm_push_key(NSEvent *e, int down);
/* The code that stands for this place on the usual American keyboard. */
int sm_key_place(int code, int64_t keyboard);
/* The window of the app itself, if it is open. */
NSWindow *sm_app_window(void);
/* Takes the events that mustn't go the usual way while the viewer is open. */
bool sm_view_takes(NSEvent *e);
void sm_view_app_active(bool on);
CGImageRef sm_paint_image(ss_paint *p) CF_RETURNS_RETAINED;
void sm_say(char *err, size_t errlen, NSString *why, long code);
#endif
