cbuffer C : register(b0) { float4 rect; float4 uvr; float4 opt; float4 cam; float4 cam2; };
struct VO { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
VO vs(uint id : SV_VertexID) {
    float2 t = float2(id & 1, id >> 1);
    VO o;
    o.pos = float4(lerp(rect.x, rect.z, t.x), lerp(rect.y, rect.w, t.y), 0, 1);
    o.uv = lerp(uvr.xy, uvr.zw, t);
    return o;
}
Texture2D tex : register(t0);
SamplerState smp : register(s0);
float4 ps(VO i) : SV_Target {
    float4 c = tex.Sample(smp, i.uv);
    if (opt.z > 0.5 && c.a > 0.0001) c.rgb /= c.a;
    if (opt.w > 0.5) {
        float3 k = c.rgb * float3(1 + cam.w * 0.25, 1, 1 - cam.w * 0.25);
        k = pow(max(k, 0.000001), cam2.x);
        k = (k - 0.5) * cam.y + 0.5 + cam.x;
        c.rgb = saturate(lerp(dot(k, float3(0.2126, 0.7152, 0.0722)).xxx, k, cam.z));
    }
    if (opt.x > 0.5) c.a = 1;
    c.a *= opt.y;
    return c;
}
