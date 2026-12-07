// gv_gfx scene shaders (sokol-shdc: Vulkan-style GLSL -> Metal / GLSL 300 es / WGSL).
//
// World: X right, Y up, Z toward the default camera. Shading is done in linear space; every
// colour program tone-maps (Khronos PBR Neutral) and sRGB-encodes itself because all render
// targets (swapchain BGRA8, offscreen RGBA8) are plain UNORM.
//
// Materials are procedural: patterns are solid (3D) noise evaluated in *object* space
// (scaled local position), so they need no UVs, stick to moving parts and have no seams.
// Detail is faded out by its screen-space frequency to avoid aliasing; surface relief uses
// derivative-based bump mapping (no tangents).

@block vs_frame_ub
layout(binding=0) uniform vs_frame {
    mat4 view_proj;
    mat4 shadow_mat;
    vec4 vs_misc;       // x = shadow normal offset (world units), y = backdrop z
    vec4 backdrop_rect; // min x, min y, max x, max y (world)
};
@end

@block fs_common
layout(binding=1) uniform fs_frame {
    vec4 eye_pos;        // xyz = eye
    vec4 key_dir;        // xyz = unit direction the key light travels, w = shadows on (0/1)
    vec4 key_color;      // rgb = linear radiance, w = shadow-map texel size (uv units)
    vec4 fill_dir;       // xyz
    vec4 fill_color;     // rgb
    vec4 sky_color;      // rgb = linear sky ambient, w = exposure
    vec4 ground_color;   // rgb = linear ground ambient, w = PCF radius (texels)
    vec4 misc;           // x = point light count, y = vignette, zw = 1 / viewport size
    vec4 point_pos[4];   // xyz, w = range
    vec4 point_color[4]; // rgb
};
layout(binding=0) uniform texture2D shadow_map;
layout(binding=0) uniform sampler shadow_smp;

const float PI = 3.14159265;

float hash13(vec3 p3) {
    p3 = fract(p3 * 0.1031);
    p3 += dot(p3, p3.zyx + 31.32);
    return fract((p3.x + p3.y) * p3.z);
}

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Value noise in 0..1.
float vnoise(vec3 p) {
    vec3 i = floor(p);
    vec3 f = fract(p);
    vec3 u = f * f * (3.0 - 2.0 * f);
    float a = hash13(i);
    float b = hash13(i + vec3(1.0, 0.0, 0.0));
    float c = hash13(i + vec3(0.0, 1.0, 0.0));
    float d = hash13(i + vec3(1.0, 1.0, 0.0));
    float e = hash13(i + vec3(0.0, 0.0, 1.0));
    float g = hash13(i + vec3(1.0, 0.0, 1.0));
    float h = hash13(i + vec3(0.0, 1.0, 1.0));
    float k = hash13(i + vec3(1.0, 1.0, 1.0));
    return mix(mix(mix(a, b, u.x), mix(c, d, u.x), u.y), mix(mix(e, g, u.x), mix(h, k, u.x), u.y), u.z);
}

float fbm(vec3 p) {
    float s = 0.0;
    float a = 0.5;
    for (int i = 0; i < 4; i++) {
        s += a * vnoise(p);
        p = p * 2.03 + vec3(17.1, 9.7, 3.3);
        a *= 0.5;
    }
    return s / 0.9375;
}

// 1 while a pattern of `freq` cycles/m is resolvable at `px` m/pixel, fading to 0 before it aliases.
float detail(float px, float freq) {
    return 1.0 - smoothstep(0.25, 0.75, px * freq);
}

// Shadow visibility of the key light: 3x3 hardware-PCF taps.
float shadow_factor(vec4 sc) {
    if (key_dir.w < 0.5) {
        return 1.0;
    }
    vec3 p = sc.xyz / sc.w;
    if (p.x <= 0.001 || p.x >= 0.999 || p.y <= 0.001 || p.y >= 0.999 || p.z >= 0.9999) {
        return 1.0;
    }
    float r = key_color.w * ground_color.w;
    float z = p.z - 0.0004;
    float s = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            s += texture(sampler2DShadow(shadow_map, shadow_smp), vec3(p.xy + vec2(float(x), float(y)) * r, z));
        }
    }
    return s / 9.0;
}

// Analytic "studio" environment for reflections: graded cyclorama, a soft box that follows
// the key light, a broad panel on the camera side and a thin rim strip on the right.
vec3 env_light(vec3 p, vec3 r, float rough) {
    float b = 0.1 + rough * 0.7;
    // a mostly neutral studio: coloured metals keep their own hue
    const vec3 lum = vec3(0.2126, 0.7152, 0.0722);
    vec3 sky = mix(vec3(dot(sky_color.rgb, lum)), sky_color.rgb, 0.35);
    vec3 ground = mix(vec3(dot(ground_color.rgb, lum)), ground_color.rgb, 0.5);
    vec3 horizon = mix(ground, sky, 0.6) * 1.6;
    vec3 c = mix(horizon, sky * 2.6, smoothstep(-0.1, 0.8 + b, r.y));
    c = mix(c, ground * 0.5, smoothstep(0.0, 0.3 + b, -r.y));
    float gloss = 1.0 - rough;
    float box = smoothstep(0.72 - 0.4 * rough, 0.95 - 0.25 * rough, dot(r, -key_dir.xyz));
    c += key_color.rgb * box * (0.35 + 0.6 * gloss * gloss);
    // camera-side panel at a finite distance: flat faces get a gentle gradient
    vec3 panel_pos = eye_pos.xyz + vec3(-2.0, 3.0, 1.0);
    float panel = smoothstep(0.2 - 0.3 * rough, 0.97, dot(r, normalize(panel_pos - p)));
    c += sky * panel * (1.0 + 1.6 * gloss);
    float rim = smoothstep(0.86 - 0.35 * rough, 0.97, dot(r, normalize(vec3(1.0, 0.25, -0.15))));
    c += fill_color.rgb * rim * 1.6 * gloss;
    return c;
}

// Split-sum environment BRDF approximation (Karis, mobile).
vec2 env_brdf(float nov, float rough) {
    vec4 r = rough * vec4(-1.0, -0.0275, -0.572, 0.022) + vec4(1.0, 0.0425, 1.04, -0.04);
    float a004 = min(r.x * r.x, exp2(-9.28 * nov)) * r.x + r.y;
    return vec2(-1.04, 1.04) * a004 + r.zw;
}

// GGX / Smith-Schlick / Schlick-Fresnel. Accumulates diffuse irradiance (times (1-F)/PI,
// multiply by the diffuse colour later) and specular radiance separately.
void direct(vec3 n, vec3 v, vec3 l, vec3 radiance, float a, vec3 f0, inout vec3 dsum, inout vec3 ssum) {
    float nol = dot(n, l);
    if (nol <= 0.0) {
        return;
    }
    vec3 h = normalize(l + v);
    float nov = max(dot(n, v), 1e-4);
    float noh = max(dot(n, h), 0.0);
    float voh = max(dot(v, h), 0.0);
    float a2 = a * a;
    float d = noh * noh * (a2 - 1.0) + 1.0;
    float dist = a2 / (PI * d * d);
    float k = a * 0.5;
    float vis = 1.0 / ((nol * (1.0 - k) + k) * (nov * (1.0 - k) + k) * 4.0);
    vec3 f = f0 + (vec3(1.0) - f0) * pow(1.0 - voh, 5.0);
    dsum += (vec3(1.0) - f) * radiance * (nol / PI);
    ssum += min(dist * vis, 60.0) * f * radiance * nol;
}

void lights(vec3 p, vec3 n, vec3 v, float a, vec3 f0, float sh, inout vec3 dsum, inout vec3 ssum) {
    direct(n, v, -key_dir.xyz, key_color.rgb * sh, a, f0, dsum, ssum);
    direct(n, v, -fill_dir.xyz, fill_color.rgb, a, f0, dsum, ssum);
    for (int i = 0; i < 4; i++) {
        if (float(i) >= misc.x) {
            break;
        }
        vec3 d = point_pos[i].xyz - p;
        float dist = max(length(d), 1e-4);
        float x = dist / point_pos[i].w;
        float fall = clamp(1.0 - x * x * x * x, 0.0, 1.0);
        float att = fall * fall / (dist * dist + 1.0);
        direct(n, v, d / dist, point_color[i].rgb * att, a, f0, dsum, ssum);
    }
}

// Derivative-based bump mapping (Mikkelsen 2010): perturb n by the screen-space gradient of
// the height field h (metres) over the surface p.
vec3 bump(vec3 p, vec3 n, float h) {
    vec3 dpdx = dFdx(p);
    vec3 dpdy = dFdy(p);
    float dhdx = dFdx(h);
    float dhdy = dFdy(h);
    vec3 r1 = cross(dpdy, n);
    vec3 r2 = cross(n, dpdx);
    float det = dot(dpdx, r1);
    if (abs(det) < 1e-14) {
        return n;
    }
    vec3 grad = sign(det) * (dhdx * r1 + dhdy * r2);
    return normalize(abs(det) * n - grad);
}

// Khronos PBR Neutral tone mapper: keeps base colours faithful, compresses highlights.
vec3 tonemap(vec3 c) {
    float x = min(c.r, min(c.g, c.b));
    float offset = x < 0.08 ? x - 6.25 * x * x : 0.04;
    c -= offset;
    float peak = max(c.r, max(c.g, c.b));
    const float start = 0.76;
    if (peak < start) {
        return c;
    }
    const float d = 1.0 - start;
    float new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    float g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
    return mix(c, vec3(new_peak), g);
}

vec3 to_srgb(vec3 c) {
    c = clamp(c, 0.0, 1.0);
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), c));
}

// Exposure, tone map, vignette, sRGB encode and dither.
vec4 finish(vec3 col, float alpha) {
    col = tonemap(max(col, vec3(0.0)) * sky_color.w);
    vec2 uv = gl_FragCoord.xy * misc.zw * 2.0 - 1.0;
    col *= 1.0 - misc.y * smoothstep(0.45, 1.5, length(uv));
    vec3 s = to_srgb(col);
    s += (hash12(gl_FragCoord.xy) - 0.5) / 255.0;
    return vec4(s, alpha);
}
@end

// ---------------------------------------------------------------- lit instanced meshes
@vs vs_lit
@include_block vs_frame_ub
in vec3 pos;
in vec3 nrm;
in vec4 inst_m0;
in vec4 inst_m1;
in vec4 inst_m2;
in vec4 inst_tint;
in vec4 inst_extra;

out vec3 v_wpos;
out vec3 v_wnrm;
out vec3 v_opos;
out vec3 v_onrm;
out vec4 v_tint;
out vec4 v_shadow;
out vec2 v_seed_flip;

void main() {
    vec4 p = vec4(pos, 1.0);
    vec3 w = vec3(dot(inst_m0, p), dot(inst_m1, p), dot(inst_m2, p));
    vec3 s = inst_extra.xyz;
    // inverse-transpose of (R * S) applied as (R * S) * (n / s^2)
    vec3 ln = nrm / (s * s);
    vec3 wn = normalize(vec3(dot(inst_m0.xyz, ln), dot(inst_m1.xyz, ln), dot(inst_m2.xyz, ln)));
    v_wpos = w;
    v_wnrm = wn;
    v_opos = pos * s;
    v_onrm = nrm / s;
    v_tint = inst_tint;
    v_seed_flip = vec2(inst_extra.w, s.x * s.y * s.z < 0.0 ? -1.0 : 1.0);
    v_shadow = shadow_mat * vec4(w + wn * vs_misc.x, 1.0);
    gl_Position = view_proj * vec4(w, 1.0);
}
@end

@fs fs_lit
@include_block fs_common
layout(binding=2) uniform fs_material {
    vec4 m_base;   // linear rgb, a = opacity
    vec4 m_color2; // linear rgb, a = pattern strength
    vec4 m_surf;   // roughness, metallic, pattern scale, seed
    vec4 m_flags;  // wear, pattern id, transparent, radial brushing
};

in vec3 v_wpos;
in vec3 v_wnrm;
in vec3 v_opos;
in vec3 v_onrm;
in vec4 v_tint;
in vec4 v_shadow;
in vec2 v_seed_flip;

out vec4 frag_color;

struct Surf {
    vec3 albedo;
    float rough;
    float metal;
    float alpha;
    float height;
};

Surf material(vec3 op, vec3 on, float seed, float px) {
    Surf s;
    s.albedo = m_base.rgb;
    s.rough = m_surf.x;
    s.metal = m_surf.y;
    s.alpha = m_base.a;
    s.height = 0.0;
    float k = m_color2.a;
    float sc = m_surf.z;
    float sd = seed + m_surf.w * 1.37;
    vec3 so = vec3(fract(sd * 0.6180339) * 97.0, fract(sd * 0.3772) * 89.0, fract(sd * 0.2113) * 83.0);
    int pat = int(m_flags.y + 0.5);
    if (pat == 1) {
        // brushed metal: fine streaks along local X, or concentric (turned) for radial
        float st;
        float f;
        if (m_flags.w > 0.5) {
            float r = length(op.xy);
            f = 70.0 * sc;
            vec3 q = vec3(r * f, op.x * 0.6 * sc, op.y * 0.6 * sc + op.z * 8.0 * sc) + so;
            st = vnoise(q) * 0.6 + vnoise(q * vec3(2.3, 1.7, 1.7) + 5.0) * 0.4;
        } else {
            f = 70.0 * sc;
            vec3 q = vec3(op.x * 1.5 * sc, op.y * f, op.z * f) + so;
            st = vnoise(q) * 0.6 + vnoise(q * vec3(1.3, 2.3, 2.3) + 5.0) * 0.4;
        }
        // streaks show on faces the tool swept (turned faces for radial, not end faces for linear)
        float face = m_flags.w > 0.5 ? abs(on.z) : 1.0 - abs(on.x);
        float dt = detail(px, f) * mix(0.25, 1.0, face);
        float d = (st - 0.5) * k * dt;
        s.albedo *= 1.0 + d * 0.32;
        s.rough = clamp(s.rough * (1.0 + d * 0.8) + (1.0 - dt) * 0.03 * k, 0.04, 1.0);
        s.height = st * 0.00018 * k * dt;
    } else if (pat == 2) {
        // cast iron: mottled, pitted, rough
        float f = 6.0 * sc;
        float n = fbm(op * f + so);
        float pf = 45.0 * sc;
        float pits = smoothstep(0.7, 0.82, vnoise(op * pf + so.zxy)) * detail(px, pf);
        float mott = (n - 0.5) * k;
        s.albedo *= 1.0 + mott * 0.7 - pits * 0.35;
        s.rough = clamp(s.rough + mott * 0.25 + pits * 0.15, 0.05, 1.0);
        s.height = (n * 0.004 * detail(px, f * 4.0) - pits * 0.0005) * k;
    } else if (pat == 3) {
        // enamel paint over metal; `wear` exposes color2 bare metal in chips
        float wear = m_flags.x;
        float n = fbm(op * 4.5 * sc + so);
        float t = 0.74 - wear * 0.4;
        float chip = wear > 0.001 ? smoothstep(t - 0.012, t + 0.012, n) : 0.0;
        float pf = 80.0 * sc;
        float peel = vnoise(op * pf + so) * detail(px, pf);
        s.albedo = mix(s.albedo * (0.97 + 0.06 * peel * k), m_color2.rgb, chip);
        s.metal = mix(s.metal, 1.0, chip);
        s.rough = mix(s.rough, 0.36, chip);
        s.height = peel * 0.00012 * k - chip * 0.0006;
    } else if (pat == 4) {
        // wood: growth rings around local X with warped grain
        vec3 w = op * sc;
        float warp = fbm(w * vec3(0.6, 2.5, 2.5) + so);
        float d = length(w.yz + vec2(0.37, -0.21) + so.xy * 0.01) * 16.0 + warp * 3.0;
        float ring = fract(d);
        float band = smoothstep(0.0, 0.25, ring) * (1.0 - smoothstep(0.5, 1.0, ring));
        band = mix(0.5, band, detail(px, 16.0 * sc));
        float gf = 90.0 * sc;
        float grain = vnoise(w * vec3(2.0, gf, gf) + so) * detail(px, gf);
        float tt = clamp(band * 0.8 + grain * 0.35, 0.0, 1.0);
        s.albedo = mix(m_color2.rgb, s.albedo, mix(1.0, 0.3 + 0.7 * tt, k));
        s.rough = clamp(s.rough + (0.5 - tt) * 0.15, 0.05, 1.0);
        s.height = grain * 0.00015;
    } else if (pat == 5) {
        // rubber: fine speckle, soft blotches
        float sf = 120.0 * sc;
        float sp = vnoise(op * sf + so) * detail(px, sf);
        float bl = fbm(op * 5.0 * sc + so);
        s.albedo *= 0.9 + 0.2 * bl * k;
        s.rough = clamp(s.rough + (sp - 0.5) * 0.12 * k, 0.3, 1.0);
        s.height = sp * 0.00015 * k;
    } else if (pat == 7) {
        // fallback checker (unknown material)
        vec3 c = floor(op * 6.0 * sc);
        float ch = mod(c.x + c.y + c.z, 2.0);
        s.albedo = mix(s.albedo, s.albedo * 0.08, ch);
    } else if (pat == 0) {
        float n = fbm(op * 3.0 * sc + so);
        s.albedo *= 1.0 + (n - 0.5) * 0.1 * k;
        s.rough = clamp(s.rough * (1.0 + (n - 0.5) * 0.35 * k), 0.04, 1.0);
    }
    return s;
}

void main() {
    float px = length(fwidth(v_opos));
    vec3 n = normalize(v_wnrm);
    bool front = gl_FrontFacing == (v_seed_flip.y > 0.0);
    if (!front) {
        n = -n;
    }
    vec3 v = normalize(eye_pos.xyz - v_wpos);
    Surf s = material(v_opos, normalize(v_onrm), v_seed_flip.x, px);
    s.albedo *= v_tint.rgb;
    s.alpha *= v_tint.a;
    n = bump(v_wpos, n, s.height);

    float a = max(s.rough * s.rough, 0.003);
    vec3 f0 = mix(vec3(0.04), s.albedo, s.metal);
    vec3 diff = s.albedo * (1.0 - s.metal);
    float sh = shadow_factor(v_shadow);
    vec3 dsum = vec3(0.0);
    vec3 ssum = vec3(0.0);
    lights(v_wpos, n, v, a, f0, sh, dsum, ssum);
    float nov = max(dot(n, v), 1e-4);
    vec3 amb = mix(ground_color.rgb, sky_color.rgb, n.y * 0.5 + 0.5) * mix(0.7, 1.0, sh);
    vec2 ab = env_brdf(nov, s.rough);
    vec3 spec_env = env_light(v_wpos, reflect(-v, n), s.rough) * (f0 * ab.x + ab.y) * mix(0.55, 1.0, sh);
    vec3 dcol = diff * (dsum + amb);
    vec3 scol = ssum + spec_env;
    if (int(m_flags.y + 0.5) == 6) {
        dcol *= 0.3; // glass: mostly transmission + reflection, little diffuse
    }
    if (m_flags.z > 0.5) {
        float fres = pow(1.0 - nov, 5.0);
        float alpha = clamp(s.alpha + (1.0 - s.alpha) * fres, 0.0, 1.0);
        frag_color = finish(dcol * s.alpha + scol, alpha);
    } else {
        frag_color = finish(dcol + scol, 1.0);
    }
}
@end

@program lit vs_lit fs_lit

// ---------------------------------------------------------------- backdrop (cyclorama wall)
@vs vs_backdrop
@include_block vs_frame_ub
out vec3 v_wpos;
out vec4 v_shadow;

void main() {
    int i = gl_VertexIndex;
    float x = (i == 1 || i == 2 || i == 4) ? 1.0 : 0.0;
    float y = (i == 2 || i == 4 || i == 5) ? 1.0 : 0.0;
    vec3 w = vec3(mix(backdrop_rect.x, backdrop_rect.z, x), mix(backdrop_rect.y, backdrop_rect.w, y), vs_misc.y);
    v_wpos = w;
    v_shadow = shadow_mat * vec4(w + vec3(0.0, 0.0, vs_misc.x), 1.0);
    gl_Position = view_proj * vec4(w, 1.0);
}
@end

@fs fs_backdrop
@include_block fs_common
layout(binding=3) uniform fs_backdrop_params {
    vec4 bd_color; // linear rgb, w = grid on
    vec4 bd_grid;  // x = grid spacing (m), y = major line every N cells
};

in vec3 v_wpos;
in vec4 v_shadow;
out vec4 frag_color;

float grid_line(vec2 g, float width) {
    vec2 fw = max(fwidth(g), vec2(1e-6));
    vec2 d = abs(fract(g - 0.5) - 0.5) / fw;
    return 1.0 - smoothstep(width * 0.5, width * 0.5 + 1.0, min(d.x, d.y));
}

void main() {
    vec3 n = vec3(0.0, 0.0, 1.0);
    vec3 v = normalize(eye_pos.xyz - v_wpos);
    vec3 albedo = bd_color.rgb;
    if (bd_color.w > 0.5) {
        vec2 g = v_wpos.xy / bd_grid.x;
        float density = max(fwidth(g).x, fwidth(g).y);
        float minor = grid_line(g, 1.0) * (1.0 - smoothstep(0.08, 0.3, density));
        vec2 gm = g / bd_grid.y;
        float major = grid_line(gm, 1.2) * (1.0 - smoothstep(0.08, 0.3, density * 0.1 * bd_grid.y));
        albedo *= 1.0 - 0.09 * minor - 0.16 * major;
    }
    float sh = shadow_factor(v_shadow);
    vec3 dsum = vec3(0.0);
    vec3 ssum = vec3(0.0);
    vec3 f0 = vec3(0.035);
    lights(v_wpos, n, v, 0.6, f0, sh, dsum, ssum);
    vec3 amb = mix(ground_color.rgb, sky_color.rgb, 0.5) * mix(0.8, 1.0, sh);
    frag_color = finish(albedo * (dsum + amb) + ssum * 0.5, 1.0);
}
@end

@program backdrop vs_backdrop fs_backdrop

// ---------------------------------------------------------------- shadow map (depth only)
@vs vs_shadow
@include_block vs_frame_ub
in vec3 pos;
in vec4 inst_m0;
in vec4 inst_m1;
in vec4 inst_m2;

void main() {
    vec4 p = vec4(pos, 1.0);
    vec3 w = vec3(dot(inst_m0, p), dot(inst_m1, p), dot(inst_m2, p));
    gl_Position = view_proj * vec4(w, 1.0);
}
@end

@fs fs_shadow
void main() {
}
@end

@program shadow vs_shadow fs_shadow

// ---------------------------------------------------------------- debug lines (sRGB colours)
@vs vs_lines
@include_block vs_frame_ub
in vec3 lpos;
in vec4 lcolor;
out vec4 v_color;

void main() {
    v_color = lcolor;
    gl_Position = view_proj * vec4(lpos, 1.0);
}
@end

@fs fs_lines
in vec4 v_color;
out vec4 frag_color;

void main() {
    frag_color = v_color;
}
@end

@program lines vs_lines fs_lines

// ---------------------------------------------------------------------------------------- ui
// gv_ui draw lists: 2D triangles in points (top-left origin), straight-alpha colours as
// authored (the framebuffer holds sRGB-encoded values, as fs_lit writes them).
@vs vs_ui
layout(binding=0) uniform vs_ui_params {
    vec4 ui_xform; // clip.xy = upos * ui_xform.xy + ui_xform.zw
};
in vec2 upos;
in vec2 uuv;
in vec4 ucolor;
out vec2 v_uv;
out vec4 v_ucolor;

void main() {
    v_uv = uuv;
    v_ucolor = ucolor;
    gl_Position = vec4(upos * ui_xform.xy + ui_xform.zw, 0.0, 1.0);
}
@end

@fs fs_ui
layout(binding=0) uniform texture2D ui_tex;
layout(binding=0) uniform sampler ui_smp;
in vec2 v_uv;
in vec4 v_ucolor;
out vec4 frag_color;

void main() {
    frag_color = v_ucolor * texture(sampler2D(ui_tex, ui_smp), v_uv);
}
@end

@program ui vs_ui fs_ui
