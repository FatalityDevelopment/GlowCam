// Fills the shapes from the face map. Red is lips, green the open eyes, blue the inside
// of the mouth.
struct Out {
    @builtin(position) pos: vec4f,
    @location(0) what: vec4f,
}

@vertex
fn vs(@location(0) at: vec2f, @location(1) what: vec4f) -> Out {
    return Out(vec4f(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), what);
}

@fragment
fn fs(in: Out) -> @location(0) vec4f {
    return in.what;
}
