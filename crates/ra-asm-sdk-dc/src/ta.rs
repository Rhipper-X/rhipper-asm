//! The tile accelerator: the words a program sends it, as a typed encoder, and the registers
//! that say where it puts what it makes of them.
//!
//! Everything goes in as commands of eight words (a few are two commands long). A list starts
//! with a global parameter, which says what kind of polygon follows and how it is drawn; then
//! come the vertices, the last of a strip marked; and an end of list closes it. The accelerator
//! sorts the polygons into the tiles they touch, 32 pixels square, as object lists in video RAM,
//! and a render then draws the tiles from those.
//!
//! The access layer starts the lists ([`begin`]), sends commands ([`submit`]), writes the region
//! array a render reads ([`write_region_array`]) and starts the render ([`start_render`]).

use crate::bus::Bus;
use crate::pvr::{self, Depth};
use crate::{map, sysbus};

/// One command: the 32 bytes the accelerator takes at once.
pub type Command = [u32; 8];

/// The side of a tile in pixels.
pub const TILE: u32 = 32;

/// The five lists of a scene, in the order they are sent and drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    /// Polygons nothing shows through.
    Opaque = 0,
    /// The volumes that change opaque polygons inside them.
    OpaqueModifier = 1,
    /// Polygons blended over what is behind.
    Translucent = 2,
    /// The volumes that change translucent polygons inside them.
    TranslucentModifier = 3,
    /// Polygons with holes: a texel is drawn whole or not at all.
    PunchThrough = 4,
}

impl List {
    /// All five, in order.
    pub const ALL: [Self; 5] = [Self::Opaque, Self::OpaqueModifier, Self::Translucent, Self::TranslucentModifier, Self::PunchThrough];

    /// The line of the normal interrupts that says the accelerator has taken the whole list.
    pub const fn done_line(self) -> u32 {
        match self {
            Self::Opaque => sysbus::normal::OPAQUE_DONE,
            Self::OpaqueModifier => sysbus::normal::OPAQUE_MODIFIER_DONE,
            Self::Translucent => sysbus::normal::TRANSLUCENT_DONE,
            Self::TranslucentModifier => sysbus::normal::TRANSLUCENT_MODIFIER_DONE,
            Self::PunchThrough => sysbus::normal::PUNCH_THROUGH_DONE,
        }
    }
}

/// The first word of every command: what the command is.
pub mod control {
    /// The shift of the kind of command, three bits.
    pub const KIND: u32 = 29;
    /// The kind: the end of a list.
    pub const END_OF_LIST: u32 = 0;
    /// The kind: the user's clip rectangle.
    pub const USER_CLIP: u32 = 1;
    /// The kind: the global parameter of polygons or of a modifier volume.
    pub const POLYGON: u32 = 4;
    /// The kind: the global parameter of sprites.
    pub const SPRITE: u32 = 5;
    /// The kind: a vertex.
    pub const VERTEX: u32 = 7;
    /// A vertex: the last of its strip.
    pub const END_OF_STRIP: u32 = 1 << 28;
    /// The shift of the list the global parameter starts, three bits.
    pub const LIST: u32 = 24;
    /// The strip length and the clip bits below are meant.
    pub const GROUP: u32 = 1 << 23;
    /// The shift of how the user's clip is used, two bits.
    pub const CLIP: u32 = 16;
    /// The polygon is changed by modifier volumes in the cheap way.
    pub const SHADOW: u32 = 1 << 7;
    /// The polygon has two sets of parameters, one for inside a volume.
    pub const VOLUME: u32 = 1 << 6;
    /// The shift of the kind of colour, two bits.
    pub const COLOUR: u32 = 4;
    /// The polygon has a texture.
    pub const TEXTURE: u32 = 1 << 3;
    /// The polygon has an offset colour, added after the texture.
    pub const OFFSET: u32 = 1 << 2;
    /// The colour is smoothed between the vertices.
    pub const GOURAUD: u32 = 1 << 1;
    /// The texture coordinates are two 16-bit halves of one word.
    pub const UV16: u32 = 1 << 0;
}

/// How a vertex gives its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    /// One word: eight bits each of alpha, red, green and blue.
    Packed = 0,
    /// Four floats: alpha, red, green, blue.
    Float = 1,
}

/// How the user's clip rectangle is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clip {
    /// Not at all.
    Off = 0,
    /// Only what is inside is drawn.
    Inside = 2,
    /// Only what is outside is drawn.
    Outside = 3,
}

/// When a pixel passes the depth test: its depth against the one already there. Depth is one
/// over z, so nearer is greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    /// Never.
    Never = 0,
    /// When less.
    Less = 1,
    /// When equal.
    Equal = 2,
    /// When less or equal.
    LessEqual = 3,
    /// When greater.
    Greater = 4,
    /// When not equal.
    NotEqual = 5,
    /// When greater or equal.
    GreaterEqual = 6,
    /// Always.
    Always = 7,
}

/// Which polygons are thrown away before they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cull {
    /// None.
    Off = 0,
    /// The ones too small to show.
    Small = 1,
    /// The small ones and those wound anticlockwise.
    Anticlockwise = 2,
    /// The small ones and those wound clockwise.
    Clockwise = 3,
}

/// What a colour is multiplied by in a blend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    /// Zero.
    Zero = 0,
    /// One.
    One = 1,
    /// The other side's colour.
    Other = 2,
    /// One less the other side's colour.
    InverseOther = 3,
    /// The source's alpha.
    SourceAlpha = 4,
    /// One less the source's alpha.
    InverseSourceAlpha = 5,
    /// The destination's alpha.
    DestinationAlpha = 6,
    /// One less the destination's alpha.
    InverseDestinationAlpha = 7,
}

/// Where a polygon's fog comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fog {
    /// The table, by depth.
    Table = 0,
    /// The alpha of the vertex's offset colour.
    Vertex = 1,
    /// Nowhere: no fog.
    Off = 2,
}

/// How a texture is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// The nearest texel.
    Point = 0,
    /// The four nearest, mixed.
    Bilinear = 1,
}

/// How a texel and the polygon's colour make the pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shading {
    /// The texel alone.
    Decal = 0,
    /// The texel times the colour; the texel's alpha.
    Modulate = 1,
    /// The texel over the colour by the texel's alpha; the colour's alpha.
    DecalAlpha = 2,
    /// The texel times the colour, alpha and all.
    ModulateAlpha = 3,
}

/// The format of a texture's texels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexelFormat {
    /// One bit of alpha, five each of red, green and blue.
    Argb1555 = 0,
    /// Five bits of red, six of green, five of blue.
    Rgb565 = 1,
    /// Four bits each of alpha, red, green and blue.
    Argb4444 = 2,
    /// Two pixels in four bytes: a luma each and a shared pair of chroma.
    Yuv422 = 3,
    /// A bump map.
    Bump = 4,
    /// Four bits a texel, into the palette.
    Palette4 = 5,
    /// Eight bits a texel, into the palette.
    Palette8 = 6,
}

/// A polygon's texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texture {
    /// Where in video RAM it is, a multiple of eight bytes.
    pub address: u32,
    /// Its width in texels: a power of two from 8 to 1024.
    pub width: u32,
    /// Its height in texels: a power of two from 8 to 1024.
    pub height: u32,
    /// Its texels' format.
    pub format: TexelFormat,
    /// Its texels are stored in the interleaved order and not row by row.
    pub twiddled: bool,
    /// It has its smaller copies with it.
    pub mipmapped: bool,
    /// It is compressed with a codebook.
    pub compressed: bool,
    /// The part of the palette a paletted format uses.
    pub palette: u32,
    /// How it is sampled.
    pub filter: Filter,
    /// How it is mixed with the colour.
    pub shading: Shading,
    /// Its alpha is taken as one.
    pub ignore_alpha: bool,
    /// The coordinates stop at the edge, across and down, and do not repeat.
    pub clamp: (bool, bool),
    /// Every other repeat is mirrored, across and down.
    pub flip: (bool, bool),
}

impl Texture {
    /// A texture at `address` of `width` by `height` texels, row by row, sampled at the nearest
    /// texel, repeated, and multiplied by the polygon's colour.
    pub const fn new(address: u32, width: u32, height: u32, format: TexelFormat) -> Self {
        Self {
            address,
            width,
            height,
            format,
            twiddled: false,
            mipmapped: false,
            compressed: false,
            palette: 0,
            filter: Filter::Point,
            shading: Shading::Modulate,
            ignore_alpha: false,
            clamp: (false, false),
            flip: (false, false),
        }
    }

    /// The three bits that stand for a side of `texels`.
    const fn side(texels: u32) -> u32 {
        (texels.trailing_zeros().saturating_sub(3)) & 7
    }

    /// The texture control word.
    pub const fn control(&self) -> u32 {
        let layout = match self.format {
            TexelFormat::Palette4 => (self.palette & 0x3f) << 21,
            TexelFormat::Palette8 => (self.palette & 3) << 25,
            _ => (!self.twiddled as u32) << 26,
        };
        ((self.mipmapped as u32) << 31)
            | ((self.compressed as u32) << 30)
            | ((self.format as u32) << 27)
            | layout
            | ((self.address >> 3) & 0x1f_ffff)
    }

    /// The texture's bits of the word that says how a pixel is shaded.
    const fn shade(&self) -> u32 {
        ((self.ignore_alpha as u32) << 19)
            | ((self.flip.0 as u32) << 18)
            | ((self.flip.1 as u32) << 17)
            | ((self.clamp.0 as u32) << 16)
            | ((self.clamp.1 as u32) << 15)
            | ((self.filter as u32) << 13)
            | ((self.shading as u32) << 6)
            | (Self::side(self.width) << 3)
            | Self::side(self.height)
    }
}

/// What a global parameter says of the polygons or sprites after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Polygon {
    /// The list it is in.
    pub list: List,
    /// How its vertices give their colour.
    pub colour: Colour,
    /// The colour is smoothed between the vertices, not taken from the last.
    pub gouraud: bool,
    /// When a pixel passes the depth test.
    pub depth: Compare,
    /// A pixel that passes writes its depth.
    pub depth_write: bool,
    /// Which polygons are thrown away.
    pub cull: Cull,
    /// What the polygon's colour and the frame buffer's are multiplied by.
    pub blend: (Blend, Blend),
    /// The vertices' alpha is used, and not taken as one.
    pub alpha: bool,
    /// Where the fog comes from.
    pub fog: Fog,
    /// How the user's clip is used.
    pub clip: Clip,
    /// The texture, if there is one.
    pub texture: Option<Texture>,
    /// The vertices carry an offset colour; only with a texture.
    pub offset: bool,
    /// The texture coordinates are 16-bit; only with a texture.
    pub uv16: bool,
}

impl Polygon {
    /// An untextured polygon of `list` with packed colours, smoothed, drawn when nearer or as
    /// near, neither culled, fogged nor clipped; blended by its alpha in a translucent list and
    /// written over what is there in the others.
    pub const fn new(list: List) -> Self {
        let translucent = matches!(list, List::Translucent);
        Self {
            list,
            colour: Colour::Packed,
            gouraud: true,
            depth: Compare::GreaterEqual,
            depth_write: true,
            cull: Cull::Off,
            blend: if translucent { (Blend::SourceAlpha, Blend::InverseSourceAlpha) } else { (Blend::One, Blend::Zero) },
            alpha: translucent,
            fog: Fog::Off,
            clip: Clip::Off,
            texture: None,
            offset: false,
            uv16: false,
        }
    }

    /// The same with `texture`.
    #[must_use]
    pub const fn textured(mut self, texture: Texture) -> Self {
        self.texture = Some(texture);
        self
    }

    /// The bits both the first and the second word carry: the texture, the offset colour, the
    /// smoothing and the 16-bit coordinates, as (texture, offset, gouraud, uv16).
    const fn traits(&self) -> (u32, u32, u32, u32) {
        let textured = self.texture.is_some();
        (textured as u32, (textured && self.offset) as u32, self.gouraud as u32, (textured && self.uv16) as u32)
    }

    const fn control(&self, kind: u32) -> u32 {
        let (texture, offset, gouraud, uv16) = self.traits();
        (kind << control::KIND)
            | ((self.list as u32) << control::LIST)
            | control::GROUP
            | ((self.clip as u32) << control::CLIP)
            | ((self.colour as u32) << control::COLOUR)
            | (texture * control::TEXTURE)
            | (offset * control::OFFSET)
            | (gouraud * control::GOURAUD)
            | (uv16 * control::UV16)
    }

    /// The second word: the depth test and the culling.
    pub const fn depth_word(&self) -> u32 {
        let (texture, offset, gouraud, uv16) = self.traits();
        ((self.depth as u32) << 29)
            | ((self.cull as u32) << 27)
            | ((!self.depth_write as u32) << 26)
            | (texture << 25)
            | (offset << 24)
            | (gouraud << 23)
            | (uv16 << 22)
    }

    /// The third word: the blend, the fog and how the texture is used.
    pub const fn shade_word(&self) -> u32 {
        let texture = match &self.texture {
            Some(texture) => texture.shade(),
            None => 0,
        };
        ((self.blend.0 as u32) << 29) | ((self.blend.1 as u32) << 26) | ((self.fog as u32) << 22) | ((self.alpha as u32) << 20) | texture
    }

    const fn texture_word(&self) -> u32 {
        match &self.texture {
            Some(texture) => texture.control(),
            None => 0,
        }
    }

    /// The global parameter for polygons: strips of triangles whose vertices follow.
    pub const fn header(&self) -> Command {
        [self.control(control::POLYGON), self.depth_word(), self.shade_word(), self.texture_word(), 0, 0, 0, 0]
    }

    /// The global parameter for sprites, each a flat quad of one `base` colour and, with a
    /// texture, one `offset` colour. A sprite's texture coordinates are always 16-bit.
    pub const fn sprite_header(&self, base: u32, offset: u32) -> Command {
        let mut sprite = *self;
        (sprite.colour, sprite.gouraud, sprite.uv16) = (Colour::Packed, false, true);
        [sprite.control(control::SPRITE), sprite.depth_word(), sprite.shade_word(), sprite.texture_word(), base, offset, 0, 0]
    }
}

/// Which triangle of a modifier volume a global parameter is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumePart {
    /// Any but the last.
    More = 0,
    /// The last, of a volume that changes what is inside it.
    LastInside = 1,
    /// The last, of a volume that changes what is outside it.
    LastOutside = 2,
}

/// The global parameter for the triangles of a modifier volume in `list`, which is one of the
/// two modifier lists. The last triangle of a volume gets a parameter of its own.
pub const fn modifier_header(list: List, part: VolumePart, cull: Cull) -> Command {
    let control = (control::POLYGON << control::KIND) | ((list as u32) << control::LIST) | control::GROUP;
    [control, ((part as u32) << 29) | ((cull as u32) << 27), 0, 0, 0, 0, 0, 0]
}

/// The end of the list being sent.
pub const fn end_of_list() -> Command {
    [control::END_OF_LIST << control::KIND, 0, 0, 0, 0, 0, 0, 0]
}

/// The user's clip rectangle, in tiles: the first and the last across and down.
pub const fn user_clip(left: u32, top: u32, right: u32, bottom: u32) -> Command {
    [control::USER_CLIP << control::KIND, 0, 0, 0, left, top, right, bottom]
}

/// A vertex's first word.
const fn vertex_control(last: bool) -> u32 {
    (control::VERTEX << control::KIND) | if last { control::END_OF_STRIP } else { 0 }
}

/// Two texture coordinates as the 16-bit halves of one word: the top half of each float.
pub const fn uv16(u: f32, v: f32) -> u32 {
    (u.to_bits() & 0xffff_0000) | (v.to_bits() >> 16)
}

/// A vertex without a texture, its colour packed. `last` ends the strip.
pub const fn vertex_packed(position: [f32; 3], colour: u32, last: bool) -> Command {
    let [x, y, z] = position;
    [vertex_control(last), x.to_bits(), y.to_bits(), z.to_bits(), 0, 0, colour, 0]
}

/// A vertex without a texture, its colour four floats: alpha, red, green, blue.
pub const fn vertex_float(position: [f32; 3], colour: [f32; 4], last: bool) -> Command {
    let [x, y, z] = position;
    let [alpha, red, green, blue] = colour;
    [vertex_control(last), x.to_bits(), y.to_bits(), z.to_bits(), alpha.to_bits(), red.to_bits(), green.to_bits(), blue.to_bits()]
}

/// A vertex with a texture, its base and offset colours packed.
pub const fn vertex_textured(position: [f32; 3], uv: [f32; 2], base: u32, offset: u32, last: bool) -> Command {
    let [x, y, z] = position;
    [vertex_control(last), x.to_bits(), y.to_bits(), z.to_bits(), uv[0].to_bits(), uv[1].to_bits(), base, offset]
}

/// A vertex with a texture and 16-bit coordinates, from [`uv16`], its colours packed.
pub const fn vertex_textured_uv16(position: [f32; 3], uv: u32, base: u32, offset: u32, last: bool) -> Command {
    let [x, y, z] = position;
    [vertex_control(last), x.to_bits(), y.to_bits(), z.to_bits(), uv, 0, base, offset]
}

/// A vertex with a texture, its base and offset colours four floats each: two commands.
pub const fn vertex_textured_float(position: [f32; 3], uv: [f32; 2], base: [f32; 4], offset: [f32; 4], last: bool) -> [Command; 2] {
    let [x, y, z] = position;
    [
        [vertex_control(last), x.to_bits(), y.to_bits(), z.to_bits(), uv[0].to_bits(), uv[1].to_bits(), 0, 0],
        [
            base[0].to_bits(),
            base[1].to_bits(),
            base[2].to_bits(),
            base[3].to_bits(),
            offset[0].to_bits(),
            offset[1].to_bits(),
            offset[2].to_bits(),
            offset[3].to_bits(),
        ],
    ]
}

/// A sprite: three corners in full and the x and y of the fourth, whose depth follows from the
/// others; with a texture, the coordinates of the first three corners from [`uv16`]. Two commands.
pub const fn sprite(corners: [[f32; 3]; 3], fourth: [f32; 2], uv: [u32; 3]) -> [Command; 2] {
    let [a, b, c] = corners;
    [
        [
            vertex_control(true),
            a[0].to_bits(),
            a[1].to_bits(),
            a[2].to_bits(),
            b[0].to_bits(),
            b[1].to_bits(),
            b[2].to_bits(),
            c[0].to_bits(),
        ],
        [c[1].to_bits(), c[2].to_bits(), fourth[0].to_bits(), fourth[1].to_bits(), 0, uv[0], uv[1], uv[2]],
    ]
}

/// One triangle of a modifier volume: two commands.
pub const fn modifier_triangle(corners: [[f32; 3]; 3]) -> [Command; 2] {
    let [a, b, c] = corners;
    [
        [
            vertex_control(true),
            a[0].to_bits(),
            a[1].to_bits(),
            a[2].to_bits(),
            b[0].to_bits(),
            b[1].to_bits(),
            b[2].to_bits(),
            c[0].to_bits(),
        ],
        [c[1].to_bits(), c[2].to_bits(), 0, 0, 0, 0, 0, 0],
    ]
}

/// The size of a block of an object list: how many objects of a tile it holds before it links
/// to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// The list is not used.
    None = 0,
    /// 8 words.
    Words8 = 1,
    /// 16 words.
    Words16 = 2,
    /// 32 words.
    Words32 = 3,
}

impl Block {
    /// The bytes of the block.
    pub const fn bytes(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Words8 => 32,
            Self::Words16 => 64,
            Self::Words32 => 128,
        }
    }
}

/// Where the accelerator puts a scene. Every address is an offset into video RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lists {
    /// The tiles across: the picture's width over 32.
    pub tiles_x: u32,
    /// The tiles down.
    pub tiles_y: u32,
    /// Where the object lists start: every tile's first block of every list it uses.
    pub object_lists: u32,
    /// Where the object lists must end.
    pub object_limit: u32,
    /// Where the parameters start.
    pub parameters: u32,
    /// Where the parameters must end.
    pub parameter_limit: u32,
    /// The size of a block of each list, in the order of [`List::ALL`].
    pub blocks: [Block; 5],
}

impl Lists {
    /// `TA_ALLOC_CTRL`: the five sizes, four bits apart.
    pub const fn alloc_ctrl(&self) -> u32 {
        let [opaque, opaque_modifier, translucent, translucent_modifier, punch_through] = self.blocks;
        (opaque as u32)
            | ((opaque_modifier as u32) << 4)
            | ((translucent as u32) << 8)
            | ((translucent_modifier as u32) << 12)
            | ((punch_through as u32) << 16)
    }

    /// `TA_GLOB_TILE_CLIP`: the last tile across and down.
    pub const fn tile_clip(&self) -> u32 {
        (self.tiles_x - 1) | ((self.tiles_y - 1) << 16)
    }

    /// The bytes of one tile's first blocks, all five lists together.
    pub const fn tile_bytes(&self) -> u32 {
        let (mut bytes, mut i) = (0, 0);
        while i < self.blocks.len() {
            bytes += self.blocks[i].bytes();
            i += 1;
        }
        bytes
    }

    /// Where the first blocks end and the blocks a full one links to are given out from.
    pub const fn more_blocks(&self) -> u32 {
        self.object_lists + self.tiles_x * self.tiles_y * self.tile_bytes()
    }

    /// Where the first block of `list` is: the lists one after the other, each with a block for
    /// every tile, row by row.
    pub const fn first_block(&self, list: List, tile: u32) -> u32 {
        let (mut before, mut i) = (0, 0);
        while i < list as usize {
            before += self.blocks[i].bytes();
            i += 1;
        }
        self.object_lists + self.tiles_x * self.tiles_y * before + tile * self.blocks[list as usize].bytes()
    }
}

/// Resets the accelerator and the renderer, and sets the renderer to read region arrays of six
/// words an entry, the form [`write_region_array`] writes.
pub fn init(bus: &mut impl Bus) {
    bus.write32(pvr::SOFTRESET, pvr::SOFTRESET_TA | pvr::SOFTRESET_RENDERER);
    bus.write32(pvr::SOFTRESET, 0);
    let configuration = bus.read32(pvr::FPU_PARAM_CFG);
    bus.write32(pvr::FPU_PARAM_CFG, configuration | FPU_PARAM_SIX_WORD_REGIONS);
}

/// `FPU_PARAM_CFG`: an entry of the region array has six words, with the punch-through list.
pub const FPU_PARAM_SIX_WORD_REGIONS: u32 = 1 << 21;
/// `TA_LIST_INIT` and `TA_LIST_CONT`: the bit that does it.
pub const LIST_GO: u32 = 1 << 31;

/// Tells the accelerator where a new scene goes and starts its lists. The commands follow.
pub fn begin(bus: &mut impl Bus, lists: &Lists) {
    bus.write32(pvr::TA_GLOB_TILE_CLIP, lists.tile_clip());
    bus.write32(pvr::TA_ALLOC_CTRL, lists.alloc_ctrl());
    bus.write32(pvr::TA_ISP_BASE, lists.parameters);
    bus.write32(pvr::TA_ISP_LIMIT, lists.parameter_limit);
    bus.write32(pvr::TA_OL_BASE, lists.object_lists);
    bus.write32(pvr::TA_OL_LIMIT, lists.object_limit);
    bus.write32(pvr::TA_NEXT_OPB_INIT, lists.more_blocks());
    bus.write32(pvr::TA_LIST_INIT, LIST_GO);
    // The registers are taken when this one is read back.
    bus.read32(pvr::TA_LIST_INIT);
}

/// Sends commands to the accelerator, each as one burst.
pub fn submit(bus: &mut impl Bus, commands: &[Command]) {
    for command in commands {
        bus.burst(map::TA_POLYGON, command);
    }
}

/// Whether the accelerator has taken the whole of `list` since the last call.
pub fn list_done(bus: &mut impl Bus, list: List) -> bool {
    sysbus::take(bus, list.done_line())
}

/// A region array entry's first word: the tile, and whether it is the last.
pub const fn region(x: u32, y: u32, last: bool) -> u32 {
    ((last as u32) << 31) | ((y & 0x3f) << 8) | ((x & 0x3f) << 2)
}

/// A region array entry's word for a list no tile uses.
pub const REGION_NO_LIST: u32 = 1 << 31;
/// The bytes of a region array entry.
pub const REGION_BYTES: u32 = 24;

/// Writes the region array for `lists` at offset `at` of video RAM: for every tile, where its
/// five lists start. Returns the bytes written.
pub fn write_region_array(bus: &mut impl Bus, at: u32, lists: &Lists) -> u32 {
    let tiles = lists.tiles_x * lists.tiles_y;
    for tile in 0..tiles {
        let entry = map::VRAM_32 + at + REGION_BYTES * tile;
        bus.write32(entry, region(tile % lists.tiles_x, tile / lists.tiles_x, tile + 1 == tiles));
        for (i, list) in List::ALL.into_iter().enumerate() {
            let pointer = if lists.blocks[i] == Block::None { REGION_NO_LIST } else { lists.first_block(list, tile) };
            bus.write32(entry + 4 + 4 * i as u32, pointer);
        }
    }
    REGION_BYTES * tiles
}

/// The word that says where the background plane's parameters are: `words` from the start of
/// the scene's parameters, each of its three vertices `skip` words longer than its position.
pub const fn background(words: u32, skip: u32) -> u32 {
    ((skip & 7) << 24) | ((words & 0x1f_ffff) << 3)
}

/// What a render reads and where it writes. Every address is an offset into video RAM.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Render {
    /// The region array.
    pub region_array: u32,
    /// The scene's parameters: what [`Lists::parameters`] was when the scene was sent.
    pub parameters: u32,
    /// Where the background plane is, from [`background`].
    pub background: u32,
    /// The background plane's depth.
    pub background_depth: f32,
    /// The frame buffer the picture is written to.
    pub target: u32,
    /// The picture's width in pixels.
    pub width: u32,
    /// The picture's height in lines.
    pub height: u32,
    /// The frame buffer's format.
    pub depth: Depth,
}

/// Starts a render of the scene the accelerator has taken.
pub fn start_render(bus: &mut impl Bus, render: &Render) {
    bus.write32(pvr::REGION_BASE, render.region_array);
    bus.write32(pvr::PARAM_BASE, render.parameters);
    bus.write32(pvr::ISP_BACKGND_T, render.background);
    bus.write32(pvr::ISP_BACKGND_D, render.background_depth.to_bits());
    bus.write32(pvr::FB_W_CTRL, render.depth.written());
    bus.write32(pvr::FB_W_LINESTRIDE, render.width * render.depth.bytes() / 8);
    bus.write32(pvr::FB_W_SOF1, render.target);
    bus.write32(pvr::FB_X_CLIP, (render.width - 1) << 16);
    bus.write32(pvr::FB_Y_CLIP, (render.height - 1) << 16);
    bus.write32(pvr::STARTRENDER, u32::MAX);
}

/// Whether a render has ended since the last call.
pub fn render_done(bus: &mut impl Bus) -> bool {
    sysbus::take(bus, sysbus::normal::RENDER_DONE)
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::bus::{Access, FakeBus};
    use crate::repo;

    const ONE: u32 = 0x3f80_0000;

    fn lists() -> Lists {
        Lists {
            tiles_x: 20,
            tiles_y: 15,
            object_lists: 0x10_0000,
            object_limit: 0x18_0000,
            parameters: 0x18_0000,
            parameter_limit: 0x20_0000,
            blocks: [Block::Words16, Block::None, Block::Words8, Block::None, Block::None],
        }
    }

    #[test]
    fn a_plain_polygon_is_these_words() {
        let header = Polygon::new(List::Opaque).header();
        // A polygon of the opaque list, grouped, smoothed; drawn when as near, its depth written;
        // one times the source, zero times what is there, no fog.
        assert_eq!(header, [0x8080_0002, 0xc080_0000, 0x2080_0000, 0, 0, 0, 0, 0]);
        let translucent = Polygon { cull: Cull::Clockwise, depth_write: false, clip: Clip::Inside, ..Polygon::new(List::Translucent) };
        assert_eq!(translucent.header()[..3], [0x8282_0002, 0xdc80_0000, 0x9490_0000]);
    }

    #[test]
    fn a_textured_polygon_carries_its_texture() {
        let mut texture = Texture::new(0x40_0000, 256, 64, TexelFormat::Rgb565);
        (texture.filter, texture.clamp) = (Filter::Bilinear, (true, false));
        let polygon = Polygon { offset: true, ..Polygon::new(List::PunchThrough).textured(texture) };
        let header = polygon.header();
        assert_eq!(header[0], 0x8480_000e, "the texture, the offset and the smoothing");
        assert_eq!(header[1], 0xc380_0000);
        // Clamped across, bilinear, modulated, 256 by 64.
        assert_eq!(header[2], 0x2080_0000 | (1 << 16) | (1 << 13) | (1 << 6) | (5 << 3) | 3);
        assert_eq!(header[3], (1 << 27) | (1 << 26) | 0x8_0000, "565, row by row, at its address over eight");
        let mut paletted = Texture::new(0, 8, 1024, TexelFormat::Palette4);
        (paletted.palette, paletted.twiddled, paletted.mipmapped) = (5, true, true);
        assert_eq!(paletted.control(), (1 << 31) | (5 << 27) | (5 << 21));
        assert_eq!(Polygon::new(List::Opaque).textured(paletted).header()[2] & 0x3f, 7);
    }

    #[test]
    fn a_sprite_is_flat_with_one_colour_and_short_coordinates() {
        let texture = Texture::new(0x1000, 32, 32, TexelFormat::Argb4444);
        let header = Polygon::new(List::Translucent).textured(texture).sprite_header(0xffff_ffff, 0);
        assert_eq!(header[0], 0xa280_0009);
        assert_eq!((header[4], header[5]), (0xffff_ffff, 0));
        let [first, second] =
            sprite([[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0]], [0.0, 1.0], [uv16(0.0, 0.0), uv16(1.0, 0.0), uv16(1.0, 1.0)]);
        assert_eq!(first, [0xf000_0000, 0, 0, ONE, ONE, 0, ONE, ONE]);
        assert_eq!(second, [ONE, ONE, 0, ONE, 0, 0, 0x3f80_0000, 0x3f80_3f80]);
    }

    #[test]
    fn the_vertices_are_these_words() {
        assert_eq!(vertex_packed([1.0, 0.0, 1.0], 0xff00_ff00, false), [0xe000_0000, ONE, 0, ONE, 0, 0, 0xff00_ff00, 0]);
        assert_eq!(vertex_float([0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 1.0], true), [0xf000_0000, 0, ONE, ONE, ONE, 0, 0, ONE]);
        assert_eq!(
            vertex_textured([0.0, 0.0, 1.0], [1.0, 0.0], 0xffff_ffff, 0x10, true),
            [0xf000_0000, 0, 0, ONE, ONE, 0, 0xffff_ffff, 0x10]
        );
        assert_eq!(vertex_textured_uv16([0.0, 0.0, 1.0], uv16(1.0, 0.5), 1, 2, false), [0xe000_0000, 0, 0, ONE, 0x3f80_3f00, 0, 1, 2]);
        let [first, second] = vertex_textured_float([0.0, 0.0, 1.0], [0.0, 1.0], [1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], true);
        assert_eq!(first, [0xf000_0000, 0, 0, ONE, 0, ONE, 0, 0]);
        assert_eq!(second, [ONE, 0, 0, 0, 0, 0, 0, ONE]);
    }

    #[test]
    fn the_other_commands_are_these_words() {
        assert_eq!(end_of_list(), [0; 8]);
        assert_eq!(user_clip(1, 2, 18, 13), [0x2000_0000, 0, 0, 0, 1, 2, 18, 13]);
        assert_eq!(modifier_header(List::OpaqueModifier, VolumePart::LastInside, Cull::Off), [0x8180_0000, 0x2000_0000, 0, 0, 0, 0, 0, 0]);
        let [first, second] = modifier_triangle([[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]]);
        assert_eq!((first[0], first[7], second), (0xf000_0000, 0, [ONE, ONE, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn a_scene_is_placed_and_its_lists_started() {
        let mut bus = FakeBus::new();
        begin(&mut bus, &lists());
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write32(0x005f_813c, 0x000e_0013),
                Access::write32(0x005f_8140, 0x0000_0102),
                Access::write32(0x005f_8128, 0x18_0000),
                Access::write32(0x005f_8130, 0x20_0000),
                Access::write32(0x005f_8124, 0x10_0000),
                Access::write32(0x005f_812c, 0x18_0000),
                Access::write32(0x005f_8164, 0x10_0000 + 300 * 96),
                Access::write32(0x005f_8144, 0x8000_0000),
            ]
        );
        assert_eq!(bus.log().last().map(|access| (access.kind, access.address)), Some((crate::bus::Kind::Read, pvr::TA_LIST_INIT)));
    }

    #[test]
    fn a_list_goes_in_as_bursts_and_its_end_is_a_line() {
        let mut bus = FakeBus::new();
        let commands = [
            Polygon::new(List::Opaque).header(),
            vertex_packed([0.0, 0.0, 1.0], 0xffff_0000, false),
            vertex_packed([640.0, 0.0, 1.0], 0xff00_ff00, false),
            vertex_packed([0.0, 480.0, 1.0], 0xff00_00ff, true),
            end_of_list(),
        ];
        submit(&mut bus, &commands);
        let sent: Vec<Access> = bus.writes().collect();
        assert_eq!(sent.len(), 40);
        assert!(sent.iter().all(|access| access.kind == crate::bus::Kind::Burst && access.address == 0x1000_0000));
        assert_eq!(sent.iter().map(|access| access.value).collect::<Vec<_>>(), commands.concat());
        assert!(!list_done(&mut bus, List::Opaque));
        bus.set(sysbus::ISTNRM, 1 << 7);
        bus.clear_log();
        assert!(list_done(&mut bus, List::Opaque));
        assert_eq!(bus.writes().collect::<Vec<_>>(), [Access::write32(sysbus::ISTNRM, 1 << 7)]);
        assert_eq!(List::ALL.map(List::done_line), [1 << 7, 1 << 8, 1 << 9, 1 << 10, 1 << 21]);
    }

    #[test]
    fn the_region_array_names_every_tile_and_its_lists() {
        let mut bus = FakeBus::new();
        let small = Lists { tiles_x: 2, tiles_y: 2, ..lists() };
        assert_eq!(write_region_array(&mut bus, 0x8000, &small), 96);
        let words: Vec<u32> = bus.writes().map(|access| access.value).collect();
        // The opaque blocks of the four tiles first, 64 bytes each; the translucent after them.
        assert_eq!(words[..6], [0, 0x10_0000, REGION_NO_LIST, 0x10_0100, REGION_NO_LIST, REGION_NO_LIST]);
        assert_eq!(words[6..8], [1 << 2, 0x10_0040]);
        assert_eq!(words[18..], [(1 << 31) | (1 << 8) | (1 << 2), 0x10_00c0, REGION_NO_LIST, 0x10_0160, REGION_NO_LIST, REGION_NO_LIST]);
        assert_eq!(bus.writes().next(), Some(Access::write32(0x0500_8000, 0)));
        assert_eq!(small.more_blocks(), 0x10_0000 + 4 * 96);
    }

    #[test]
    fn a_render_is_these_writes_and_its_end_the_machines_lines() {
        let mut bus = FakeBus::new();
        init(&mut bus);
        let render = Render {
            region_array: 0x8000,
            parameters: 0x18_0000,
            background: background(0x40, 1),
            background_depth: 0.5,
            target: 0x20_0000,
            width: 640,
            height: 480,
            depth: Depth::Rgb565,
        };
        start_render(&mut bus, &render);
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write32(0x005f_8008, 3),
                Access::write32(0x005f_8008, 0),
                Access::write32(0x005f_807c, 1 << 21),
                Access::write32(0x005f_802c, 0x8000),
                Access::write32(0x005f_8020, 0x18_0000),
                Access::write32(0x005f_808c, 0x0100_0200),
                Access::write32(0x005f_8088, 0x3f00_0000),
                Access::write32(0x005f_8048, 1),
                Access::write32(0x005f_804c, 160),
                Access::write32(0x005f_8060, 0x20_0000),
                Access::write32(0x005f_8068, 639 << 16),
                Access::write32(0x005f_806c, 479 << 16),
                Access::write32(0x005f_8014, 0xffff_ffff),
            ]
        );
        // The machine ends a render at once by raising these lines.
        assert!(repo::PLATFORM.contains("STARTRENDER => self.raise(intr::RENDER_DONE)"));
        assert!(!render_done(&mut bus));
        bus.set(sysbus::ISTNRM, repo::constant(repo::PLATFORM, "RENDER_DONE") as u32);
        assert!(render_done(&mut bus));
        assert_eq!(bus.log().last(), Some(&Access::write32(sysbus::ISTNRM, 0b111)));
    }
}
