// An edge-only lens. The caller supplies an explicit owned texture,
// valid crop, and optional contour field; this shader has no capture API.
Texture2D<float4> Backdrop : register(t0);
Texture2D<float4> EdgeField : register(t1);
SamplerState LinearClamp : register(s0);

cbuffer Lens : register(b0) {
    float4 Origin;     // viewport origin xy, texture coordinate of local origin zw
    float4 Valid;      // half-open texel rect
    float4 RoundRect;  // center xy and half extents zw
    float4 Control;    // width, bend, spectral offset, opacity, all sizes in pixels
    float2 CaptureSize;
    float CornerRadius;
    uint Flags;        // 1: sample contour field, 2: opaque input
};

float4 lens_vertex(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1u) & 2u, id & 2u);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float4 edge_at(float2 p) {
    if ((Flags & 1u) != 0u) {
        return EdgeField.Load(int3(int2(p), 0));
    }
    if ((Flags & 4u) != 0u) {
        const bool vertical = (Flags & 8u) != 0u;
        const int along = int(vertical ? p.y : p.x);
        const float4 contour = EdgeField.Load(int3(along, 0, 0));
        const float across = vertical ? p.x : p.y;
        if (contour.y <= contour.x) return 0.0;
        // The contour texture packs both edges and their slopes in screen
        // coordinates. Use the nearer tangent, including the stationary lip.
        const float2 inv = rsqrt(1.0 + contour.zw * contour.zw);
        const float2 distances = float2(across - contour.x, contour.y - across) * inv;
        const float d = min(distances.x, distances.y);
        const float2 normal = distances.x < distances.y
            ? float2(contour.z, -1.0) * inv.x : float2(-contour.w, 1.0) * inv.y;
        return float4(d, vertical ? normal.yx : normal, saturate(0.5 + d));
    }
    float2 z = p - RoundRect.xy;
    float2 s = sign(z + 1e-10);
    float r = clamp(CornerRadius, 0.0, min(RoundRect.z, RoundRect.w));
    float2 q = abs(z) - (RoundRect.zw - r);
    float2 outer = max(q, 0.0);
    float l = length(outer);
    float sd = l + min(max(q.x, q.y), 0.0) - r;
    float2 n = l > 1e-5 ? s * outer / l
                        : (q.x > q.y ? float2(s.x, 0.0) : float2(0.0, s.y));
    return float4(-sd, n, saturate(0.5 - sd));
}

float4 sample_backdrop(float2 source_position) {
    float2 p = clamp(source_position, Valid.xy + 0.5, Valid.zw - 0.5);
    return Backdrop.SampleLevel(LinearClamp, p / CaptureSize, 0.0);
}

float3 straight_rgb(float4 c) {
    return (Flags & 2u) != 0u ? c.rgb : (c.a > 1e-5 ? c.rgb / c.a : 0.0);
}

float4 lens_pixel(float4 sv : SV_Position) : SV_Target {
    const float2 p = sv.xy - Origin.xy;
    const float4 edge = edge_at(p);
    const float t = saturate(1.0 - max(edge.x, 0.0) / max(Control.x, 0.01));
    float a = saturate(edge.w) * smoothstep(0.0, 0.82, t) * saturate(Control.w);
    clip(a - 1e-5);
    const float2 n = edge.yz * rsqrt(max(dot(edge.yz, edge.yz), 1e-8));
    const float bend = clamp(Control.y, -8.0, 8.0) * t * t;
    const float spectral = clamp(Control.z, 0.0, 2.0) * t * t;
    const float2 src = Origin.zw + p;
    const float2 available = min(src - (Valid.xy + 0.5), (Valid.zw - 0.5) - src);
    const float guard = saturate(min(available.x, available.y) / max(abs(bend) + spectral, 1e-4));
    // With no visible displacement, leave the original material untouched.
    a *= saturate((abs(bend) + spectral) * guard / 0.25);
    clip(a - 1e-5);
    const float2 mid = src - n * (bend * guard);
    const float2 offset = n * (spectral * guard);
    const float4 g = sample_backdrop(mid);
    float3 rgb = straight_rgb(g);
    if (spectral * guard > 0.01) {
        rgb.r = straight_rgb(sample_backdrop(mid - offset)).r;
        rgb.b = straight_rgb(sample_backdrop(mid + offset)).b;
    }
    if ((Flags & 2u) == 0u) {
        a *= saturate(bend * guard == 0.0 ? g.a : sample_backdrop(src).a);
    }
    return float4(rgb * a, a);
}
