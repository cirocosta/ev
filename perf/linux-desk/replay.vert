#version 330 core
layout(location=0) in vec4 rect;
layout(location=1) in uvec4 raw;
layout(location=2) in vec4 placement;
layout(location=3) in vec4 clip;
layout(location=4) in uvec4 bounds;
uniform vec2 viewport;
uniform float pixel_scale;
uniform vec4 palette[256];
flat out vec4 fill;
flat out vec4 border;
flat out vec4 geometry;
flat out uvec4 texels;
flat out uint mode;
out vec2 local;

vec4 paint(uint c, bool indexed) {
    vec4 color;
    if (indexed) {
        color = palette[c & 255u];
        color.a *= float((c >> 8u) & 255u) / 255.0;
    } else {
        color = vec4(c & 255u, (c >> 8u) & 255u, (c >> 16u) & 255u, c >> 24u) / 255.0;
    }
    return vec4(color.rgb * color.a, color.a) * placement.z;
}

void main() {
    mode = 0u;
    texels = bounds;
    bool glyph = raw.z != 0u;
    bool shadow = !glyph && (raw.w & (1u << 27u)) != 0u;
    bool icon = glyph && (raw.w & (1u << 29u)) != 0u;
    vec2 size = rect.zw * pixel_scale;
    vec2 lo = rect.xy * pixel_scale;
    if (glyph && !icon) {
        lo = floor(lo + 0.5);
        size = floor(size + 0.5);
    }
    lo += floor(placement.xy * pixel_scale + 0.5);
    vec2 half_size = size * 0.5;
    float blur = max(float(raw.y & 65535u) * pixel_scale / 16.0, 1.0);
    float reach = glyph ? 0.0 : shadow ? blur + 1.0 : 1.0;
    vec2 first = lo - reach;
    vec2 last = lo + size + reach;
    if (clip.z > 0.0 && clip.w > 0.0) {
        first = max(first, clip.xy * pixel_scale);
        last = min(last, (clip.xy + clip.zw) * pixel_scale);
    }
    vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    vec2 pixel = mix(first, last, corner);
    gl_Position = vec4(pixel.x / viewport.x * 2.0 - 1.0,
                       1.0 - pixel.y / viewport.y * 2.0, 0.0, 1.0);
    if (any(lessThanEqual(last, first)) || any(lessThanEqual(size, vec2(0))) ||
        (glyph && any(equal(texels.zw, uvec2(0))))) {
        gl_Position = vec4(2.0, 2.0, 0.0, 1.0);
    }
    local = pixel - (lo + half_size);
    float radius = min(float(raw.w & 65535u) * pixel_scale / 16.0, min(half_size.x, half_size.y));
    float width = float((raw.w >> 16u) & 255u) * pixel_scale / 16.0;
    mode = glyph ? 2u : shadow ? 3u : radius > 0.0 || width > 0.0 ? 1u : 0u;
    if (mode == 1u) {
        // square top and bottom flags, as in Instance
        mode |= raw.w & (3u << 30u);
    }
    fill = paint(raw.x, (raw.w & (1u << 24u)) != 0u);
    border = paint(raw.y, (raw.w & (1u << 25u)) != 0u);
    geometry = vec4(half_size, radius, shadow ? blur : width);
}
