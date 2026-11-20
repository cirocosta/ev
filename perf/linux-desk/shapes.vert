#version 330 core
layout(location=0) in vec4 rect;
layout(location=1) in uvec4 raw;
uniform vec2 viewport;
uniform vec4 palette[256];
flat out vec4 fill;
flat out vec4 border;
flat out vec4 geometry;
flat out uint mode;
out vec2 local;

vec4 paint(uint c, bool indexed) {
    vec4 color;
    if (indexed) {
        color = palette[c & 255u];
        color.a *= float((c >> 8u) & 255u) / 255.0;
    } else {
        color = vec4(c & 255u, (c >> 8u) & 255u,
                     (c >> 16u) & 255u, c >> 24u) / 255.0;
    }
    return vec4(color.rgb * color.a, color.a);
}
void main() {
    vec2 half_size = rect.zw * 0.5;
    vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    local = mix(-half_size - 1.0, half_size + 1.0, corner);
    vec2 at = rect.xy + half_size + local;
    gl_Position = vec4(at.x / viewport.x * 2.0 - 1.0,
                       1.0 - at.y / viewport.y * 2.0, 0.0, 1.0);
    if (any(lessThanEqual(rect.zw, vec2(0.0)))) gl_Position = vec4(2.0, 2.0, 0.0, 1.0);
    fill = paint(raw.x, (raw.w & (1u << 24u)) != 0u);
    border = paint(raw.y, (raw.w & (1u << 25u)) != 0u);
    float radius = min(float(raw.w & 65535u) / 16.0, min(half_size.x, half_size.y));
    float width = float((raw.w >> 16u) & 255u) / 16.0;
    geometry = vec4(half_size, radius, width);
    mode = radius > 0.0 || width > 0.0 ? 1u : 0u;
}
