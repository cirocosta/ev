#version 430 core
uniform sampler2D mask;
uniform vec2 viewport;
flat in vec4 fill;
flat in vec4 border;
flat in vec4 geometry;
flat in uvec4 texels;
flat in uint mode;
in vec2 local;
out vec4 out_color;

float round_distance(vec2 p, vec2 half_size, float radius) {
    vec2 q = abs(p) - (half_size - radius);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}
void main() {
    if (mode == 4u) {
        vec2 pixel = vec2(gl_FragCoord.x, viewport.y - gl_FragCoord.y);
        if (border.z > 0.0 && border.w > 0.0 &&
            (any(lessThan(pixel, border.xy)) ||
             any(greaterThanEqual(pixel, border.xy + border.zw)))) {
            discard;
        }
        out_color = fill * clamp(0.5 - round_distance(local, geometry.xy, geometry.z), 0.0, 1.0);
    } else if (mode == 2u) {
        vec2 uv = (local + geometry.xy) / (geometry.xy * 2.0);
        ivec2 pos = ivec2(texels.xy) + min(ivec2(uv * vec2(texels.zw)), ivec2(texels.zw) - 1);
        out_color = fill * texelFetch(mask, pos, 0).r;
    } else if (mode == 0u) {
        vec2 reach = clamp(geometry.xy - abs(local) + 0.5, 0.0, 1.0);
        out_color = fill * reach.x * reach.y;
    } else {
        float d = round_distance(local, geometry.xy, geometry.z);
        float width = geometry.w;
        if (mode == 3u) {
            out_color = fill * (1.0 - smoothstep(-width * 0.5, width, d));
        } else {
            vec2 inner = geometry.xy - width;
            float inside = 0.0;
            if (width > 0.0 && all(greaterThan(inner, vec2(0.0)))) {
                inside = clamp(0.5 - round_distance(local, inner, max(geometry.z - width, 0.0)), 0.0, 1.0);
            }
            out_color = (width > 0.0 ? mix(border, fill, inside) : fill) * clamp(0.5 - d, 0.0, 1.0);
        }
    }
}
