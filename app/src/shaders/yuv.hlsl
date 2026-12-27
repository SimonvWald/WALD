Texture2D<float> texY : register(t0);
Texture2D<float2> texUV : register(t1);
Texture2D<float4> texPacked : register(t0);
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 p = float2((id << 1) & 2, id & 2);
    return float4(p * float2(2, -2) + float2(-1, 1), 0, 1);
}
float3 rgb(float y, float u, float v) {
    y = (y - 0.0627451) * 1.164383;
    u -= 0.5; v -= 0.5;
    return saturate(float3(y + 1.596027 * v, y - 0.391762 * u - 0.812968 * v, y + 2.017232 * u));
}
float4 ps_nv12(float4 pos : SV_Position) : SV_Target {
    int2 p = int2(pos.xy);
    float y = texY.Load(int3(p, 0));
    float2 uv = texUV.Load(int3(p / 2, 0));
    return float4(rgb(y, uv.x, uv.y), 1);
}
float4 ps_yuy2(float4 pos : SV_Position) : SV_Target {
    int2 p = int2(pos.xy);
    float4 t = texPacked.Load(int3(p.x / 2, p.y, 0));
    float y = (p.x & 1) ? t.z : t.x;
    return float4(rgb(y, t.y, t.w), 1);
}
