// Paths by area accumulation, two draws for a batch of paths.
//
// 1. Every line of a path draws a quad from itself to its contour's
//    right bound into a memoryless R32Float attachment, adding to each
//    pixel the signed area of the pixel that lies right of the line (the
//    full height it crosses for pixels wholly right of it). The sum over a
//    contour is the winding number times the area inside: exact coverage
//    while the windings inside a pixel are a number and the next, a close
//    bound for the overlaps a stroker leaves (the fill rule clamps them),
//    and wrong where windings two apart meet inside a pixel (`svg.rs`
//    says which paths do that).
// 2. A quad over the path's box reads the sum (programmable blending: a
//    read of tile memory), applies the fill rule, shades with the paint
//    and writes zero back, so the next path starts clean.

#include <metal_stdlib>
using namespace metal;

struct Target {
    float2 to_clip;  // 2 / width, 2 / height
};

// One line in pixels of the target, in the direction the path drew it.
struct Line {
    packed_float4 p;  // x0, y0, x1, y1
    float right;      // the contour's right bound: no winding beyond it
};

struct Fill {
    packed_float4 box;    // l, t, r, b in whole pixels
    packed_float4 color;  // premultiplied
    uint even_odd;
    uint pad;
};

static inline float4 clip_pos(float2 px, constant Target& t) {
    return float4(px.x * t.to_clip.x - 1.0, 1.0 - px.y * t.to_clip.y, 0.0, 1.0);
}

struct LineOut {
    float4 pos [[position]];
    float4 p [[flat]];
};

vertex LineOut line_vs(uint vid [[vertex_id]], uint iid [[instance_id]],
                       constant Target& target [[buffer(0)]],
                       constant Line* lines [[buffer(1)]]) {
    Line e = lines[iid];
    float4 p = e.p;
    // a line on the bound itself has no pixel to change: the quad is
    // empty, and nothing lands outside the path's box
    float2 px = float2((vid & 1) ? e.right : floor(min(p.x, p.z)),
                       (vid & 2) ? ceil(max(p.y, p.w)) : floor(min(p.y, p.w)));
    LineOut o;
    o.pos = clip_pos(px, target);
    o.p = p;
    return o;
}

struct Sum {
    float4 sum [[color(1)]];
};

// The integral of clamp(u, 0, 1).
static inline float ramp(float u) {
    float c = saturate(u);
    return c * c * 0.5 + max(u - 1.0, 0.0);
}

fragment Sum line_fs(LineOut in [[stage_in]]) {
    float2 a = in.p.xy;
    float2 b = in.p.zw;
    float sign = 1.0;
    if (a.y > b.y) {
        float2 t = a;
        a = b;
        b = t;
        sign = -1.0;
    }
    float2 px = floor(in.pos.xy);
    float ya = max(a.y, px.y);
    float yb = min(b.y, px.y + 1.0);
    float slope = (b.x - a.x) / (b.y - a.y);
    // how far the pixel's right edge is from the line, at both ends of
    // the part of the line in this pixel's row
    float ua = px.x + 1.0 - (a.x + (ya - a.y) * slope);
    float ub = px.x + 1.0 - (a.x + (yb - a.y) * slope);
    float lo = min(ua, ub);
    float hi = max(ua, ub);
    float d = hi - lo;
    // the mean width right of the line, over that part
    float width = d > 1e-4 ? (ramp(hi) - ramp(lo)) / d : saturate(lo);
    Sum o;
    o.sum = float4(sign * max(yb - ya, 0.0) * width, 0.0, 0.0, 0.0);
    return o;
}

struct FillOut {
    float4 pos [[position]];
    float4 color [[flat]];
    uint even_odd [[flat]];
};

vertex FillOut fill_vs(uint vid [[vertex_id]], uint iid [[instance_id]],
                       constant Target& target [[buffer(0)]],
                       constant Fill* fills [[buffer(2)]]) {
    Fill f = fills[iid];
    float4 box = f.box;
    float2 px = float2((vid & 1) ? box.z : box.x, (vid & 2) ? box.w : box.y);
    FillOut o;
    o.pos = clip_pos(px, target);
    o.color = f.color;
    o.even_odd = f.even_odd;
    return o;
}

struct Shaded {
    float4 color [[color(0)]];
    float4 sum [[color(1)]];
};

fragment Shaded fill_fs(FillOut in [[stage_in]], float4 sum [[color(1)]]) {
    float w = abs(sum.r);
    float coverage = in.even_odd != 0 ? 1.0 - abs(1.0 - fmod(w, 2.0)) : min(w, 1.0);
    Shaded o;
    o.color = in.color * coverage;
    o.sum = float4(0.0);
    return o;
}
