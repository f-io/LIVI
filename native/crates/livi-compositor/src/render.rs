// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_output_proto::profile;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::element::Kind as ElementKind;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::texture::TextureRenderElement;
use smithay::backend::renderer::gles::element::TextureShaderElement;
use smithay::backend::renderer::gles::{
    GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName, UniformType, UniformValue,
};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer};
use smithay::utils::{Logical, Physical, Point, Rectangle, Transform};

use crate::state::{BTN_GAP, BTN_W, CalState, Kind, LiviState, TITLEBAR_H};

smithay::backend::renderer::element::render_elements! {
    pub LiviElement<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Deco=MemoryRenderBufferRenderElement<GlesRenderer>,
    Shaded=TextureShaderElement,
    Blurred=TextureRenderElement<GlesTexture>,
}

const CAL_FRAG: &str = r#"
#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
#if defined(GL_FRAGMENT_PRECISION_HIGH)
precision highp float;
#else
precision mediump float;
#endif
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform sampler2D u_table;
uniform vec3 u_size;
uniform vec2 u_texture;
uniform vec3 u_steps;
uniform mat4 u_matrix;
uniform float u_gamma;
uniform float u_contrast;
uniform vec3 u_gain;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
vec3 entry(vec3 i) {
    return texture2D(u_table, (vec2(i.b * u_size.x + i.r, i.g) + 0.5) / u_texture).rgb;
}
vec3 curve(vec3 at, float row) {
    vec3 x = (at + 0.5) / u_texture.x;
    float y = (row + 0.5) / u_texture.y;
    return vec3(
        texture2D(u_table, vec2(x.r, y)).r,
        texture2D(u_table, vec2(x.g, y)).g,
        texture2D(u_table, vec2(x.b, y)).b);
}
vec3 mixed(vec3 c) {
    vec3 at = clamp(c, 0.0, 1.0) * (u_size.x - 1.0);
    vec3 low = min(floor(at), u_size.x - 2.0);
    vec3 t = at - low;
    vec3 first = t.r >= t.g && t.r >= t.b ? vec3(1.0, 0.0, 0.0)
        : t.g >= t.b ? vec3(0.0, 1.0, 0.0) : vec3(0.0, 0.0, 1.0);
    vec3 last = t.b <= t.r && t.b <= t.g ? vec3(0.0, 0.0, 1.0)
        : t.g <= t.r ? vec3(0.0, 1.0, 0.0) : vec3(1.0, 0.0, 0.0);
    float most = dot(first, t);
    float least = dot(last, t);
    float middle = t.r + t.g + t.b - most - least;
    return entry(low) * (1.0 - most)
        + entry(low + first) * (most - middle)
        + entry(low + 1.0 - last) * (middle - least)
        + entry(low + 1.0) * least;
}
vec3 profiled(vec3 c) {
    if (u_steps.x > 0.0) {
        c = curve(floor(c * (u_size.y - 1.0) + 0.5), u_size.x);
    }
    if (u_steps.y > 0.0) {
        c = (u_matrix * vec4(c, 1.0)).rgb;
    } else {
        c = mixed(c);
    }
    if (u_steps.z > 0.0) {
        c = sqrt(clamp(c, 0.0, 1.0)) * (u_size.z - 1.0);
        c = curve(floor(c + 0.5), u_size.x + 1.0);
    }
    return c;
}
void main() {
    vec3 c = texture2D(tex, v_coords).rgb;
    if (u_size.x > 1.0) {
        c = profiled(c);
    }
    c = pow(c, vec3(1.0 / u_gamma));
    c = (c - 0.5) * u_contrast + 0.5;
    c = clamp(c * u_gain, 0.0, 1.0);
    gl_FragColor = vec4(c, 1.0) * alpha;
}
"#;

pub fn cal_program(state: &mut LiviState) -> Option<GlesTexProgram> {
    if let Some(p) = state.cal_program.clone() {
        return Some(p);
    }
    let renderer = state.renderer.as_mut()?;
    match renderer.compile_custom_texture_shader(
        CAL_FRAG,
        &[
            UniformName::new("u_table", UniformType::_1i),
            UniformName::new("u_size", UniformType::_3f),
            UniformName::new("u_texture", UniformType::_2f),
            UniformName::new("u_steps", UniformType::_3f),
            UniformName::new("u_matrix", UniformType::Matrix4x4),
            UniformName::new("u_gamma", UniformType::_1f),
            UniformName::new("u_contrast", UniformType::_1f),
            UniformName::new("u_gain", UniformType::_3f),
        ],
    ) {
        Ok(p) => {
            state.cal_program = Some(p.clone());
            Some(p)
        }
        Err(e) => {
            log::error!("cal shader compile failed: {e}");
            for screen in &mut state.screens {
                screen.cal.active = false;
                screen.profile = None;
            }
            None
        }
    }
}

const BLUR_FRAG: &str = r#"
#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision mediump float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform vec2 u_step;
uniform vec2 u_texel;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
vec3 at(vec2 o) {
    return texture2D(tex, clamp(v_coords + o, u_texel * 0.5, 1.0 - u_texel * 0.5)).rgb;
}
void main() {
    vec3 c = at(vec2(0.0)) * 0.1964825501;
    c += (at(u_step * 1.4117647059) + at(-u_step * 1.4117647059)) * 0.2969069647;
    c += (at(u_step * 3.2941176471) + at(-u_step * 3.2941176471)) * 0.0944703979;
    c += (at(u_step * 5.1764705882) + at(-u_step * 5.1764705882)) * 0.0103813624;
    gl_FragColor = vec4(c, 1.0) * alpha;
}
"#;

const BLUR_TEXELS: i32 = 240;
const BLUR_ROUNDS: usize = 3;

pub struct BlurTex {
    sizes: Vec<(i32, i32)>,
    levels: Vec<GlesTexture>,
    across: GlesTexture,
}

impl BlurTex {
    fn new(renderer: &mut GlesRenderer, first: (i32, i32), down: i32) -> Option<Self> {
        let mut sizes = vec![first];
        let mut at = 2;
        while at < down {
            let (w, h) = sizes[sizes.len() - 1];
            sizes.push(((w + 1) / 2, (h + 1) / 2));
            at *= 2;
        }
        let mut make = |size: (i32, i32)| {
            Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, size.into()).ok()
        };
        let levels = sizes.iter().map(|&s| make(s)).collect::<Option<Vec<_>>>()?;
        let across = make(sizes[sizes.len() - 1])?;
        Some(Self {
            sizes,
            levels,
            across,
        })
    }

    fn last(&self) -> (&GlesTexture, (i32, i32)) {
        let i = self.levels.len() - 1;
        (&self.levels[i], self.sizes[i])
    }
}

fn blur_program(state: &mut LiviState) -> Option<GlesTexProgram> {
    if let Some(p) = state.blur_program.clone() {
        return Some(p);
    }
    let renderer = state.renderer.as_mut()?;
    match renderer.compile_custom_texture_shader(
        BLUR_FRAG,
        &[
            UniformName::new("u_step", UniformType::_2f),
            UniformName::new("u_texel", UniformType::_2f),
        ],
    ) {
        Ok(p) => {
            state.blur_program = Some(p.clone());
            Some(p)
        }
        Err(e) => {
            log::error!("blur shader compile failed: {e}");
            state.blurs = false;
            crate::ctrl::send(state, "blurs 0\n");
            None
        }
    }
}

fn blurred(state: &mut LiviState, screen_idx: usize) -> Option<LiviElement> {
    if !state.blurs {
        return None;
    }
    let screen = &state.screens[screen_idx];
    let band = screen.blur?;
    let sx = screen.x;
    let local = |p: Point<i32, Logical>| Point::<i32, Physical>::from((p.x - sx, p.y));
    let ui = state
        .toplevels
        .iter()
        .find(|t| t.kind == Kind::Ui && t.screen_idx == screen_idx && !t.clear)?;
    let (uw, uh) = surface_size(ui.toplevel.wl_surface());
    let at = local(ui.position);
    let px = |v: f64, of: i32| (v * f64::from(of)).round() as i32;
    let rect = Rectangle::<i32, Physical>::new(
        (at.x + px(band[0], uw), at.y + px(band[1], uh)).into(),
        (px(band[2], uw), px(band[3], uh)).into(),
    );
    if rect.size.w <= 0 || rect.size.h <= 0 {
        return None;
    }
    let down = (uw / BLUR_TEXELS)
        .clamp(2, 32)
        .unsigned_abs()
        .next_power_of_two() as i32;
    let videos: Vec<usize> = state
        .video_order
        .iter()
        .rev()
        .copied()
        .filter(|&vi| {
            state
                .toplevels
                .get(vi)
                .is_some_and(|t| t.kind == Kind::Video && t.screen_idx == screen_idx && t.visible)
        })
        .collect();
    let covered = videos
        .iter()
        .filter_map(|&vi| {
            let t = &state.toplevels[vi];
            let (w, h) = surface_size(t.toplevel.wl_surface());
            let r = Rectangle::<i32, Physical>::new(local(t.position), (w, h).into());
            r.intersection(rect).map(|_| r)
        })
        .reduce(|a, b| a.merge(b))?;
    let margin = 16 * down;
    let mut grown = rect;
    grown.loc -= Point::from((margin, margin));
    grown.size += smithay::utils::Size::from((2 * margin, 2 * margin));
    let region = grown.intersection(covered)?;
    let program = blur_program(state)?;
    let clear = {
        let s = &state.screens[screen_idx];
        let c = if s.has_backdrop_color {
            s.backdrop_color
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
        Color32F::new(c[0], c[1], c[2], c[3])
    };
    let first = ((region.size.w + 1) / 2, (region.size.h + 1) / 2);
    let renderer = state.renderer.as_mut()?;
    let scale = smithay::utils::Scale::from(0.5);
    let mut elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();
    for &vi in &videos {
        let t = &state.toplevels[vi];
        let p = local(t.position) - region.loc;
        elements.extend(render_elements_from_surface_tree(
            renderer,
            t.toplevel.wl_surface(),
            Point::<i32, Physical>::from((p.x / 2, p.y / 2)),
            scale,
            1.0,
            ElementKind::Unspecified,
        ));
    }
    let tex = match state.blur_tex.remove(&screen_idx) {
        Some(t) if t.sizes[0] == first && t.levels.len() == down.trailing_zeros() as usize => t,
        _ => BlurTex::new(renderer, first, down)?,
    };
    let drawn = smear(renderer, &tex, &elements, clear, &program);
    let d = f64::from(down);
    let (_, (lw, lh)) = tex.last();
    let inside = |from: i32, len: i32, of: i32| {
        let a = (f64::from(from) / d).max(0.5);
        let b = (f64::from(from + len) / d).min(f64::from(of) - 0.5);
        (a, (b - a).max(0.0))
    };
    let (src_x, src_w) = inside(rect.loc.x - region.loc.x, rect.size.w, lw);
    let (src_y, src_h) = inside(rect.loc.y - region.loc.y, rect.size.h, lh);
    let src = Rectangle::<f64, Logical>::new((src_x, src_y).into(), (src_w, src_h).into());
    let element = TextureRenderElement::from_static_texture(
        Id::new(),
        renderer.context_id(),
        rect.loc.to_f64(),
        tex.last().0.clone(),
        1,
        Transform::Normal,
        None,
        Some(src),
        Some((rect.size.w, rect.size.h).into()),
        None,
        ElementKind::Unspecified,
    );
    state.blur_tex.insert(screen_idx, tex);
    if let Err(e) = drawn {
        log::error!("blur failed: {e}");
        return None;
    }
    Some(LiviElement::Blurred(element))
}

fn smear(
    renderer: &mut GlesRenderer,
    tex: &BlurTex,
    elements: &[WaylandSurfaceRenderElement<GlesRenderer>],
    clear: Color32F,
    program: &GlesTexProgram,
) -> Result<(), Box<dyn std::error::Error>> {
    let (w, h) = tex.sizes[0];
    let mut first = tex.levels[0].clone();
    {
        let mut tracker = OutputDamageTracker::new((w, h), 0.5, Transform::Normal);
        let mut fb = Bind::<GlesTexture>::bind(renderer, &mut first)?;
        tracker.render_output(renderer, &mut fb, 0, elements, clear)?;
    }
    for i in 1..tex.levels.len() {
        let from = (&tex.levels[i - 1], tex.sizes[i - 1]);
        blit(renderer, from, (&tex.levels[i], tex.sizes[i]), None)?;
    }
    let (last, size) = tex.last();
    let texel = (1.0 / size.0 as f32, 1.0 / size.1 as f32);
    let pass = |step: (f32, f32)| {
        let uniforms = vec![Uniform::new("u_step", step), Uniform::new("u_texel", texel)];
        Some((program, uniforms))
    };
    for _ in 0..BLUR_ROUNDS {
        blit(
            renderer,
            (last, size),
            (&tex.across, size),
            pass((texel.0, 0.0)),
        )?;
        blit(
            renderer,
            (&tex.across, size),
            (last, size),
            pass((0.0, texel.1)),
        )?;
    }
    Ok(())
}

fn blit(
    renderer: &mut GlesRenderer,
    (from, (fw, fh)): (&GlesTexture, (i32, i32)),
    (to, (w, h)): (&GlesTexture, (i32, i32)),
    shader: Option<(&GlesTexProgram, Vec<Uniform<'static>>)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (program, uniforms) = match &shader {
        Some((p, u)) => (Some(*p), u.as_slice()),
        None => (None, &[][..]),
    };
    let mut to = to.clone();
    let mut fb = Bind::<GlesTexture>::bind(renderer, &mut to)?;
    let mut frame = renderer.render(&mut fb, (w, h).into(), Transform::Normal)?;
    let full = Rectangle::<i32, Physical>::new((0, 0).into(), (w, h).into());
    frame.render_texture_from_to(
        from,
        Rectangle::<f64, smithay::utils::Buffer>::from_size((f64::from(fw), f64::from(fh)).into()),
        full,
        &[full],
        &[],
        Transform::Normal,
        1.0,
        program,
        uniforms,
    )?;
    let _ = frame.finish()?;
    Ok(())
}

pub fn surface_size(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) -> (i32, i32) {
    smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
        s.surface_size().map(|sz| (sz.w, sz.h)).unwrap_or((0, 0))
    })
    .unwrap_or((0, 0))
}

pub fn surface_under(
    root: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    local: Point<f64, Logical>,
) -> Option<(
    smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    Point<f64, Logical>,
)> {
    use smithay::wayland::compositor::{TraversalAction, with_surface_tree_downward};
    let found: std::cell::RefCell<Option<(_, Point<f64, Logical>)>> = std::cell::RefCell::new(None);
    with_surface_tree_downward(
        root,
        Point::<i32, Logical>::from((0, 0)),
        |_, states, offset| {
            let mut off = *offset;
            off += states
                .cached_state
                .get::<smithay::wayland::compositor::SubsurfaceCachedState>()
                .current()
                .location;
            TraversalAction::DoChildren(off)
        },
        |surface, states, offset| {
            let mut off = *offset;
            off += states
                .cached_state
                .get::<smithay::wayland::compositor::SubsurfaceCachedState>()
                .current()
                .location;
            let size = states
                .data_map
                .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                .and_then(|d| d.lock().unwrap().surface_size());
            if let Some(size) = size {
                let rect = Rectangle::<f64, Logical>::new(
                    (off.x as f64, off.y as f64).into(),
                    (size.w as f64, size.h as f64).into(),
                );
                if rect.contains(local) {
                    *found.borrow_mut() = Some((
                        surface.clone(),
                        local - Point::from((off.x as f64, off.y as f64)),
                    ));
                }
            }
        },
        |_, _, _| true,
    );
    found.into_inner()
}

fn collect_elements(state: &mut LiviState, screen_idx: usize) -> Vec<LiviElement> {
    let s = &state.screens[screen_idx];
    let (sx, sw, sh) = (s.x, s.width, s.height);
    let fullscreen = s.fullscreen;
    let role = s.role.clone();
    let renderer = state.renderer.as_mut().unwrap();
    let mut elements: Vec<LiviElement> = Vec::new();
    let scale = smithay::utils::Scale::from(1.0);

    let to_local =
        |p: Point<i32, Logical>| Point::<i32, smithay::utils::Physical>::from((p.x - sx, p.y));

    for t in state
        .toplevels
        .iter()
        .filter(|t| t.kind == Kind::Dialog && t.screen_idx == screen_idx)
    {
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                t.toplevel.wl_surface(),
                to_local(t.position),
                scale,
                1.0,
                ElementKind::Unspecified,
            )
            .into_iter()
            .map(LiviElement::Surface),
        );
    }

    if !fullscreen {
        let deco_stale = state
            .host
            .deco
            .get(&screen_idx)
            .map(|d| d.titlebar_w != sw)
            .unwrap_or(true);
        if deco_stale {
            let set = crate::deco::build(&role, sw);
            state.host.deco.insert(screen_idx, set);
        }
        let renderer = state.renderer.as_mut().unwrap();
        if let Some(set) = state.host.deco.get(&screen_idx) {
            let slot = BTN_W + BTN_GAP;
            let items: [(
                &smithay::backend::renderer::element::memory::MemoryRenderBuffer,
                Point<i32, Logical>,
            ); 5] = [
                (&set.btn_close, Point::from((sx + sw - slot, 0))),
                (&set.btn_fs, Point::from((sx + sw - 2 * slot, 0))),
                (&set.btn_min, Point::from((sx + sw - 3 * slot, 0))),
                (&set.title, Point::from((sx + 12, 0))),
                (&set.titlebar, Point::from((sx, 0))),
            ];
            for (buf, pos) in items {
                if let Ok(el) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    to_local(pos).to_f64(),
                    buf,
                    None,
                    None,
                    None,
                    ElementKind::Unspecified,
                ) {
                    elements.push(LiviElement::Deco(el));
                }
            }
        }
    }

    let renderer = state.renderer.as_mut().unwrap();
    for t in state
        .toplevels
        .iter()
        .filter(|t| t.kind == Kind::Ui && t.screen_idx == screen_idx && !t.clear)
    {
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                t.toplevel.wl_surface(),
                to_local(t.position),
                scale,
                1.0,
                ElementKind::Unspecified,
            )
            .into_iter()
            .map(LiviElement::Surface),
        );
    }

    elements.extend(blurred(state, screen_idx));
    let renderer = state.renderer.as_mut().unwrap();
    for &vi in state.video_order.iter().rev() {
        let Some(t) = state.toplevels.get(vi) else {
            continue;
        };
        if t.kind != Kind::Video || t.screen_idx != screen_idx || !t.visible {
            continue;
        }
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                t.toplevel.wl_surface(),
                to_local(t.position),
                scale,
                1.0,
                ElementKind::Unspecified,
            )
            .into_iter()
            .map(LiviElement::Surface),
        );
    }

    let _ = (sh, TITLEBAR_H);
    elements
}

pub struct FrameParts {
    pub elements: Vec<LiviElement>,
    pub clear: Color32F,
    pub cal: Option<GlesTexProgram>,
    pub table: Option<crate::cal::Table>,
    pub uniforms: Vec<Uniform<'static>>,
}

fn profile_table(state: &mut LiviState, screen_idx: usize) -> Option<crate::cal::Table> {
    let screen = &mut state.screens[screen_idx];
    if screen.profile_in_lut() {
        return None;
    }
    let profile = screen.profile.as_mut()?;
    let table = match &profile.source {
        crate::cal::Source::Uploaded(table) => return Some(*table),
        crate::cal::Source::Read(table) => table,
    };
    match crate::cal::upload(state.renderer.as_mut()?, table) {
        Ok(table) => {
            profile.source = crate::cal::Source::Uploaded(table);
            log::info!("{} color profile runs in the shader", screen.role);
            Some(table)
        }
        Err(e) => {
            log::error!("color profile not loaded: {e}");
            screen.profile = None;
            None
        }
    }
}

pub fn frame_parts(state: &mut LiviState, screen_idx: usize) -> FrameParts {
    let backdrop = {
        let s = &state.screens[screen_idx];
        if std::env::var("LIVI_DEBUG_BG").is_ok() {
            [0.55, 0.0, 0.55, 1.0]
        } else if s.has_backdrop_color {
            s.backdrop_color
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    };
    let elements = collect_elements(state, screen_idx);
    let table = profile_table(state, screen_idx);
    let cal = &state.screens[screen_idx].cal;
    let program = if table.is_some() || (cal.active && !cal.in_lut) {
        cal_program(state)
    } else {
        None
    };
    let neutral = CalState::default();
    let cal = Some(&state.screens[screen_idx].cal)
        .filter(|cal| !cal.in_lut)
        .unwrap_or(&neutral);
    let steps = table.map(|t| t.steps);
    let on = |step: bool| if step { 1.0f32 } else { 0.0 };
    let rows = steps.and_then(|s| s.matrix).unwrap_or_default();
    let matrix = std::array::from_fn(|i| rows.get(i % 4).map_or(0.0, |row| row[i / 4]));
    let uniforms = vec![
        Uniform::new("u_table", 1i32),
        Uniform::new(
            "u_steps",
            steps.map_or((0.0, 0.0, 0.0), |s| {
                (on(s.input), on(s.matrix.is_some()), on(s.output))
            }),
        ),
        Uniform::new(
            "u_matrix",
            UniformValue::Matrix4x4 {
                matrices: vec![matrix],
                transpose: false,
            },
        ),
        Uniform::new(
            "u_size",
            table.map_or((0.0, 0.0, 0.0), |_| {
                (
                    profile::POINTS as f32,
                    profile::INPUT_POINTS as f32,
                    profile::OUTPUT_POINTS as f32,
                )
            }),
        ),
        Uniform::new("u_texture", (profile::WIDTH as f32, profile::HEIGHT as f32)),
        Uniform::new("u_gamma", cal.gamma),
        Uniform::new("u_contrast", cal.contrast),
        Uniform::new("u_gain", (cal.gain[0], cal.gain[1], cal.gain[2])),
    ];
    FrameParts {
        elements,
        clear: Color32F::new(backdrop[0], backdrop[1], backdrop[2], backdrop[3]),
        cal: program,
        table,
        uniforms,
    }
}

pub type Damage = Option<Vec<Rectangle<i32, smithay::utils::Physical>>>;

pub fn draw<T>(
    renderer: &mut GlesRenderer,
    target: &mut T,
    tracker: &mut OutputDamageTracker,
    age: usize,
    parts: &FrameParts,
    size: (i32, i32),
    transform: Transform,
) -> Result<(SyncPoint, Damage), Box<dyn std::error::Error>>
where
    GlesRenderer: Bind<T>,
{
    if let Some(program) = parts.cal.as_ref() {
        let sync = render_calibrated(renderer, target, parts, program, size, transform)?;
        return Ok((sync, None));
    }
    let mut fb = renderer.bind(target)?;
    let result = tracker.render_output::<LiviElement, _>(
        renderer,
        &mut fb,
        age,
        &parts.elements,
        parts.clear,
    )?;
    Ok((result.sync, result.damage.cloned()))
}

pub fn render_screen(state: &mut LiviState, screen_idx: usize) {
    if state.drm.is_some() {
        crate::drm::render(state, screen_idx);
        return;
    }
    if state.renderer.is_none() {
        return;
    }
    let Some(w) = state.host.window_for_screen(screen_idx) else {
        return;
    };
    if !w.configured {
        return;
    }
    let (width, height) = (w.width, w.height);
    if width <= 0 || height <= 0 {
        return;
    }
    w.needs_redraw = false;

    let parts = frame_parts(state, screen_idx);
    let mut tracker = OutputDamageTracker::new((width, height), 1.0, Transform::Flipped180);

    let res = {
        let renderer = state.renderer.as_mut().unwrap();
        let hw = state
            .host
            .windows
            .iter_mut()
            .find(|(i, _)| *i == screen_idx)
            .map(|(_, w)| w)
            .unwrap();
        draw(
            renderer,
            &mut hw.egl_surface,
            &mut tracker,
            0,
            &parts,
            (width, height),
            Transform::Flipped180,
        )
    };

    match res {
        Ok((sync, _)) => {
            crate::host::request_frame(state, screen_idx);
            if let Some(w) = state.host.window_for_screen(screen_idx)
                && let Err(e) = w.egl_surface.swap_buffers(None)
            {
                log::error!("swap_buffers failed: {e}");
            }
            if state.syncobj_state.is_some() {
                let _ = sync.wait();
            }
            crate::host::send_frame_callbacks(state);
        }
        Err(e) => log::error!("render failed: {e}"),
    }
}

fn composed(
    renderer: &mut GlesRenderer,
    parts: &FrameParts,
    size: (i32, i32),
) -> Result<GlesTexture, Box<dyn std::error::Error>> {
    let mut tex: GlesTexture =
        Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, size.into())?;
    let mut tracker = OutputDamageTracker::new(size, 1.0, Transform::Normal);
    let mut fb = Bind::<GlesTexture>::bind(renderer, &mut tex)?;
    tracker.render_output::<LiviElement, _>(renderer, &mut fb, 0, &parts.elements, parts.clear)?;
    drop(fb);
    if let Some(table) = parts.table {
        crate::cal::bind(renderer, table.texture)?;
    }
    Ok(tex)
}

pub fn calibrated(
    renderer: &mut GlesRenderer,
    parts: FrameParts,
    size: (i32, i32),
) -> Result<Vec<LiviElement>, Box<dyn std::error::Error>> {
    let Some(program) = parts.cal.clone() else {
        return Ok(parts.elements);
    };
    let tex = composed(renderer, &parts, size)?;
    let texture = TextureRenderElement::from_static_texture(
        Id::new(),
        renderer.context_id(),
        (0.0, 0.0),
        tex,
        1,
        Transform::Normal,
        None,
        None,
        None,
        None,
        ElementKind::Unspecified,
    );
    Ok(vec![LiviElement::Shaded(TextureShaderElement::new(
        texture,
        program,
        parts.uniforms,
    ))])
}

fn render_calibrated<T>(
    renderer: &mut GlesRenderer,
    target: &mut T,
    parts: &FrameParts,
    program: &GlesTexProgram,
    size: (i32, i32),
    transform: Transform,
) -> Result<SyncPoint, Box<dyn std::error::Error>>
where
    GlesRenderer: Bind<T>,
{
    let (w, h) = size;
    let tex = composed(renderer, parts, size)?;
    let mut fb = renderer.bind(target)?;
    let mut frame = renderer.render(&mut fb, smithay::utils::Size::from((w, h)), transform)?;
    let full = Rectangle::<i32, smithay::utils::Physical>::new((0, 0).into(), (w, h).into());
    frame.render_texture_from_to(
        &tex,
        Rectangle::<f64, smithay::utils::Buffer>::new(
            (0.0, 0.0).into(),
            (w as f64, h as f64).into(),
        ),
        full,
        &[full],
        &[],
        Transform::Normal,
        1.0,
        Some(program),
        &parts.uniforms,
    )?;
    Ok(frame.finish()?)
}
