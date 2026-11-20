/* Diagnostic-only EGL/GL interface. Declarations kept small so a runner can
 * use a distro's existing libEGL and libOpenGL without SDK headers. */
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/resource.h>

typedef void *E;
typedef unsigned U;
typedef int I;
extern E eglGetPlatformDisplay(U, E, const intptr_t *);
extern U eglInitialize(E, I *, I *);
extern U eglBindAPI(U);
extern U eglChooseConfig(E, const I *, E *, I, I *);
extern E eglCreatePbufferSurface(E, E, const I *);
extern E eglCreateContext(E, E, E, const I *);
extern U eglMakeCurrent(E, E, E, E);
extern U eglDestroyContext(E, E);
extern U eglDestroySurface(E, E);
extern U eglTerminate(E);
extern I eglGetError(void);

extern const unsigned char *glGetString(U);
extern U glGetError(void), glCreateShader(U), glCreateProgram(void);
extern void glShaderSource(U, I, const char *const *, const I *), glCompileShader(U),
 glGetShaderiv(U, U, I *), glGetShaderInfoLog(U,I,I*,char *), glDeleteShader(U),
 glAttachShader(U,U), glLinkProgram(U), glGetProgramiv(U,U,I*),
 glGetProgramInfoLog(U,I,I*,char*), glUseProgram(U), glDeleteProgram(U),
 glGenVertexArrays(I,U*),glBindVertexArray(U),glDeleteVertexArrays(I,const U*),
 glGenBuffers(I,U*),glBindBuffer(U,U),glBufferData(U,ptrdiff_t,const void*,U),
 glDeleteBuffers(I,const U*),glEnableVertexAttribArray(U),
 glVertexAttribPointer(U,I,U,unsigned char,I,const void*),
 glVertexAttribIPointer(U,I,U,I,const void*),glVertexAttribDivisor(U,U),
 glUniform4fv(I,I,const float*),glUniform2f(I,float,float),
 glViewport(I,I,I,I),glBlendFunc(U,U),glEnable(U),glDisable(U),glClearColor(float,float,float,float),
 glClear(U),glDrawArraysInstanced(U,I,I,I),glFinish(void),
 glReadPixels(I,I,I,I,U,U,void*);
extern I glGetUniformLocation(U,const char*);

static E display, surface, context;
static U program, vao, buffer;

static U shader(U type, const char *source) {
    U id = glCreateShader(type);
    glShaderSource(id,1,&source,NULL);
    glCompileShader(id);
    I status;
    glGetShaderiv(id,0x8b81,&status);
    if (!status) {
        char log[2048] = {0};
        glGetShaderInfoLog(id,sizeof(log),NULL,log);
        fprintf(stderr,"shader: %s\n",log);
        glDeleteShader(id);
        return 0;
    }
    return id;
}

int probe_open(I w, I h, const char *vertex, const char *fragment) {
    display = eglGetPlatformDisplay(0x31dd, NULL, NULL); /* EGL_PLATFORM_SURFACELESS_MESA */
    if (!display || !eglInitialize(display,NULL,NULL) || !eglBindAPI(0x30a2)) goto fail;
    const I rgba[] = {0x3033,1,0x3040,8,0x3024,8,0x3023,8,0x3022,8,0x3021,8,0x3038};
    E config = NULL; I count = 0;
    if (!eglChooseConfig(display,rgba,&config,1,&count) || count != 1) goto fail;
    const I size[] = {0x3057,w,0x3056,h,0x3038};
    surface = eglCreatePbufferSurface(display,config,size);
    const I version[] = {0x3098,3,0x30fb,3,0x30fd,1,0x3038};
    context = eglCreateContext(display,config,NULL,version);
    if (!surface || !context || !eglMakeCurrent(display,surface,surface,context)) goto fail;
    U vs = shader(0x8b31,vertex), fs = shader(0x8b30,fragment);
    if (!vs || !fs) return 0;
    program = glCreateProgram();
    glAttachShader(program,vs); glAttachShader(program,fs); glLinkProgram(program);
    glDeleteShader(vs); glDeleteShader(fs);
    I linked;
    glGetProgramiv(program,0x8b82,&linked);
    if (!linked) {
        char log[2048]={0};
        glGetProgramInfoLog(program,sizeof(log),NULL,log); fprintf(stderr,"link: %s\n",log);
        return 0;
    }
    printf("renderer=%s; version=%s\n",glGetString(0x1f01),glGetString(0x1f02));
    glUseProgram(program); glViewport(0,0,w,h);
    glUniform2f(glGetUniformLocation(program,"viewport"),(float)w,(float)h);
    glGenVertexArrays(1,&vao); glBindVertexArray(vao);
    glGenBuffers(1,&buffer); glBindBuffer(0x8892,buffer);
    glEnableVertexAttribArray(0); glEnableVertexAttribArray(1);
    glVertexAttribPointer(0,4,0x1406,0,32,NULL);
    glVertexAttribIPointer(1,4,0x1405,32,(const void *)(uintptr_t)16);
    glVertexAttribDivisor(0,1); glVertexAttribDivisor(1,1);
    glEnable(0x0be2); glBlendFunc(1,0x0303); /* premultiplied source over */
    glDisable(0x0bd0); /* do not dither exact pixel fixture */
    glClearColor(0,0,0,0);
    return glGetError() == 0;
fail:
    fprintf(stderr,"EGL init failed (0x%x)\n",eglGetError());
    return 0;
}

void probe_upload(const void *instances, I count) {
    glBufferData(0x8892,(ptrdiff_t)count*32,instances,0x88e4);
}

void probe_palette(const float *rgba) {
    glUniform4fv(glGetUniformLocation(program,"palette[0]"),256,rgba);
}

void probe_draw(I count) {
    glClear(0x4000);
    glDrawArraysInstanced(5,0,4,count);
}

int probe_sync(void) { glFinish(); return glGetError() == 0; }

void probe_read(I w, I h, void *out) {
    glReadPixels(0,0,w,h,0x1908,0x1401,out);
}

void probe_close(void) {
    glDeleteBuffers(1,&buffer); glDeleteVertexArrays(1,&vao); glDeleteProgram(program);
    eglMakeCurrent(display,NULL,NULL,NULL);
    eglDestroyContext(display,context); eglDestroySurface(display,surface); eglTerminate(display);
}

long probe_peak_rss_kib(void) {
    struct rusage usage;
    return getrusage(RUSAGE_SELF, &usage) == 0 ? usage.ru_maxrss : -1;
}

/* The optional real-frame replay handles one mask page and scoped slots. */
extern void glUniform1f(I,float), glGenTextures(I,U *), glBindTexture(U,U),
 glTexImage2D(U,I,I,I,I,I,U,U,const void *), glTexParameteri(U,U,I), glPixelStorei(U,I);

int probe_replay(const void *instances, I count, I side, const void *mask,
                 float scale, const float *clear) {
    const I stride = 80;
    glBufferData(0x8892,(ptrdiff_t)count*stride,instances,0x88e4);
    glVertexAttribPointer(0,4,0x1406,0,stride,NULL);
    glVertexAttribIPointer(1,4,0x1405,stride,(const void *)(uintptr_t)16);
    glVertexAttribPointer(2,4,0x1406,0,stride,(const void *)(uintptr_t)32);
    glVertexAttribPointer(3,4,0x1406,0,stride,(const void *)(uintptr_t)48);
    glVertexAttribIPointer(4,4,0x1405,stride,(const void *)(uintptr_t)64);
    for (U i=2; i<5; ++i) { glEnableVertexAttribArray(i); glVertexAttribDivisor(i,1); }
    U texture;
    glGenTextures(1,&texture);
    glBindTexture(0x0de1,texture);
    glTexParameteri(0x0de1,0x2801,0x2600);
    glTexParameteri(0x0de1,0x2800,0x2600);
    glPixelStorei(0x0cf5,1);
    glTexImage2D(0x0de1,0,0x8229,side,side,0,0x1903,0x1401,mask);
    glUniform1f(glGetUniformLocation(program,"pixel_scale"),scale);
    glClearColor(clear[0],clear[1],clear[2],clear[3]);
    return glGetError() == 0;
}

/* Replay diagnostic uploads after the initial GL setup. */
extern void glBufferSubData(U,ptrdiff_t,ptrdiff_t,const void *),
 glTexSubImage2D(U,I,I,I,I,I,U,U,const void *);

void probe_reserve_rows(I count) {
    glBufferData(0x8892,(ptrdiff_t)count*80,NULL,0x88e8);
}

void probe_update_rows(I start, I count, const void *rows) {
    glBufferSubData(0x8892,(ptrdiff_t)start*80,(ptrdiff_t)count*80,rows);
}

void probe_update_mask(I x, I y, I w, I h, I stride, const void *bytes) {
    glPixelStorei(0x0cf2,stride);
    glTexSubImage2D(0x0de1,0,x,y,w,h,0x1903,0x1401,bytes);
    glPixelStorei(0x0cf2,0);
}
