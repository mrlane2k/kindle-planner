// fbshim.c: the small part of FBInk the planner uses, behind plain C types, so Rust never has to
// mirror FBInk's large FBInkConfig and FBInkState structs.
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

#include "fbink.h"

static FBInkConfig g_cfg;

typedef struct {
    uint32_t screen_width, screen_height, bpp, dpi;
    uint8_t rota;
    bool is_mtk, has_color_panel;
    char device_name[32];
} PlannerFbState;

int planner_fb_open(void) { return fbink_open(); }
int planner_fb_close(int fd) { return fbink_close(fd); }

int planner_fb_init(int fd, PlannerFbState *out) {
    memset(&g_cfg, 0, sizeof g_cfg);
    g_cfg.is_quiet = true;
    int rc = fbink_init(fd, &g_cfg);
    if (rc < 0) return rc;
    FBInkState st;
    memset(&st, 0, sizeof st);
    fbink_get_state(&g_cfg, &st);
    memset(out, 0, sizeof *out);
    out->screen_width = st.screen_width;
    out->screen_height = st.screen_height;
    out->bpp = st.bpp;
    out->dpi = st.screen_dpi;
    out->rota = st.current_rota;
    out->is_mtk = st.is_mtk;
    out->has_color_panel = st.has_color_panel;
    strncpy(out->device_name, st.device_name, sizeof out->device_name - 1);
    // Keep the waveform we ask for on large partial refreshes (as KOReader does on the Scribe).
    if (st.is_mtk) fbink_mtk_toggle_auto_reagl(fd, false);
    return 0;
}

// The refresh kinds, in src/platform.rs's Refresh order.
enum { PL_INK = 0, PL_UI = 1, PL_COLOR = 2, PL_FULL = 3 };

// Copies w*h RGB pixels to the screen at (x, y) and refreshes exactly that area.
// FBInk maps the coordinates through the framebuffer's rotation and pixel format.
int planner_fb_blit(int fd, const unsigned char *rgb, int w, int h, int x, int y, int kind, bool color_panel) {
    FBInkConfig c = g_cfg;
    c.ignore_alpha = true;
    c.is_flashing = kind == PL_FULL;
    switch (kind) {
    case PL_INK: c.wfm_mode = WFM_DU; break;
    case PL_UI: c.wfm_mode = WFM_GL16; break;
    case PL_COLOR: c.wfm_mode = color_panel ? WFM_GLRC16 : WFM_GL16; break;
    default: c.wfm_mode = color_panel ? WFM_GCC16 : WFM_GC16; break;
    }
    return fbink_print_raw_data(fd, rgb, w, h, (size_t)w * (size_t)h * 3U, (short)x, (short)y, &c);
}

// Waits until the driver has shown the last refresh (colour panels read the framebuffer late).
int planner_fb_wait(int fd) { return fbink_wait_for_complete(fd, fbink_get_last_marker()); }

// The driver's low-latency path for handwriting (MediaTek Kindles). While it is on, every update
// must be DU, and none may overlap in time with a standard update: src/kindle.rs keeps that rule.
int planner_fb_pen_mode(int fd, bool on) { return fbink_mtk_toggle_pen_mode(fd, on); }

uint32_t planner_fb_marker(void) { return fbink_get_last_marker(); }

int planner_fb_wait_marker(int fd, uint32_t marker) { return fbink_wait_for_complete(fd, marker); }
