#version 330 core
flat in vec4 fill;
flat in vec4 border;
flat in vec4 geometry;
flat in uint mode;
in vec2 local;
out vec4 out_color;
float distance_to_round(vec2 point, vec2 half_size, float radius) {
    vec2 q = abs(point) - (half_size - radius);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}
void main() {
    if (mode == 0u) {
        vec2 reach = clamp(geometry.xy - abs(local) + 0.5, 0.0, 1.0);
        out_color = fill * reach.x * reach.y;
        return;
    }
    float coverage = clamp(0.5 - distance_to_round(local, geometry.xy, geometry.z), 0.0, 1.0);
    float width = geometry.w;
    vec4 color = fill;
    if (width > 0.0) {
        vec2 inner = geometry.xy - width;
        float inside = 0.0;
        if (all(greaterThan(inner, vec2(0.0)))) {
            inside = clamp(0.5 - distance_to_round(local, inner, max(geometry.z - width, 0.0)), 0.0, 1.0);
        }
        color = mix(border, fill, inside);
    }
    out_color = color * coverage;
}
