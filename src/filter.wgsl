struct Settings {
    face: vec4f,    // centre x, centre y, radius x, radius y (0..1 of the picture)
    skin: vec4f,    // Cb, Cr, how present the face is, how much pore detail to keep
    look: vec4f,    // smoothing, face light, warmth, contrast
    extra: vec4f,   // glow, before/after split (0 = off), mirror, show mask
    texel: vec4f,   // 1/width, 1/height
}

@group(0) @binding(0) var<uniform> s: Settings;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var soft: texture_2d<f32>;

struct Out {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Out(vec4f(p * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0), p);
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.299, 0.587, 0.114));
}

fn chroma(c: vec3f) -> vec2f {
    return vec2f(
        0.5 + dot(c, vec3f(-0.168736, -0.331264, 0.5)),
        0.5 + dot(c, vec3f(0.5, -0.418688, -0.081312)),
    );
}

// Blur that stops at edges: pixels that differ a lot from the centre barely count.
fn bilateral(tex: texture_2d<f32>, uv: vec2f, dir: vec2f) -> vec4f {
    let centre = textureSampleLevel(tex, samp, uv, 0.0).rgb;
    // The blur grows with the face, so it looks the same near and far.
    let reach = clamp(s.face.w / s.texel.y / 130.0, 0.75, 3.0);
    var sum = centre;
    var total = 1.0;
    for (var i = 1; i <= 8; i++) {
        let near = exp(-f32(i * i) / 32.0);
        for (var side = -1.0; side <= 1.0; side += 2.0) {
            let at = uv + dir * s.texel.xy * reach * f32(i) * 1.5 * side;
            let c = textureSampleLevel(tex, samp, at, 0.0).rgb;
            let d = c - centre;
            let w = near * exp(-dot(d, d) / 0.018);
            sum += c * w;
            total += w;
        }
    }
    return vec4f(sum / total, 1.0);
}

@fragment
fn blur_h(in: Out) -> @location(0) vec4f {
    return bilateral(src, in.uv, vec2f(1.0, 0.0));
}

@fragment
fn blur_v(in: Out) -> @location(0) vec4f {
    return bilateral(src, in.uv, vec2f(0.0, 1.0));
}

fn face_area(uv: vec2f) -> f32 {
    let d = length((uv - s.face.xy) / max(s.face.zw, vec2f(0.001)));
    return (1.0 - smoothstep(0.8, 1.15, d)) * s.skin.z;
}

fn skin_area(uv: vec2f, colour: vec3f) -> f32 {
    let away = length((chroma(colour) - s.skin.xy) * vec2f(1.0, 1.2));
    return face_area(uv) * (1.0 - smoothstep(0.035, 0.085, away));
}

@fragment
fn finish(in: Out) -> @location(0) vec4f {
    var uv = in.uv;
    if s.extra.z > 0.5 { uv.x = 1.0 - uv.x; }
    let original = textureSampleLevel(src, samp, uv, 0.0).rgb;
    let base = textureSampleLevel(soft, samp, uv, 0.0).rgb;

    // The finest detail (pores, lashes) goes back on top so skin does not look like plastic.
    let t = s.texel.xy;
    let near = (textureSampleLevel(src, samp, uv + t * vec2f(1.0, 1.0), 0.0).rgb
        + textureSampleLevel(src, samp, uv + t * vec2f(-1.0, 1.0), 0.0).rgb
        + textureSampleLevel(src, samp, uv + t * vec2f(1.0, -1.0), 0.0).rgb
        + textureSampleLevel(src, samp, uv + t * vec2f(-1.0, -1.0), 0.0).rgb) * 0.25;
    let detail = original - near;

    let skin = skin_area(uv, base);
    var c = mix(original, base + detail * s.skin.w, skin * s.look.x);

    // Face light: lifts the midtones and leaves black and white where they are.
    let lift = s.look.y * 0.45 * face_area(uv);
    c += c * (1.0 - c) * lift;

    // Glow: a little of the soft picture, screened over the bright parts.
    let bloom = base * smoothstep(0.45, 1.0, luma(base)) * s.extra.x * 0.5;
    c = 1.0 - (1.0 - clamp(c, vec3f(0.0), vec3f(1.0))) * (1.0 - bloom);

    c *= vec3f(1.0 + s.look.z * 0.08, 1.0, 1.0 - s.look.z * 0.1);
    c = mix(c, c * c * (3.0 - 2.0 * c), s.look.w);

    if s.extra.w > 0.5 { c = mix(vec3f(luma(original)) * 0.4, vec3f(1.0, 0.35, 0.6), skin); }
    if s.extra.y > 0.0 {
        if in.uv.x < s.extra.y { c = original; }
        if abs(in.uv.x - s.extra.y) < t.x * 1.5 { c = vec3f(1.0); }
    }
    return vec4f(clamp(c, vec3f(0.0), vec3f(1.0)), 1.0);
}
