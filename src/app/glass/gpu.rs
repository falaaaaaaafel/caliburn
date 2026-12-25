//! Glass drawn with OpenGL (ES 2 is enough), in Slint's own context just before it draws the window.
//!
//! copy the page → shrink and blur → grow again → `glass.frag`. Everything is done for the stage
//! only, so a pill costs about as much as a tenth of one repaint of the page.

use std::ffi::{CStr, c_void};

use glow::HasContext;
use slint::Image;

use super::{Detail, Page, Palette, Part, Scene, Seen, Stage};
use crate::cef_engine::surface::Frame;

/// Shapes closer than about half of this flow into each other.
pub const MERGE: f32 = 14.0;
/// How far around the stage the page is looked at: the reach of the lens and the blur.
pub const PAD: i32 = 48;

/// How far apart the blur looks, in pixels: more is softer.
const SPREAD: f32 = 1.0;

/// A texture that can be drawn to.
struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    width: i32,
    height: i32,
}

struct Program {
    program: glow::Program,
    at: std::collections::HashMap<&'static str, glow::UniformLocation>,
}

pub struct Painter {
    gl: glow::Context,
    pub is_hardware: bool,
    corners: glow::Buffer,
    /// How `corners` is read, where OpenGL keeps that apart from everything else.
    layout: Option<glow::VertexArray>,
    copy: Program,
    down: Program,
    up: Program,
    glass: Program,
    layers: [Layers; 2],
    /// A page, very small, to read its colours from.
    small: Option<Target>,
    /// The wallpapers seen last. Each keeps its picture, so that no other can have the same address.
    papers: Vec<(Pixels, glow::Texture)>,
}

type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;
/// The one of the page that leaves, of the one that comes, and of the other half.
const PAPERS: usize = 3;

/// What one piece of glass is made of.
#[derive(Default)]
struct Layers {
    /// The page behind the stage, then half, a quarter … of its size.
    levels: Vec<Option<Target>>,
    /// The way back up from the smallest.
    softer: Vec<Option<Target>>,
    picture: Option<Target>,
}

/// What Slint's renderer had set, put back when this goes.
struct Kept<'a> {
    gl: &'a glow::Context,
    framebuffer: Option<glow::Framebuffer>,
    program: Option<glow::Program>,
    buffer: Option<glow::Buffer>,
    texture: Option<glow::Texture>,
    unit: u32,
    viewport: [i32; 4],
    switches: [(u32, bool); 4],
    layout: Option<Option<glow::VertexArray>>,
}

impl<'a> Kept<'a> {
    unsafe fn new(gl: &'a glow::Context) -> Self {
        unsafe {
            let unit = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
            gl.active_texture(glow::TEXTURE0);
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let kept = Self {
                gl,
                framebuffer: gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING),
                program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
                buffer: gl.get_parameter_buffer(glow::ARRAY_BUFFER_BINDING),
                texture: gl.get_parameter_texture(glow::TEXTURE_BINDING_2D),
                unit,
                viewport,
                switches: [glow::BLEND, glow::SCISSOR_TEST, glow::STENCIL_TEST, glow::CULL_FACE].map(|s| (s, gl.is_enabled(s))),
                layout: (gl.version().major >= 3).then(|| gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING)),
            };
            kept.switches.iter().for_each(|(switch, _)| gl.disable(*switch));
            kept
        }
    }
}

impl Drop for Kept<'_> {
    fn drop(&mut self) {
        let gl = self.gl;
        // SAFETY: the context is the one `new` read the state from, and still current.
        unsafe {
            for (switch, on) in self.switches {
                if on { gl.enable(switch) } else { gl.disable(switch) }
            }
            match self.layout {
                Some(layout) => gl.bind_vertex_array(layout),
                None => gl.disable_vertex_attrib_array(0),
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, self.buffer);
            gl.bind_texture(glow::TEXTURE_2D, self.texture);
            gl.active_texture(self.unit);
            gl.use_program(self.program);
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.framebuffer);
            let [x, y, width, height] = self.viewport;
            gl.viewport(x, y, width, height);
        }
    }
}

impl Program {
    unsafe fn new(gl: &glow::Context, fragment: &str, uniforms: &[&'static str]) -> Result<Self, String> {
        unsafe {
            let program = gl.create_program()?;
            for (kind, source) in [(glow::VERTEX_SHADER, include_str!("quad.vert")), (glow::FRAGMENT_SHADER, fragment)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.bind_attrib_location(program, 0, "corner");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            let at = ["target", "place", "source"].iter().chain(uniforms).filter_map(|name| Some((*name, gl.get_uniform_location(program, name)?))).collect();
            Ok(Self { program, at })
        }
    }

    fn get(&self, name: &str) -> Option<&glow::UniformLocation> {
        self.at.get(name)
    }
}

impl Painter {
    /// With Slint's context current.
    pub fn new(get_proc_address: &dyn Fn(&CStr) -> *const c_void) -> Result<Self, String> {
        // SAFETY: the functions belong to the context that is current, and are only called while it is.
        unsafe {
            let gl = glow::Context::from_loader_function_cstr(|name| get_proc_address(name));
            let renderer = gl.get_parameter_string(glow::RENDERER).to_ascii_lowercase();
            let kept = Kept::new(&gl);
            let corners = gl.create_buffer()?;
            let layout = if gl.version().major >= 3 { Some(gl.create_vertex_array()?) } else { None };
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(corners));
            let square: Vec<u8> = [0f32, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0].iter().flat_map(|v| v.to_ne_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &square, glow::STATIC_DRAW);
            let copy = Program::new(&gl, include_str!("copy.frag"), &["image"])?;
            let down = Program::new(&gl, include_str!("down.frag"), &["image", "texel"])?;
            let up = Program::new(&gl, include_str!("up.frag"), &["image", "texel"])?;
            let glass = Program::new(
                &gl,
                include_str!("glass.frag"),
                &["sharp", "soft", "pad", "behind", "shapes", "radii", "scale", "merge", "dark", "surface", "veil", "lens", "tint", "tinted", "hold", "thick"],
            )?;
            drop(kept);
            Ok(Self {
                gl,
                is_hardware: !["llvmpipe", "softpipe", "swrast", "swiftshader"].iter().any(|software| renderer.contains(software)),
                corners,
                layout,
                copy,
                down,
                up,
                glass,
                layers: Default::default(),
                small: None,
                papers: Vec::new(),
            })
        }
    }

    /// The colours of a page.
    pub fn palette(&mut self, page: &Page) -> Option<Palette> {
        let Self { gl, corners, layout, copy, small, .. } = self;
        let Frame::Texture { id, height, .. } = page.frame else { return None };
        // The lowest rows are the page's upper edge.
        const SIDE: i32 = 32;
        const EDGE: i32 = 4;
        let mut pixels = vec![0u8; (SIDE * SIDE * 4) as usize];
        // SAFETY: as in `draw`.
        unsafe {
            let _kept = Kept::new(gl);
            if layout.is_some() {
                gl.bind_vertex_array(*layout);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(*corners));
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
            let target = ready(gl, small, SIDE, SIDE)?;
            begin(gl, target, copy);
            gl.bind_texture(glow::TEXTURE_2D, Some(glow::NativeTexture(id)));
            for (from, rows, part) in [(0, EDGE, 6.0 / height.max(6) as f32), (EDGE, SIDE - EDGE, 1.0)] {
                gl.uniform_4_f32(copy.get("source"), 0.0, 0.0, 1.0, part);
                gl.uniform_4_f32(copy.get("place"), 0.0, from as f32, SIDE as f32, rows as f32);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }
            gl.read_pixels(0, 0, SIDE, SIDE, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
        }
        let (edge, page) = pixels.as_chunks::<4>().0.split_at((SIDE * EDGE) as usize);
        Some(Palette::of(edge, page))
    }

    /// The picture, and what the page behind it looks like if `measure`.
    pub fn draw(&mut self, part: Part, scene: &Scene, stage: Stage, pages: &[&Page], measure: bool) -> Option<(Image, Option<Seen>)> {
        let Self { gl, corners, layout, copy, down, up, glass, layers, papers, .. } = self;
        let Layers { levels, softer, picture } = &mut layers[part as usize];
        // More pixels per centimetre need one more step for the same blur.
        let steps = if scene.scale >= 1.75 { 4 } else { 3 };
        levels.resize_with(steps + 1, || None);
        softer.resize_with(steps, || None);
        let (width, height) = (stage.width + 2 * PAD, stage.height + 2 * PAD);
        // SAFETY: called while Slint renders, so its context is current; the pages' textures are shared
        // with it and live as long as the frames in `pages`.
        unsafe {
            let _kept = Kept::new(gl);
            if layout.is_some() {
                gl.bind_vertex_array(*layout);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(*corners));
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);

            // The page. Each pane goes on beyond its edges as it ends there.
            let backdrop = ready(gl, &mut levels[0], width, height)?;
            begin(gl, backdrop, copy);
            let [r, g, b] = scene.surface;
            gl.clear_color(r, g, b, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            for (index, page) in pages.iter().enumerate() {
                let texture = match &page.frame {
                    Frame::Texture { id, .. } => glow::NativeTexture(*id),
                    Frame::Pixels(pixels) => paper(gl, papers, pixels)?,
                };
                let from = if index == 0 { 0.0 } else { page.left - (stage.x - PAD) as f32 };
                let (left, top) = ((stage.x - PAD) as f32 + from - page.x, (stage.y - PAD) as f32 - page.y);
                let (w, h) = (page.width.max(1.0), page.height.max(1.0));
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.uniform_4_f32(copy.get("source"), left / w, top / h, (width as f32 - from) / w, height as f32 / h);
                gl.uniform_4_f32(copy.get("place"), from, 0.0, width as f32 - from, height as f32);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }

            for step in 0..steps {
                let (before, after) = levels.split_at_mut(step + 1);
                let from = before[step].as_ref()?;
                let to = ready(gl, &mut after[0], (from.width / 2).max(1), (from.height / 2).max(1))?;
                pass(gl, down, from, to, SPREAD);
            }
            let seen = measure.then(|| levels[steps].as_ref().map(|smallest| look(gl, smallest, scene, stage))).flatten().flatten();
            for step in (0..steps - 1).rev() {
                let size = levels[step + 1].as_ref().map(|t| (t.width, t.height))?;
                let (finer, coarser) = softer.split_at_mut(step + 1);
                let from = if step + 2 == steps { levels[steps].as_ref()? } else { coarser[0].as_ref()? };
                let to = ready(gl, &mut finer[step], size.0, size.1)?;
                pass(gl, up, from, to, SPREAD);
            }

            let target = ready(gl, picture, stage.width, stage.height)?;
            begin(gl, target, glass);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, softer[0].as_ref().map(|t| t.texture));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, levels[0].as_ref().map(|t| t.texture));
            gl.uniform_1_i32(glass.get("sharp"), 0);
            gl.uniform_1_i32(glass.get("soft"), 1);
            gl.uniform_2_f32(glass.get("pad"), PAD as f32, PAD as f32);
            gl.uniform_2_f32(glass.get("behind"), width as f32, height as f32);
            let places: Vec<f32> = scene
                .shapes
                .iter()
                .flat_map(|s| {
                    let (w, h) = if s.is_there() { (s.width / 2.0, s.height / 2.0) } else { (0.0, 0.0) };
                    [s.x - stage.x as f32 + s.width / 2.0, s.y - stage.y as f32 + s.height / 2.0, w, h]
                })
                .collect();
            gl.uniform_4_f32_slice(glass.get("shapes"), &places);
            gl.uniform_1_f32_slice(glass.get("radii"), &scene.shapes.map(|s| s.radius.min(s.width / 2.0).min(s.height / 2.0)));
            gl.uniform_1_f32(glass.get("scale"), scene.scale);
            gl.uniform_1_f32(glass.get("merge"), MERGE * scene.scale);
            gl.uniform_1_f32(glass.get("dark"), scene.dark);
            gl.uniform_3_f32(glass.get("surface"), r, g, b);
            gl.uniform_1_f32(glass.get("veil"), scene.veil);
            let [r, g, b] = scene.tint;
            gl.uniform_3_f32(glass.get("tint"), r, g, b);
            gl.uniform_1_f32(glass.get("tinted"), scene.tinted);
            gl.uniform_1_f32(glass.get("hold"), scene.hold);
            gl.uniform_1_f32(glass.get("thick"), scene.thick);
            gl.uniform_1_f32(glass.get("lens"), if scene.detail == Detail::Full { 1.0 } else { 0.0 });
            gl.uniform_4_f32(glass.get("place"), 0.0, 0.0, stage.width as f32, stage.height as f32);
            gl.uniform_4_f32(glass.get("source"), 0.0, 0.0, 1.0, 1.0);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            let image = slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(target.texture.0, (stage.width as u32, stage.height as u32).into()).build();
            Some((image, seen))
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        let gl = &self.gl;
        // SAFETY: dropped in `Glass::tear_down`, with the context current for the last time.
        unsafe {
            let layers = self.layers.iter_mut().flat_map(|l| l.levels.iter_mut().chain(&mut l.softer).chain([&mut l.picture]));
            for target in layers.chain([&mut self.small]).filter_map(Option::take) {
                gl.delete_framebuffer(target.framebuffer);
                gl.delete_texture(target.texture);
            }
            for (_, texture) in self.papers.drain(..) {
                gl.delete_texture(texture);
            }
            for program in [&self.copy, &self.down, &self.up, &self.glass] {
                gl.delete_program(program.program);
            }
            gl.delete_buffer(self.corners);
            if let Some(layout) = self.layout {
                gl.delete_vertex_array(layout);
            }
        }
    }
}

/// Between its pixels the bound texture is a mixture, and beyond its edges it goes on as it ends.
unsafe fn smooth(gl: &glow::Context) {
    let settings = [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ];
    for (name, value) in settings {
        unsafe { gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32) };
    }
}

/// The texture of a wallpaper, made when it is seen for the first time.
unsafe fn paper(gl: &glow::Context, papers: &mut Vec<(Pixels, glow::Texture)>, pixels: &Pixels) -> Option<glow::Texture> {
    let address = |p: &Pixels| p.as_bytes().as_ptr();
    if let Some((_, texture)) = papers.iter().find(|(known, _)| address(known) == address(pixels)) {
        return Some(*texture);
    }
    unsafe {
        while papers.len() >= PAPERS {
            gl.delete_texture(papers.remove(0).1);
        }
        let texture = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        let data = glow::PixelUnpackData::Slice(Some(pixels.as_bytes()));
        let (width, height) = (pixels.width() as i32, pixels.height() as i32);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, width, height, 0, glow::RGBA, glow::UNSIGNED_BYTE, data);
        smooth(gl);
        papers.push((pixels.clone(), texture));
        Some(texture)
    }
}

/// `slot` with a target of this size.
unsafe fn ready<'a>(gl: &glow::Context, slot: &'a mut Option<Target>, width: i32, height: i32) -> Option<&'a Target> {
    unsafe {
        if slot.as_ref().is_none_or(|t| (t.width, t.height) != (width, height)) {
            if let Some(old) = slot.take() {
                gl.delete_framebuffer(old.framebuffer);
                gl.delete_texture(old.texture);
            }
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            let empty = glow::PixelUnpackData::Slice(None);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, width, height, 0, glow::RGBA, glow::UNSIGNED_BYTE, empty);
            smooth(gl);
            let framebuffer = gl.create_framebuffer().ok()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_framebuffer(framebuffer);
                gl.delete_texture(texture);
                return None;
            }
            *slot = Some(Target { texture, framebuffer, width, height });
        }
        slot.as_ref()
    }
}

unsafe fn begin(gl: &glow::Context, target: &Target, program: &Program) {
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
        gl.viewport(0, 0, target.width, target.height);
        gl.use_program(Some(program.program));
        gl.uniform_2_f32(program.get("target"), target.width as f32, target.height as f32);
        gl.uniform_1_i32(program.get("image"), 0);
    }
}

/// All of `from` into all of `to`, looking `reach` pixels of `from` around.
unsafe fn pass(gl: &glow::Context, program: &Program, from: &Target, to: &Target, reach: f32) {
    unsafe {
        begin(gl, to, program);
        gl.bind_texture(glow::TEXTURE_2D, Some(from.texture));
        gl.uniform_2_f32(program.get("texel"), reach / from.width as f32, reach / from.height as f32);
        gl.uniform_4_f32(program.get("place"), 0.0, 0.0, to.width as f32, to.height as f32);
        gl.uniform_4_f32(program.get("source"), 0.0, 0.0, 1.0, 1.0);
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
    }
}

/// The page behind the shapes that carry text without a tint of their own.
unsafe fn look(gl: &glow::Context, smallest: &Target, scene: &Scene, stage: Stage) -> Option<Seen> {
    let (width, height) = (smallest.width, smallest.height);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // SAFETY: the buffer has room for every pixel asked for.
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(smallest.framebuffer));
        gl.read_pixels(0, 0, width, height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
    }
    let cell = ((stage.width + 2 * PAD) as f32 / width as f32, (stage.height + 2 * PAD) as f32 / height as f32);
    let behind = pixels.as_chunks::<4>().0.iter().enumerate().filter(|(index, _)| {
        let x = (*index as i32 % width) as f32 * cell.0 + (stage.x - PAD) as f32 + cell.0 / 2.0;
        let y = (*index as i32 / width) as f32 * cell.1 + (stage.y - PAD) as f32 + cell.1 / 2.0;
        scene.shapes[..3].iter().any(|s| s.is_there() && x >= s.x && x <= s.x + s.width && y >= s.y && y <= s.y + s.height)
    });
    Seen::of(behind.map(|(_, p)| [p[0], p[1], p[2]].map(|v| f32::from(v) / 255.0)))
}
