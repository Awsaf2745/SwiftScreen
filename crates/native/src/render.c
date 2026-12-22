/* Draws decoded pictures, the cursor and text with OpenGL ES. Pictures decoded
 * by VA-API are drawn straight from the GPU's memory where the driver allows. */
#include "native.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <X11/Xlib.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define SLOTS 4

struct ss_gl {
    Display *x;
    EGLDisplay d;
    EGLContext c;
    EGLSurface s;
    int win_w, win_h;
    GLuint prog_nv12, prog_i420, prog_rgba, vao;
    GLint rect_nv12, rect_i420, rect_rgba;
    GLuint tex[3];
    int tex_w[3], tex_h[3];
    int planes; /* what tex holds: 2 NV12, 3 I420, 0 nothing */
    GLuint ext[2];
    int ext_live;
    EGLImageKHR img[2];
    const AVFrame *last;
    int64_t last_pts;
    int no_import;
    const char *path;
    GLuint slot[SLOTS];
    PFNEGLCREATEIMAGEKHRPROC create_image;
    PFNEGLDESTROYIMAGEKHRPROC destroy_image;
    PFNGLEGLIMAGETARGETTEXTURE2DOESPROC target_texture;
    int modifiers;
};

static const char *VERT =
    "#version 300 es\n"
    "uniform vec4 r; out vec2 t;\n"
    "void main(){ vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));\n"
    "  t = p; gl_Position = vec4(r.xy + p * r.zw, 0.0, 1.0); }\n";
#define TO_RGB \
    "vec4 rgb(float y, vec2 c){ y = (y - 0.0627451) * 1.1643836; c -= 0.5019608;\n" \
    "  return vec4(clamp(vec3(y + 1.7927411*c.y, y - 0.2132486*c.x - 0.5329093*c.y, y + 2.1124018*c.x), 0.0, 1.0), 1.0); }\n"
static const char *FRAG_NV12 =
    "#version 300 es\nprecision highp float; in vec2 t; out vec4 o;\n"
    "uniform sampler2D a; uniform sampler2D b;\n" TO_RGB
    "void main(){ o = rgb(texture(a,t).r, texture(b,t).rg); }\n";
static const char *FRAG_I420 =
    "#version 300 es\nprecision highp float; in vec2 t; out vec4 o;\n"
    "uniform sampler2D a; uniform sampler2D b; uniform sampler2D c;\n" TO_RGB
    "void main(){ o = rgb(texture(a,t).r, vec2(texture(b,t).r, texture(c,t).r)); }\n";
/* Images arrive as BGRA bytes. */
static const char *FRAG_RGBA =
    "#version 300 es\nprecision mediump float; in vec2 t; out vec4 o;\n"
    "uniform sampler2D a;\nvoid main(){ o = texture(a,t).bgra; }\n";

static GLuint shader(GLenum kind, const char *src) {
    GLuint s = glCreateShader(kind);
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    GLint ok = 0;
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        glDeleteShader(s);
        return 0;
    }
    return s;
}

static GLuint program(const char *frag, GLint *rect) {
    GLuint v = shader(GL_VERTEX_SHADER, VERT), f = shader(GL_FRAGMENT_SHADER, frag);
    if (!v || !f) return 0;
    GLuint p = glCreateProgram();
    glAttachShader(p, v);
    glAttachShader(p, f);
    glLinkProgram(p);
    glDeleteShader(v);
    glDeleteShader(f);
    GLint ok = 0;
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) return 0;
    glUseProgram(p);
    static const char *names[] = {"a", "b", "c"};
    for (int i = 0; i < 3; i++) glUniform1i(glGetUniformLocation(p, names[i]), i);
    *rect = glGetUniformLocation(p, "r");
    return p;
}

static void smooth(GLuint t, GLint filter) {
    glBindTexture(GL_TEXTURE_2D, t);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
}

static int has(const char *list, const char *name) {
    size_t n = strlen(name);
    for (const char *p = list; p && (p = strstr(p, name)); p += n)
        if ((p == list || p[-1] == ' ') && (p[n] == ' ' || !p[n])) return 1;
    return 0;
}

static ss_gl *fail(ss_gl *g, char *err, size_t n, const char *what) {
    if (err && n) snprintf(err, n, "%s (0x%x)", what, g->d ? (unsigned)eglGetError() : 0u);
    ss_gl_close(g);
    return NULL;
}

/* The context belongs to the calling thread, which must do all the drawing. */
ss_gl *ss_gl_open(uint32_t window, char *err, size_t n) {
    ss_gl *g = calloc(1, sizeof *g);
    if (!g) return NULL;
    g->path = "none";
    g->x = XOpenDisplay(NULL);
    if (!g->x) return fail(g, err, n, "no X display");
    XWindowAttributes wa;
    if (!XGetWindowAttributes(g->x, window, &wa)) return fail(g, err, n, "no window");
    g->d = eglGetDisplay((EGLNativeDisplayType)g->x);
    if (g->d == EGL_NO_DISPLAY || !eglInitialize(g->d, NULL, NULL)) return fail(g, err, n, "EGL isn't available");
    eglBindAPI(EGL_OPENGL_ES_API);
    const EGLint want[] = {EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT,
                           EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_NONE};
    EGLint count = 0;
    EGLConfig all[256], cfg = NULL;
    if (!eglChooseConfig(g->d, want, all, 256, &count)) return fail(g, err, n, "no EGL configuration");
    for (int i = 0; i < count && !cfg; i++) {
        EGLint id = 0;
        eglGetConfigAttrib(g->d, all[i], EGL_NATIVE_VISUAL_ID, &id);
        if ((VisualID)id == XVisualIDFromVisual(wa.visual)) cfg = all[i];
    }
    if (!cfg) return fail(g, err, n, "no EGL configuration for this screen");
    const EGLint ctx[] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE};
    g->c = eglCreateContext(g->d, cfg, EGL_NO_CONTEXT, ctx);
    if (g->c == EGL_NO_CONTEXT) return fail(g, err, n, "OpenGL ES 3 isn't available");
    g->s = eglCreateWindowSurface(g->d, cfg, (EGLNativeWindowType)window, NULL);
    if (g->s == EGL_NO_SURFACE) return fail(g, err, n, "couldn't draw to the window");
    if (!eglMakeCurrent(g->d, g->s, g->s, g->c)) return fail(g, err, n, "couldn't start OpenGL");
    eglSwapInterval(g->d, 1);
    g->prog_nv12 = program(FRAG_NV12, &g->rect_nv12);
    g->prog_i420 = program(FRAG_I420, &g->rect_i420);
    g->prog_rgba = program(FRAG_RGBA, &g->rect_rgba);
    if (!g->prog_nv12 || !g->prog_i420 || !g->prog_rgba) return fail(g, err, n, "couldn't build the shaders");
    glGenVertexArrays(1, &g->vao);
    glBindVertexArray(g->vao);
    glGenTextures(3, g->tex);
    glGenTextures(2, g->ext);
    glGenTextures(SLOTS, g->slot);
    for (int i = 0; i < 3; i++) smooth(g->tex[i], GL_LINEAR);
    for (int i = 0; i < 2; i++) smooth(g->ext[i], GL_LINEAR);
    for (int i = 0; i < SLOTS; i++) smooth(g->slot[i], GL_LINEAR);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);

    const char *ee = eglQueryString(g->d, EGL_EXTENSIONS), *ge = (const char *)glGetString(GL_EXTENSIONS);
    g->create_image = (PFNEGLCREATEIMAGEKHRPROC)eglGetProcAddress("eglCreateImageKHR");
    g->destroy_image = (PFNEGLDESTROYIMAGEKHRPROC)eglGetProcAddress("eglDestroyImageKHR");
    g->target_texture = (PFNGLEGLIMAGETARGETTEXTURE2DOESPROC)eglGetProcAddress("glEGLImageTargetTexture2DOES");
    g->modifiers = has(ee, "EGL_EXT_image_dma_buf_import_modifiers");
    g->no_import = !(has(ee, "EGL_EXT_image_dma_buf_import") && has(ge, "GL_OES_EGL_image") && g->create_image && g->destroy_image &&
                     g->target_texture);
    return g;
}

static void drop_import(ss_gl *g) {
    for (int i = 0; i < 2; i++) {
        if (g->img[i]) g->destroy_image(g->d, g->img[i]);
        g->img[i] = NULL;
    }
    g->ext_live = 0;
}

void ss_gl_close(ss_gl *g) {
    if (!g) return;
    if (g->d) {
        if (g->c && g->destroy_image) drop_import(g);
        eglMakeCurrent(g->d, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        if (g->s) eglDestroySurface(g->d, g->s);
        if (g->c) eglDestroyContext(g->d, g->c);
        eglTerminate(g->d);
        eglReleaseThread();
    }
    if (g->x) XCloseDisplay(g->x);
    free(g);
}

void ss_gl_begin(ss_gl *g, int w, int h, uint32_t rgb) {
    g->win_w = w;
    g->win_h = h;
    glViewport(0, 0, w, h);
    glDisable(GL_BLEND);
    glClearColor((float)(rgb >> 16 & 255) / 255.0f, (float)(rgb >> 8 & 255) / 255.0f, (float)(rgb & 255) / 255.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
}

/* Pixels from the top left, to clip space. */
static void quad(ss_gl *g, GLint rect, float x, float y, float w, float h) {
    float sx = 2.0f / (float)g->win_w, sy = 2.0f / (float)g->win_h;
    glUniform4f(rect, x * sx - 1.0f, 1.0f - y * sy, w * sx, -h * sy);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
}

static void upload(ss_gl *g, int i, GLint internal, GLenum format, int bytes, int w, int h, const uint8_t *p, int stride) {
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, g->tex[i]);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, stride / bytes);
    if (g->tex_w[i] != w * bytes || g->tex_h[i] != h) {
        glTexImage2D(GL_TEXTURE_2D, 0, internal, w, h, 0, format, GL_UNSIGNED_BYTE, p);
        g->tex_w[i] = w * bytes;
        g->tex_h[i] = h;
    } else {
        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, format, GL_UNSIGNED_BYTE, p);
    }
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
}

static int import(ss_gl *g, const AVFrame *f) {
    AVFrame *m = av_frame_alloc();
    if (!m) return 0;
    m->format = AV_PIX_FMT_DRM_PRIME;
    if (av_hwframe_map(m, f, AV_HWFRAME_MAP_READ | AV_HWFRAME_MAP_DIRECT) < 0) {
        av_frame_free(&m);
        return 0;
    }
    const AVDRMFrameDescriptor *desc = (const AVDRMFrameDescriptor *)m->data[0];
    EGLImageKHR made[2] = {NULL, NULL};
    int ok = desc->nb_layers == 2; /* one for brightness, one for colour */
    for (int i = 0; ok && i < 2; i++) {
        const AVDRMLayerDescriptor *l = &desc->layers[i];
        const AVDRMPlaneDescriptor *p = &l->planes[0];
        const AVDRMObjectDescriptor *o = &desc->objects[p->object_index];
        EGLint a[24];
        int n = 0;
#define PUT(k, v) (a[n++] = (k), a[n++] = (EGLint)(v))
        PUT(EGL_WIDTH, i ? (f->width + 1) / 2 : f->width);
        PUT(EGL_HEIGHT, i ? (f->height + 1) / 2 : f->height);
        PUT(EGL_LINUX_DRM_FOURCC_EXT, l->format);
        PUT(EGL_DMA_BUF_PLANE0_FD_EXT, o->fd);
        PUT(EGL_DMA_BUF_PLANE0_OFFSET_EXT, p->offset);
        PUT(EGL_DMA_BUF_PLANE0_PITCH_EXT, p->pitch);
        if (g->modifiers && o->format_modifier != 0x00ffffffffffffffULL) {
            PUT(EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, (uint32_t)o->format_modifier);
            PUT(EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, (uint32_t)(o->format_modifier >> 32));
        }
        a[n] = EGL_NONE;
#undef PUT
        ok = l->nb_planes == 1 && (made[i] = g->create_image(g->d, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, a)) != NULL;
    }
    if (ok) {
        while (glGetError()) {}
        glActiveTexture(GL_TEXTURE0);
        for (int i = 0; i < 2; i++) {
            glBindTexture(GL_TEXTURE_2D, g->ext[i]);
            g->target_texture(GL_TEXTURE_2D, (GLeglImageOES)made[i]);
        }
        ok = glGetError() == GL_NO_ERROR;
    }
    if (ok) {
        drop_import(g);
        g->img[0] = made[0];
        g->img[1] = made[1];
        g->ext_live = 1;
    } else {
        for (int i = 0; i < 2; i++)
            if (made[i]) g->destroy_image(g->d, made[i]);
    }
    av_frame_free(&m);
    return ok;
}

static int load(ss_gl *g, const AVFrame *f) {
    if (f->format == AV_PIX_FMT_VAAPI && !g->no_import) {
        if (import(g, f)) {
            g->path = "GPU";
            return 1;
        }
        /* For example decoding on one GPU while another drives the screen. */
        g->no_import = 1;
        drop_import(g);
    }
    AVFrame *t = NULL;
    if (f->hw_frames_ctx) {
        t = av_frame_alloc();
        if (!t || av_hwframe_transfer_data(t, f, 0) < 0) {
            av_frame_free(&t);
            return 0;
        }
        t->width = f->width;
        t->height = f->height;
        f = t;
    }
    int cw = (f->width + 1) / 2, ch = (f->height + 1) / 2, ok = 1;
    if (f->format == AV_PIX_FMT_NV12) {
        upload(g, 0, GL_R8, GL_RED, 1, f->width, f->height, f->data[0], f->linesize[0]);
        upload(g, 1, GL_RG8, GL_RG, 2, cw, ch, f->data[1], f->linesize[1]);
        g->planes = 2;
    } else if (f->format == AV_PIX_FMT_YUV420P || f->format == AV_PIX_FMT_YUVJ420P) {
        upload(g, 0, GL_R8, GL_RED, 1, f->width, f->height, f->data[0], f->linesize[0]);
        upload(g, 1, GL_R8, GL_RED, 1, cw, ch, f->data[1], f->linesize[1]);
        upload(g, 2, GL_R8, GL_RED, 1, cw, ch, f->data[2], f->linesize[2]);
        g->planes = 3;
    } else {
        ok = 0;
    }
    if (g->destroy_image) drop_import(g);
    g->path = t ? "copied from GPU" : "CPU";
    av_frame_free(&t);
    return ok;
}

int ss_gl_picture(ss_gl *g, const ss_frame *f, int x, int y, int w, int h) {
    if (g->last != f || g->last_pts != f->pts) {
        g->last = NULL;
        if (!load(g, f)) return -1;
        g->last = f;
        g->last_pts = f->pts;
    }
    const GLuint *t = g->ext_live ? g->ext : g->tex;
    int n = g->ext_live ? 2 : g->planes;
    for (int i = 0; i < n; i++) {
        glActiveTexture(GL_TEXTURE0 + (GLenum)i);
        glBindTexture(GL_TEXTURE_2D, t[i]);
    }
    glUseProgram(n == 3 ? g->prog_i420 : g->prog_nv12);
    glDisable(GL_BLEND);
    quad(g, n == 3 ? g->rect_i420 : g->rect_nv12, (float)x, (float)y, (float)w, (float)h);
    return 0;
}

void ss_gl_image(ss_gl *g, int slot, int w, int h, const uint8_t *bgra) {
    if (slot < 0 || slot >= SLOTS) return;
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, g->slot[slot]);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, bgra);
}

void ss_gl_draw(ss_gl *g, int slot, float x, float y, float w, float h) {
    if (slot < 0 || slot >= SLOTS) return;
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, g->slot[slot]);
    glUseProgram(g->prog_rgba);
    glEnable(GL_BLEND);
    quad(g, g->rect_rgba, x, y, w, h);
}

int ss_gl_present(ss_gl *g) { return eglSwapBuffers(g->d, g->s) ? 0 : -1; }

int ss_gl_read(ss_gl *g, int x, int y, uint8_t *rgba) {
    glReadPixels(x, g->win_h - 1 - y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    return glGetError() == GL_NO_ERROR ? 0 : -1;
}

const char *ss_gl_path(const ss_gl *g) { return g->path; }
