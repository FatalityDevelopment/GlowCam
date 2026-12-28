struct Settings {
    face: vec4f,    // centre x, centre y, radius x, radius y (0..1 of the picture)
    skin: vec4f,    // Cb, Cr, how present the face is, how much pore detail to keep
    look: vec4f,    // smoothing, face light, warmth, contrast
    extra: vec4f,   // glow, before/after split (0 = off), mirror, show mask
    texel: vec4f,   // 1/width, 1/height
    eyes: vec4f,    // left eye, right eye
    mouth: vec4f,   // left corner, right corner
    fix: vec4f,     // eyes, teeth, spots, tan
    nose: vec4f,    // tip x, tip y, brightness of the skin
    back: vec4f,    // 0 as it is, 1 blurred, 2 colour, 3 picture; then blur strength
    back_colour: vec4f, // and how much the picture was brightened
    view: vec4f,        // the part that is shown: left, top, size; then how much grain to remove
    light: vec4f,       // red, green and blue times this, then to this power
    makeup: vec4f,      // is there an earlier picture, is there a face map, lipstick, blush
    lip_colour: vec4f,  // then how much to enlarge the eyes
    blush_colour: vec4f, // then how much to slim the face
    iris_colour: vec4f, // then how strong
    cheeks: vec4f,      // left, right
    irises: vec4f,      // left, right
    shape: vec4f,       // middle between the ears; half the face's width and its height, in pixels
    sizes: vec4f,       // radius of an iris in pixels
}

@group(0) @binding(0) var<uniform> s: Settings;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var soft: texture_2d<f32>;
@group(0) @binding(4) var wide: texture_2d<f32>;
@group(0) @binding(5) var person: texture_2d<f32>;
@group(0) @binding(6) var blurred: texture_2d<f32>;
@group(0) @binding(7) var backdrop: texture_2d<f32>;
@group(0) @binding(8) var before: texture_2d<f32>;
@group(0) @binding(9) var paint: texture_2d<f32>;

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

// Grain changes from picture to picture and the room does not. Where nothing has moved, each picture
// is mixed with the ones before it. Movement is judged on a small patch, so grain is not taken for it.
@fragment
fn calm(in: Out) -> @location(0) vec4f {
    let now = textureSampleLevel(src, samp, in.uv, 0.0).rgb;
    if s.makeup.x < 0.5 || s.view.w <= 0.0 { return vec4f(now, 1.0); }
    // A brightened picture has more grain, in larger clumps.
    let rough = 1.0 + s.back_colour.w;
    var moved = vec3f(0.0);
    for (var y = -1.0; y <= 1.0; y += 1.0) {
        for (var x = -1.0; x <= 1.0; x += 1.0) {
            let at = in.uv + vec2f(x, y) * s.texel.xy * 1.5 * rough;
            moved += textureSampleLevel(src, samp, at, 0.0).rgb - textureSampleLevel(before, samp, at, 0.0).rgb;
        }
    }
    let d = abs(moved) / 9.0;
    let still = 1.0 - smoothstep(0.016 * rough, 0.05 * rough, max(d.r, max(d.g, d.b)));
    let was = textureSampleLevel(before, samp, in.uv, 0.0).rgb;
    return vec4f(mix(now, was, still * s.view.w * 0.85), 1.0);
}

@fragment
fn relight(in: Out) -> @location(0) vec4f {
    let c = clamp(textureSampleLevel(src, samp, in.uv, 0.0).rgb * s.light.rgb, vec3f(0.0), vec3f(1.0));
    return vec4f(select(pow(c, vec3f(s.light.a)), c, s.light.a == 1.0), 1.0);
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

// Brown hair can have the same tint as skin, but it is much darker.
fn not_hair(colour: vec3f) -> f32 {
    return smoothstep(0.28, 0.5, luma(colour) / max(s.nose.z, 0.05));
}

fn skin_area(uv: vec2f, colour: vec3f) -> f32 {
    let away = length((chroma(colour) - s.skin.xy) * vec2f(1.0, 1.2));
    return face_area(uv) * (1.0 - smoothstep(0.035, 0.085, away)) * not_hair(colour);
}

// How far a point is from a feature, in its own size, following the tilt of the head.
// 1 is the edge of an oval with these radii, given as a share of the feature's length.
fn oval(uv: vec2f, centre: vec2f, a: vec2f, b: vec2f, radii: vec2f) -> f32 {
    let along = (b - a) / s.texel.xy;
    let size = max(length(along), 1.0);
    let x = along / size;
    let p = (uv - centre) / s.texel.xy;
    return length(vec2f(dot(p, x), dot(p, vec2f(-x.y, x.x))) / (radii * size));
}

fn eye_area(uv: vec2f, radii: vec2f, up: f32) -> f32 {
    let across = (s.eyes.zw - s.eyes.xy) / s.texel.xy;
    let lift = vec2f(across.y, -across.x) * up * s.texel.xy;
    let d = min(oval(uv, s.eyes.xy + lift, s.eyes.xy, s.eyes.zw, radii),
        oval(uv, s.eyes.zw + lift, s.eyes.xy, s.eyes.zw, radii));
    return (1.0 - smoothstep(0.75, 1.1, d)) * s.skin.z;
}

fn mouth_area(uv: vec2f, radii: vec2f) -> f32 {
    let d = oval(uv, (s.mouth.xy + s.mouth.zw) * 0.5, s.mouth.xy, s.mouth.zw, radii);
    return (1.0 - smoothstep(0.75, 1.1, d)) * s.skin.z;
}

// A tan deepens the shadows and midtones most, and blue more than red. Highlights stay bright, so
// the skin keeps its shine. Neck, ears and hands count too, or the face would look like a mask.
fn tanned(c: vec3f, uv: vec2f, original: vec3f, usual: vec3f, features: f32) -> vec3f {
    // The soft picture keeps grain out of this, and the sharp one keeps a pale line off the edges.
    let away = min(length((chroma(usual) - s.skin.xy) * vec2f(1.0, 1.2)),
        length((chroma(original) - s.skin.xy) * vec2f(1.0, 1.2)));
    let bare = (1.0 - smoothstep(0.045, 0.095, away)) * not_hair(usual) * (1.0 - features) * s.skin.z
        * smoothstep(0.15, 0.6, textureSampleLevel(person, samp, uv, 0.0).r);
    let deep = pow(clamp(c, vec3f(0.0), vec3f(1.0)), vec3f(1.4, 1.46, 1.5));
    return mix(c, deep, bare * s.fix.w);
}

// Skin colour averaged over a patch bigger than a spot. Only skin counts, so hair and eyes do not
// leak in. The share that was skin is kept in alpha.
fn patch_blur(uv: vec2f, dir: vec2f, first: bool) -> vec4f {
    let step = s.face.z / s.texel.x * 0.022;
    var sum = vec4f(0.0);
    for (var i = -8; i <= 8; i++) {
        let at = uv + dir * s.texel.xy * step * f32(i);
        var c = textureSampleLevel(src, samp, at, 0.0);
        if first {
            let w = skin_area(at, c.rgb);
            c = vec4f(c.rgb * w, w);
        }
        sum += c * exp(-f32(i * i) / 24.0);
    }
    return sum / 8.6;
}

@fragment
fn wide_h(in: Out) -> @location(0) vec4f {
    return patch_blur(in.uv, vec2f(1.0, 0.0), true);
}

@fragment
fn wide_v(in: Out) -> @location(0) vec4f {
    return patch_blur(in.uv, vec2f(0.0, 1.0), false);
}

// Blurs the background only: the person is left out, so no halo of them spreads behind.
fn back_blur(uv: vec2f, dir: vec2f, first: bool) -> vec4f {
    let step = mix(1.0, 7.0, s.back.y) / (s.texel.y * 720.0);
    var sum = vec4f(0.0);
    for (var i = -12; i <= 12; i++) {
        let at = uv + dir * s.texel.xy * step * f32(i);
        var c = textureSampleLevel(src, samp, at, 0.0);
        if first {
            let w = 1.0 - smoothstep(0.05, 0.5, textureSampleLevel(person, samp, at, 0.0).r) * 0.999;
            c = vec4f(c.rgb * w, w);
        }
        sum += c * exp(-f32(i * i) / 60.0);
    }
    return sum / 13.7;
}

@fragment
fn back_h(in: Out) -> @location(0) vec4f {
    return back_blur(in.uv, vec2f(1.0, 0.0), true);
}

@fragment
fn back_v(in: Out) -> @location(0) vec4f {
    return back_blur(in.uv, vec2f(0.0, 1.0), false);
}

// The person outline is coarse, so it is redrawn from the picture. Around each pixel it takes the
// usual colour of the person and of the background. Where the outline is unsure, the pixel's own
// colour says how much of each it is, which brings out strands of hair.
// Returns how much is person, and in rgb what to add to remove the old background's tint.
fn cut(uv: vec2f, colour: vec3f) -> vec4f {
    let step = 0.8 / vec2f(textureDimensions(person));
    var sum = 0.0;
    var total = 0.0;
    var plain = 0.0;
    var plain_total = 0.0;
    var front = vec4f(0.0);
    var behind = vec4f(0.0);
    for (var y = -3; y <= 3; y++) {
        for (var x = -3; x <= 3; x++) {
            let at = uv + vec2f(f32(x), f32(y)) * step;
            let there = textureSampleLevel(soft, samp, at, 0.0).rgb;
            let m = textureSampleLevel(person, samp, at, 0.0).r;
            let d = there - colour;
            let near = exp(-f32(x * x + y * y) / 7.0);
            let alike = near * (exp(-dot(d, d) / 0.012) + 0.002);
            sum += m * alike;
            total += alike;
            plain += m * near;
            plain_total += near;
            front += vec4f(there, 1.0) * smoothstep(0.7, 0.98, m) * near;
            behind += vec4f(there, 1.0) * (1.0 - smoothstep(0.02, 0.3, m)) * near;
        }
    }
    let guess = smoothstep(0.35, 0.75, sum / total);
    if front.a < 0.02 || behind.a < 0.02 { return vec4f(vec3f(0.0), guess); }

    let f = front.rgb / front.a;
    let b = behind.rgb / behind.a;
    let gap = f - b;
    let coverage = plain / plain_total;
    // Kept near the outline, or a dark shelf behind dark hair would count as hair.
    let measured = clamp(smoothstep(0.1, 0.9, dot(colour - b, gap) / max(dot(gap, gap), 0.0001)),
        coverage * 2.2 - 1.2, coverage * 2.2);
    let unsure = smoothstep(0.03, 0.2, coverage) * (1.0 - smoothstep(0.8, 0.97, coverage));
    let distinct = smoothstep(0.02, 0.12, dot(gap, gap));
    let here = mix(guess, measured, unsure * distinct);
    let tint = (colour - b) * (1.0 - here) / max(here, 0.35) * distinct;
    return vec4f(tint, here);
}

// The filled shapes, with their edges softened.
fn painted(uv: vec2f) -> vec3f {
    var sum = vec3f(0.0);
    for (var y = -1.0; y <= 1.0; y += 1.0) {
        for (var x = -1.0; x <= 1.0; x += 1.0) {
            let near = (2.0 - abs(x)) * (2.0 - abs(y));
            sum += textureSampleLevel(paint, samp, uv + vec2f(x, y) * s.texel.xy * 1.5, 0.0).rgb * near;
        }
    }
    return sum / 16.0 * s.makeup.y;
}

// Where to look in the picture so that eyes come out larger and the jaw narrower.
fn reshape(uv: vec2f) -> vec2f {
    let bigger = s.lip_colour.a * s.makeup.y;
    let slimmer = s.blush_colour.a * s.makeup.y;
    var p = uv / s.texel.xy;
    let left = s.eyes.xy / s.texel.xy;
    let right = s.eyes.zw / s.texel.xy;
    let across = right - left;
    if bigger > 0.0 {
        for (var i = 0; i < 2; i++) {
            let eye = select(right, left, i == 0);
            let d = length(p - eye) / (length(across) * 0.42);
            if d < 1.0 { p = eye + (p - eye) * (1.0 - bigger * 0.2 * (1.0 - d * d) * (1.0 - d * d)); }
        }
    }
    if slimmer > 0.0 {
        let x = across / max(length(across), 1.0);
        let q = p - s.shape.xy / s.texel.xy;
        let a = dot(q, x) / s.shape.z;
        let b = dot(q, vec2f(-x.y, x.x)) / s.shape.w;
        let height = smoothstep(-0.15, 0.25, b) * (1.0 - smoothstep(0.6, 1.0, b));
        p += x * s.shape.z * a * (1.0 - smoothstep(0.9, 1.9, abs(a))) * height * slimmer * 0.12;
    }
    return p * s.texel.xy;
}

// A colour laid over skin or lips, keeping their light and shade.
fn tinted(c: vec3f, colour: vec3f, usual: f32) -> vec3f {
    return clamp(colour * clamp(luma(c) / max(usual, 0.05), 0.3, 1.7), vec3f(0.0), vec3f(1.0));
}

fn made_up(c_in: vec3f, uv: vec2f, shapes: vec3f, cheek: f32) -> vec3f {
    var c = c_in;
    if s.makeup.w > 0.0 {
        let x = normalize((s.eyes.zw - s.eyes.xy) / s.texel.xy + vec2f(0.001, 0.0));
        var blush = 0.0;
        for (var i = 0; i < 2; i++) {
            let q = (uv - select(s.cheeks.zw, s.cheeks.xy, i == 0)) / s.texel.xy / s.shape.z;
            let e = vec2f(dot(q, x) / 0.34, dot(q, vec2f(-x.y, x.x)) / 0.26);
            blush = max(blush, exp(-dot(e, e)));
        }
        c = mix(c, tinted(c, s.blush_colour.rgb, luma(s.blush_colour.rgb)),
            blush * cheek * s.makeup.w * 0.38 * s.makeup.y);
    }
    if s.makeup.z > 0.0 {
        // Lips are a little darker than the skin around them, and their shine stays.
        let shine = smoothstep(1.0, 1.5, luma(c) / max(s.nose.z, 0.05)) * 0.5;
        c = mix(c, tinted(c, s.lip_colour.rgb, s.nose.z * 0.95), shapes.r * s.makeup.z * 0.8 * (1.0 - shine));
    }
    if s.iris_colour.a > 0.0 {
        let r = min(length((uv - s.irises.xy) / s.texel.xy), length((uv - s.irises.zw) / s.texel.xy)) / s.sizes.x;
        let ring = (1.0 - smoothstep(0.85, 1.08, r)) * smoothstep(0.14, 0.3, r) * shapes.g;
        let glint = smoothstep(0.6, 0.8, luma(c));
        let shade = (0.14 + luma(c) * 1.9) * (1.0 - 0.35 * smoothstep(0.6, 1.0, r));
        c = mix(c, clamp(s.iris_colour.rgb * shade, vec3f(0.0), vec3f(1.0)),
            ring * (1.0 - glint) * s.iris_colour.a * 0.75);
    }
    return c;
}

@fragment
fn finish(in: Out) -> @location(0) vec4f {
    var uv = in.uv;
    if s.extra.z > 0.5 { uv.x = 1.0 - uv.x; }
    uv = s.view.xy + uv * s.view.z;
    let plain = uv;
    uv = reshape(uv);
    let original = textureSampleLevel(src, samp, uv, 0.0).rgb;
    let base = textureSampleLevel(soft, samp, uv, 0.0).rgb;

    // The finest detail (pores, lashes) goes back on top so skin does not look like plastic.
    let t = s.texel.xy;
    let near = (textureSampleLevel(src, samp, uv + t * vec2f(1.0, 1.0), 0.0).rgb
        + textureSampleLevel(src, samp, uv + t * vec2f(-1.0, 1.0), 0.0).rgb
        + textureSampleLevel(src, samp, uv + t * vec2f(1.0, -1.0), 0.0).rgb
        + textureSampleLevel(src, samp, uv + t * vec2f(-1.0, -1.0), 0.0).rgb) * 0.25;
    let detail = original - near;

    let eye = eye_area(uv, vec2f(0.29, 0.18), 0.0);
    // With a face map the shapes are exact. The ovals still keep lashes from being smoothed away.
    let shapes = painted(uv);
    let mapped = s.makeup.y;
    let open_eye = mix(eye, shapes.g, mapped);
    let mouth = mix(mouth_area(uv, vec2f(0.62, 0.34)), max(shapes.r, shapes.b), mapped);
    let skin = skin_area(uv, base) * (1.0 - eye) * (1.0 - mouth * 0.8);
    var c = mix(original, base + detail * s.skin.w, skin * s.look.x);

    // Spots: small places redder or darker than the skin around them. Brows, eyes, nostrils and
    // lips are kept out, and so is anything much darker than a spot.
    let around = textureSampleLevel(wide, samp, uv, 0.0);
    if s.fix.z > 0.0 && around.a > 0.02 {
        let clear = around.rgb / around.a;
        // The soft picture has already half hidden the spot, so it is measured nearer the original.
        let local = mix(near, base, 0.4);
        let darker = luma(clear) - luma(local);
        let redder = chroma(local).y - chroma(clear).y;
        let nostrils = 1.0 - smoothstep(0.7, 1.1,
            oval(uv, s.nose.xy, s.eyes.xy, s.eyes.zw, vec2f(0.32, 0.22)));
        let brows = eye_area(uv, vec2f(0.42, 0.26), 0.2);
        let keep = max(max(nostrils, brows), max(eye, mouth));
        let spot = smoothstep(0.018, 0.045, max(redder * 1.6, darker * 0.8))
            * (1.0 - smoothstep(0.18, 0.28, darker))
            * smoothstep(0.25, 0.6, around.a) * face_area(uv) * (1.0 - keep);
        // Little of the detail returns here, or the spot's outline would stay as a ring.
        c = mix(c, clear + detail * s.skin.w * 0.25, spot * s.fix.z);
    }

    // 0 is grey and 1 is this person's skin colour, so whites are found in any light.
    let tone = s.skin.xy - 0.5;
    let skinness = dot(chroma(original) - 0.5, tone) / max(dot(tone, tone), 0.0005);
    if s.fix.x > 0.0 {
        let k = open_eye * s.fix.x;
        let white = (1.0 - smoothstep(0.35, 0.8, skinness)) * smoothstep(0.2, 0.45, luma(base));
        c = mix(c, vec3f(luma(c)), k * white * 0.45);
        c += c * (1.0 - c) * k * white * 0.7 + detail * k;
    }
    if s.fix.y > 0.0 {
        // Teeth are less red than skin, unlike lips, and not dark, unlike the inside of the mouth.
        let paler = s.skin.y - chroma(original).y;
        let tooth = mix(mouth_area(uv, vec2f(0.56, 0.28)), shapes.b, mapped) * smoothstep(0.015, 0.045, paler)
            * smoothstep(0.2, 0.4, luma(original)) * s.fix.y;
        c = mix(c, vec3f(luma(c)), tooth * 0.7);
        c += c * (1.0 - c) * tooth * 0.4;
    }

    // Face light: lifts the midtones and leaves black and white where they are.
    // Only on the face itself, or the wall beside the jaw would glow.
    let away = length(chroma(base) - s.skin.xy);
    let lit = max((1.0 - smoothstep(0.05, 0.11, away)) * not_hair(base), max(eye, mouth));
    let lift = s.look.y * 0.45 * face_area(uv) * lit;
    c += c * (1.0 - c) * lift;
    // Before the makeup, so lipstick keeps the colour that was picked.
    if s.fix.w > 0.0 {
        // Lips deepen along with the skin. Teeth, which are less red, do not.
        let teeth = mix(mouth * smoothstep(0.015, 0.045, s.skin.y - chroma(original).y), shapes.b, mapped);
        c = tanned(c, uv, original, base, max(open_eye, teeth));
    }
    if mapped > 0.0 { c = made_up(c, uv, shapes, face_area(uv) * lit * (1.0 - eye) * (1.0 - mouth)); }

    var here = 1.0;
    if s.back.x > 0.5 {
        let edge = cut(uv, original);
        here = edge.a;
        c = clamp(c + edge.rgb, vec3f(0.0), vec3f(1.0));
        var behind = s.back_colour.rgb;
        if s.back.x < 1.5 {
            let b = textureSampleLevel(blurred, samp, uv, 0.0);
            behind = b.rgb / max(b.a, 0.0001);
        } else if s.back.x > 2.5 {
            // Not mirrored, so writing in the picture stays readable.
            behind = textureSampleLevel(backdrop, samp, in.uv, 0.0).rgb;
        }
        c = mix(behind, c, here);
    }

    // Glow: a little of the soft picture, screened over the bright parts.
    let bloom = base * smoothstep(0.45, 1.0, luma(base)) * s.extra.x * 0.5 * here;
    c = 1.0 - (1.0 - clamp(c, vec3f(0.0), vec3f(1.0))) * (1.0 - bloom);

    c *= vec3f(1.0 + s.look.z * 0.08, 1.0, 1.0 - s.look.z * 0.1);
    c = mix(c, c * c * (3.0 - 2.0 * c), s.look.w);

    if s.extra.w > 0.5 { c = mix(vec3f(luma(original)) * 0.4, vec3f(1.0, 0.35, 0.6), skin); }
    if s.extra.y > 0.0 {
        if in.uv.x < s.extra.y { c = textureSampleLevel(before, samp, plain, 0.0).rgb; }
        if abs(in.uv.x - s.extra.y) < t.x * 1.5 { c = vec3f(1.0); }
    }
    return vec4f(clamp(c, vec3f(0.0), vec3f(1.0)), 1.0);
}

// The picture for other apps: brightness in the top two thirds, then blue and red differences side
// by side at half size, which is the layout cameras use. Black bars keep the shape.
@fragment
fn nv12(in: Out) -> @location(0) vec4f {
    let size = vec2f(1280.0, 720.0);
    let given = vec2f(textureDimensions(src));
    let at = floor(in.pos.xy);
    let light = at.y < size.y;
    let pair = vec2f(floor(at.x / 2.0), at.y - size.y);
    let to = select(pair * 2.0 + 1.0, at + 0.5, light) / size;
    let shape = (given.x / given.y) / (size.x / size.y);
    let uv = (to - 0.5) * vec2f(max(1.0, 1.0 / shape), max(1.0, shape)) + 0.5;
    var c = textureSampleLevel(src, samp, uv, 0.0).rgb;
    if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) { c = vec3f(0.0); }
    let y = dot(c, vec3f(0.2126, 0.7152, 0.0722));
    var v = 16.0 + 219.0 * y;
    if !light {
        v = 128.0 + 224.0 * select((c.r - y) / 1.5748, (c.b - y) / 1.8556, at.x % 2.0 < 0.5);
    }
    return vec4f(v / 255.0, 0.0, 0.0, 1.0);
}
