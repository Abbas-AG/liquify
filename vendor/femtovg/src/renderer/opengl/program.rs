use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
};

use glow::HasContext;

use crate::{renderer::ShaderType, ErrorKind};

const GLSL_VERSION: &str = "#version 100";

pub struct Shader {
    context: Rc<glow::Context>,
    id: <glow::Context as glow::HasContext>::Shader,
}

impl Shader {
    pub fn new(context: &Rc<glow::Context>, src: &str, kind: u32) -> Result<Self, ErrorKind> {
        let id = unsafe { context.create_shader(kind).unwrap() };

        // Compile
        unsafe {
            context.shader_source(id, src);
            context.compile_shader(id);
        }

        // Validate

        let success = unsafe { context.get_shader_compile_status(id) };
        if !success {
            let error = unsafe { context.get_shader_info_log(id) };

            let name = match kind {
                glow::VERTEX_SHADER => "Vertex stage",
                glow::FRAGMENT_SHADER => "Fragment stage",
                _ => "Shader stage",
            };

            return Err(ErrorKind::ShaderCompileError(format!("{name}: {error}")));
        }

        Ok(Self {
            context: context.clone(),
            id,
        })
    }

    pub fn id(&self) -> <glow::Context as glow::HasContext>::Shader {
        self.id
    }
}

impl Drop for Shader {
    fn drop(&mut self) {
        unsafe {
            self.context.delete_shader(self.id);
        }
    }
}

/// LIQUIFY-PATCH: a folder linked programs are kept in between starts, when the app sets one
/// (OpenGL ES 3; compiling them took a phone 160 ms at every start). Android empties an app's
/// `code_cache` when the app or the system, and so the driver, is updated.
pub static PROGRAM_CACHE: OnceLock<PathBuf> = OnceLock::new();

/// LIQUIFY-PATCH: where the program of these sources is kept for this driver.
fn kept_at(context: &glow::Context, sources: [&str; 2]) -> Option<PathBuf> {
    let dir = PROGRAM_CACHE.get().filter(|_| context.version().major >= 3)?;
    let mut h = DefaultHasher::new();
    sources.hash(&mut h);
    for name in [glow::VENDOR, glow::RENDERER, glow::VERSION] {
        unsafe { context.get_parameter_string(name) }.hash(&mut h);
    }
    Some(dir.join(format!("{:016x}", h.finish())))
}

fn checksum(bytes: &[u8]) -> [u8; 8] {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish().to_ne_bytes()
}

#[derive(Debug)]
pub struct Program {
    context: Rc<glow::Context>,
    id: <glow::Context as glow::HasContext>::Program,
}

impl Program {
    /// LIQUIFY-PATCH: the program `file` keeps, if it's whole and the driver still takes it.
    fn kept(context: &Rc<glow::Context>, file: &Path) -> Option<Self> {
        let bytes = std::fs::read(file).ok()?;
        let (sum, rest) = bytes.split_first_chunk::<8>()?;
        let (format, buffer) = rest.split_first_chunk::<4>()?;
        if *sum != checksum(rest) {
            return None;
        }
        let program = Self {
            context: context.clone(),
            id: unsafe { context.create_program().ok()? },
        };
        let binary = glow::ProgramBinary {
            buffer: buffer.to_vec(),
            format: u32::from_ne_bytes(*format),
        };
        unsafe {
            context.program_binary(program.id, &binary);
            // (Refused, it leaves an error behind.)
            context.get_error();
            context.get_program_link_status(program.id).then_some(program)
        }
    }

    /// LIQUIFY-PATCH: keeps it for the next start.
    fn keep(&self, file: &Path) {
        let Some(binary) = (unsafe { self.context.get_program_binary(self.id) }) else {
            return;
        };
        let rest = [&binary.format.to_ne_bytes()[..], &binary.buffer[..]].concat();
        let new = file.with_extension("new");
        if std::fs::write(&new, [&checksum(&rest)[..], &rest[..]].concat()).is_ok() {
            std::fs::rename(&new, file).ok();
        }
    }

    pub fn new(context: &Rc<glow::Context>, shaders: &[Shader], attrib_locations: &[&str]) -> Result<Self, ErrorKind> {
        let program = Self {
            context: context.clone(),
            id: unsafe { context.create_program().unwrap() },
        };

        // Attach stages
        for shader in shaders {
            unsafe {
                context.attach_shader(program.id, shader.id());
            }
        }

        for (i, loc) in attrib_locations.iter().enumerate() {
            unsafe {
                context.bind_attrib_location(program.id, i as u32, loc);
            }
        }

        unsafe {
            if PROGRAM_CACHE.get().is_some() && context.version().major >= 3 {
                context.program_binary_retrievable_hint(program.id, true);
            }
            context.link_program(program.id);
        }

        // Check for error

        let success = unsafe { context.get_program_link_status(program.id) };

        if !success {
            let error = unsafe { context.get_program_info_log(program.id) };

            return Err(ErrorKind::ShaderLinkError(error));
        }

        // Detach stages
        for shader in shaders {
            unsafe {
                context.detach_shader(program.id, shader.id());
            }
        }

        Ok(program)
    }

    pub(crate) fn bind(&self) {
        unsafe {
            self.context.use_program(Some(self.id));
        }
    }

    pub(crate) fn unbind(&self) {
        unsafe {
            self.context.use_program(None);
        }
    }

    fn uniform_location(&self, name: &str) -> Option<<glow::Context as glow::HasContext>::UniformLocation> {
        unsafe { self.context.get_uniform_location(self.id, name) }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        unsafe {
            self.context.delete_program(self.id);
        }
    }
}

#[derive(Debug)]
pub struct MainProgram {
    context: Rc<glow::Context>,
    program: Program,
    loc_viewsize: <glow::Context as glow::HasContext>::UniformLocation,
    loc_tex: Option<<glow::Context as glow::HasContext>::UniformLocation>,
    loc_glyphtex: Option<<glow::Context as glow::HasContext>::UniformLocation>,
    loc_cliptex: Option<<glow::Context as glow::HasContext>::UniformLocation>,
    loc_frag: Option<<glow::Context as glow::HasContext>::UniformLocation>,
}

impl MainProgram {
    pub(crate) fn new(
        context: &Rc<glow::Context>,
        antialias: bool,
        shader_type: ShaderType,
        with_glyph_texture: bool,
    ) -> Result<Self, ErrorKind> {
        Self::build(context, antialias, shader_type, with_glyph_texture, (false, false))
    }

    /// The program of a draw under a clip shape, a coverage mask or both -
    /// `clips`, in that order: no other program evaluates one.
    pub(crate) fn with_clip(
        context: &Rc<glow::Context>,
        antialias: bool,
        shader_type: ShaderType,
        with_glyph_texture: bool,
        clips: (bool, bool),
    ) -> Result<Self, ErrorKind> {
        Self::build(context, antialias, shader_type, with_glyph_texture, clips)
    }

    fn build(
        context: &Rc<glow::Context>,
        antialias: bool,
        shader_type: ShaderType,
        with_glyph_texture: bool,
        (with_clip_shape, with_clip_mask): (bool, bool),
    ) -> Result<Self, ErrorKind> {
        let shader_defs = if antialias { "#define EDGE_AA 1" } else { "" };
        let select_shader_type = format!(
            "#define SELECT_SHADER {}\n{}\n{}\n{}",
            shader_type.to_u8(),
            if with_glyph_texture {
                "#define ENABLE_GLYPH_TEXTURE"
            } else {
                ""
            },
            if with_clip_shape { "#define CLIP_SHAPE" } else { "" },
            if with_clip_mask { "#define CLIP_MASK" } else { "" }
        );
        let vert_shader_src = format!("{}\n{}\n{}", GLSL_VERSION, shader_defs, include_str!("main-vs.glsl"));
        let frag_shader_src = format!(
            "{}\n{}\n{}\n{}\n{}",
            GLSL_VERSION,
            shader_defs,
            select_shader_type,
            include_str!("main-fs.glsl"),
            include_str!("filters.glsl")
        );

        let file = kept_at(context, [&vert_shader_src, &frag_shader_src]);
        let program = match file.as_deref().and_then(|f| Program::kept(context, f)) {
            Some(program) => program,
            None => {
                let vert_shader = Shader::new(context, &vert_shader_src, glow::VERTEX_SHADER)?;
                let frag_shader = Shader::new(context, &frag_shader_src, glow::FRAGMENT_SHADER)?;
                let program = Program::new(context, &[vert_shader, frag_shader], &["vertex", "tcoord"])?;
                if let Some(file) = &file {
                    program.keep(file);
                }
                program
            }
        };

        let loc_viewsize = program.uniform_location("viewSize").unwrap();
        let loc_tex = program.uniform_location("tex");
        let loc_glyphtex = program.uniform_location("glyphtex");
        let loc_cliptex = program.uniform_location("cliptex");
        let loc_frag = program.uniform_location("frag");

        Ok(Self {
            context: context.clone(),
            program,
            loc_viewsize,
            loc_tex,
            loc_glyphtex,
            loc_cliptex,
            loc_frag,
        })
    }

    pub(crate) fn set_tex(&self, tex: i32) {
        unsafe {
            self.context.uniform_1_i32(self.loc_tex.as_ref(), tex);
        }
    }

    pub(crate) fn set_glyphtex(&self, tex: i32) {
        unsafe {
            self.context.uniform_1_i32(self.loc_glyphtex.as_ref(), tex);
        }
    }

    pub(crate) fn set_cliptex(&self, tex: i32) {
        unsafe {
            self.context.uniform_1_i32(self.loc_cliptex.as_ref(), tex);
        }
    }

    pub(crate) fn set_view(&self, view: [f32; 2]) {
        unsafe {
            self.context.uniform_2_f32_slice(Some(&self.loc_viewsize), &view);
        }
    }

    pub(crate) fn set_config(&self, config: &[f32]) {
        unsafe {
            self.context.uniform_4_f32_slice(self.loc_frag.as_ref(), config);
        }
    }

    pub(crate) fn bind(&self) {
        self.program.bind();
    }

    pub(crate) fn unbind(&self) {
        self.program.unbind();
    }
}
