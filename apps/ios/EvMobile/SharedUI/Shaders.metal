#include <metal_stdlib>
#include <SwiftUI/SwiftUI_Metal.h>
using namespace metal;

// a soft band of light that sweeps across text, then rests a moment.
// the text keeps its own color; only its strength changes, so it reads as
// the same words breathing rather than a highlight moving over them.
[[ stitchable ]] half4 shimmer(float2 position, half4 color, float4 bounds, float time) {
    float period = 2.4;
    float phase = fract(time / period);
    float band = max(bounds.z * 0.25, 20.0);
    // the sweep takes most of the period; the rest is a pause off the edge.
    float x = mix(-band, bounds.z + band, min(phase / 0.75, 1.0));
    float d = abs(position.x - bounds.x - x) / band;
    float glow = 1.0 - smoothstep(0.0, 1.0, d);
    return color * half(0.90 + 0.10 * glow);
}
