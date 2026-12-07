//! HEIF pictures, HEIC and AVIF: the boxes that say which coded pictures
//! make the one shown, how they are laid out, turned and colored, which
//! say how clear it is, and their H.265 decoded through libde265 and AV1
//! through dav1d.

mod colour;

use std::{
    collections::HashMap,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use meridian_video::{
    dav1d::{Dav1d, Dav1dError},
    de265::{De265, De265Error},
    planes::{Colour, Planes},
};

use crate::{MAX_DECODED, MAX_READ, Picture};

const BRANDS: &[&[u8; 4]] = &[
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avif",
];

/// Why a HEIF file was not read or decoded.
#[derive(Debug, thiserror::Error)]
pub enum HeifError {
    #[error("the {0} box runs past its end")]
    BoxPastEnd(String),
    #[error("a box ends early")]
    Truncated,
    #[error("no meta box")]
    NoMeta,
    #[error("no primary picture")]
    NoPrimary,
    #[error("an item's place is out of reach")]
    OffsetOverflow,
    #[error("item {0} is nowhere")]
    NoLocation(u32),
    #[error("item {0} runs past the file's end")]
    PastEnd(u32),
    #[error("a picture of {width}x{height} with an alpha of {alpha_width}x{alpha_height}")]
    AlphaSize {
        width: u32,
        height: u32,
        alpha_width: u32,
        alpha_height: u32,
    },
    #[error("a picture made as {0}")]
    Kind(String),
    #[error("item {0} is no picture")]
    NotPicture(u32),
    #[error("{width}x{height} pixels")]
    Size { width: u32, height: u32 },
    #[error("item {0} has no size")]
    NoSize(u32),
    #[error("a grid too wide")]
    GridWidth,
    #[error("a grid too high")]
    GridHeight,
    #[error("a grid of {columns}x{rows} made of {count} pictures")]
    GridCount {
        columns: u32,
        rows: u32,
        count: usize,
    },
    #[error("a unit too long")]
    UnitLength,
    #[error("item {0} decoded to no picture")]
    NoDecodedPicture(u32),
    #[error("item {0} is no picture coded as it says")]
    Coding(u32),
    #[error("{0} bytes")]
    Bytes(u64),
    #[error("{0} bits a sample")]
    Depth(u8),
    #[error("a number {0} bytes long")]
    FieldSize(usize),
    #[error(transparent)]
    De265(#[from] De265Error),
    #[error(transparent)]
    Dav1d(#[from] Dav1dError),
}

/// Whether `data` is a HEIF file, by the brands its first box names.
pub fn is_heif(data: &[u8]) -> bool {
    let Some(ftyp) = boxes(data).ok().and_then(|boxes| boxes.first().copied()) else {
        return false;
    };
    ftyp.kind == *b"ftyp"
        && (ftyp.body.chunks_exact(4))
            .enumerate()
            .any(|(at, brand)| at != 1 && BRANDS.iter().any(|known| known.as_slice() == brand))
}

/// Why decoding a HEIF file failed at the container or codec stage.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("not read: {0}")]
    Read(HeifError),
    #[error("not decoded: {0}")]
    Decode(HeifError),
}

/// The primary picture of the HEIF file `data`, upright, in sRGB, its
/// pictures decoded on as many as `threads` threads.
pub fn decode(data: &[u8], threads: usize) -> Result<Picture, DecodeError> {
    let file = File::read(data).map_err(DecodeError::Read)?;
    file.primary(threads).map_err(DecodeError::Decode)
}

#[derive(Clone, Copy)]
struct Bx<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

fn boxes(mut data: &[u8]) -> Result<Vec<Bx<'_>>, HeifError> {
    let mut found = Vec::new();
    while !data.is_empty() {
        let mut reader = Reader::new(data);
        let size = u64::from(reader.u32()?);
        let kind = reader.fourcc()?;
        let size = match size {
            0 => data.len() as u64,
            1 => reader.u64()?,
            size => size,
        };
        let header = reader.at;
        let size = usize::try_from(size)
            .ok()
            .filter(|&size| size >= header && size <= data.len())
            .ok_or_else(|| HeifError::BoxPastEnd(name(kind)))?;
        found.push(Bx {
            kind,
            body: &data[header..size],
        });
        data = &data[size..];
    }
    Ok(found)
}

fn name(kind: [u8; 4]) -> String {
    String::from_utf8_lossy(&kind).into_owned()
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], HeifError> {
        let end = self
            .at
            .checked_add(length)
            .filter(|&end| end <= self.data.len());
        let taken = end
            .map(|end| &self.data[self.at..end])
            .ok_or(HeifError::Truncated)?;
        self.at += length;
        Ok(taken)
    }

    fn rest(&mut self) -> &'a [u8] {
        let rest = &self.data[self.at..];
        self.at = self.data.len();
        rest
    }

    fn number(&mut self, bytes: usize) -> Result<u64, HeifError> {
        if bytes > 8 {
            return Err(HeifError::FieldSize(bytes));
        }
        let taken = self.take(bytes)?;
        Ok(taken
            .iter()
            .fold(0, |number, &byte| number << 8 | u64::from(byte)))
    }

    fn u8(&mut self) -> Result<u8, HeifError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, HeifError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, HeifError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, HeifError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    fn fourcc(&mut self) -> Result<[u8; 4], HeifError> {
        self.array()
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], HeifError> {
        let taken = self.take(N)?;
        Ok(taken.try_into().expect("taken as long as asked"))
    }

    fn id(&mut self, version: u8) -> Result<u32, HeifError> {
        if version == 0 {
            self.u16().map(u32::from)
        } else {
            self.u32()
        }
    }

    fn full(&mut self) -> Result<(u8, u32), HeifError> {
        let word = self.u32()?;
        Ok(((word >> 24) as u8, word & 0x00FF_FFFF))
    }
}

struct Location {
    in_meta: bool,
    extents: Vec<(u64, u64)>,
}

#[derive(Clone, Copy)]
enum Property<'a> {
    Hevc(&'a [u8]),
    Av1(&'a [u8]),
    Auxiliary(&'a [u8]),
    Size(u32, u32),
    Turn(u8),
    Mirror(bool),
    Crop(Crop),
    Colours(Colour),
    Profile(&'a [u8]),
    Other,
}

#[derive(Clone, Copy)]
struct Crop {
    width: (u32, u32),
    height: (u32, u32),
    left: (i32, u32),
    top: (i32, u32),
}

struct Tile {
    id: u32,
    at: (u32, u32),
}

struct File<'a> {
    data: &'a [u8],
    primary: u32,
    kinds: HashMap<u32, [u8; 4]>,
    locations: HashMap<u32, Location>,
    tiles: HashMap<u32, Vec<u32>>,
    auxiliary: Vec<(u32, Vec<u32>)>,
    premultiplied: Vec<(u32, Vec<u32>)>,
    properties: Vec<Property<'a>>,
    associated: HashMap<u32, Vec<usize>>,
    own_data: &'a [u8],
}

impl<'a> File<'a> {
    fn read(data: &'a [u8]) -> Result<Self, HeifError> {
        let meta = boxes(data)?
            .into_iter()
            .find(|found| found.kind == *b"meta")
            .ok_or(HeifError::NoMeta)?;
        let mut reader = Reader::new(meta.body);
        reader.full()?;
        let mut file = Self {
            data,
            primary: 0,
            kinds: HashMap::new(),
            locations: HashMap::new(),
            tiles: HashMap::new(),
            auxiliary: Vec::new(),
            premultiplied: Vec::new(),
            properties: Vec::new(),
            associated: HashMap::new(),
            own_data: &[],
        };
        let mut primary = None;
        for found in boxes(reader.rest())? {
            let mut reader = Reader::new(found.body);
            match &found.kind {
                b"pitm" => {
                    let (version, _) = reader.full()?;
                    primary = Some(reader.id(version)?);
                }
                b"iinf" => file.read_infos(&mut reader)?,
                b"iloc" => file.read_locations(&mut reader)?,
                b"iref" => file.read_references(&mut reader)?,
                b"iprp" => file.read_properties(found.body)?,
                b"idat" => file.own_data = found.body,
                _ => {}
            }
        }
        file.primary = primary.ok_or(HeifError::NoPrimary)?;
        Ok(file)
    }

    fn read_infos(&mut self, reader: &mut Reader<'a>) -> Result<(), HeifError> {
        let (version, _) = reader.full()?;
        if version == 0 {
            reader.u16()?;
        } else {
            reader.u32()?;
        }
        for info in boxes(reader.rest())? {
            let mut reader = Reader::new(info.body);
            let (version, _) = reader.full()?;
            if info.kind != *b"infe" || version < 2 {
                continue;
            }
            let id = if version == 2 {
                u32::from(reader.u16()?)
            } else {
                reader.u32()?
            };
            reader.u16()?;
            self.kinds.insert(id, reader.fourcc()?);
        }
        Ok(())
    }

    fn read_locations(&mut self, reader: &mut Reader<'a>) -> Result<(), HeifError> {
        let (version, _) = reader.full()?;
        let sizes = reader.u16()?;
        let nibble = |shift: u16| usize::from(sizes >> shift & 0xF);
        let (offset_size, length_size, base_size) = (nibble(12), nibble(8), nibble(4));
        let index_size = if version == 0 { 0 } else { nibble(0) };
        if let Some(&size) = [offset_size, length_size, base_size, index_size]
            .iter()
            .find(|size| ![0, 4, 8].contains(*size))
        {
            return Err(HeifError::FieldSize(size));
        }
        let count = if version < 2 {
            u32::from(reader.u16()?)
        } else {
            reader.u32()?
        };
        for _ in 0..count {
            let id = if version < 2 {
                u32::from(reader.u16()?)
            } else {
                reader.u32()?
            };
            let method = if version == 0 { 0 } else { reader.u16()? & 0xF };
            reader.u16()?;
            let base = reader.number(base_size)?;
            let mut extents = Vec::new();
            for _ in 0..reader.u16()? {
                reader.number(index_size)?;
                let offset = reader.number(offset_size)?;
                let length = reader.number(length_size)?;
                let offset = base.checked_add(offset).ok_or(HeifError::OffsetOverflow)?;
                extents.push((offset, length));
            }
            // Items made of other items' bytes are no pictures read here.
            if method < 2 {
                self.locations.insert(
                    id,
                    Location {
                        in_meta: method == 1,
                        extents,
                    },
                );
            }
        }
        Ok(())
    }

    fn read_references(&mut self, reader: &mut Reader<'a>) -> Result<(), HeifError> {
        let (version, _) = reader.full()?;
        for reference in boxes(reader.rest())? {
            let mut reader = Reader::new(reference.body);
            let from = reader.id(version)?;
            let count = reader.u16()?;
            let to = (0..count)
                .map(|_| reader.id(version))
                .collect::<Result<Vec<_>, _>>()?;
            match &reference.kind {
                b"dimg" => {
                    self.tiles.insert(from, to);
                }
                b"auxl" => self.auxiliary.push((from, to)),
                b"prem" => self.premultiplied.push((from, to)),
                _ => {}
            }
        }
        Ok(())
    }

    fn read_properties(&mut self, body: &'a [u8]) -> Result<(), HeifError> {
        for found in boxes(body)? {
            let mut reader = Reader::new(found.body);
            match &found.kind {
                b"ipco" => {
                    for property in boxes(found.body)? {
                        self.properties.push(property_of(property)?);
                    }
                }
                b"ipma" => {
                    let (version, flags) = reader.full()?;
                    for _ in 0..reader.u32()? {
                        let id = reader.id(version)?;
                        let mut places = Vec::new();
                        for _ in 0..reader.u8()? {
                            let index = if flags & 1 == 0 {
                                usize::from(reader.u8()? & 0x7F)
                            } else {
                                usize::from(reader.u16()? & 0x7FFF)
                            };
                            // Index 0 says no property.
                            if let Some(place) = index.checked_sub(1) {
                                places.push(place);
                            }
                        }
                        self.associated.entry(id).or_default().extend(places);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn properties_of(&self, id: u32) -> impl Iterator<Item = Property<'a>> + '_ {
        (self.associated.get(&id).into_iter().flatten())
            .filter_map(|&place| self.properties.get(place).copied())
    }

    fn bytes(&self, id: u32) -> Result<Vec<u8>, HeifError> {
        let location = self.locations.get(&id).ok_or(HeifError::NoLocation(id))?;
        let from = if location.in_meta {
            self.own_data
        } else {
            self.data
        };
        let limit = from
            .len()
            .min(usize::try_from(MAX_READ).unwrap_or(usize::MAX));
        let mut bytes = Vec::new();
        for &(offset, length) in &location.extents {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            // A length of 0 runs to the end.
            let end = match length {
                0 => Some(from.len()),
                length => usize::try_from(length)
                    .ok()
                    .and_then(|length| start.checked_add(length)),
            };
            let extent = end
                .filter(|&end| start <= end && end <= from.len())
                .map(|end| &from[start..end])
                .ok_or(HeifError::PastEnd(id))?;
            if bytes
                .len()
                .checked_add(extent.len())
                .is_none_or(|total| total > limit)
            {
                return Err(HeifError::Bytes(
                    (bytes.len() as u64).saturating_add(extent.len() as u64),
                ));
            }
            bytes.extend_from_slice(extent);
        }
        Ok(bytes)
    }

    fn primary(&self, threads: usize) -> Result<Picture, HeifError> {
        let id = self.primary;
        let (width, height, tiles) = self.layout(id)?;
        // A grid's colors are said of it, else of its pictures.
        let signalled = |of: u32| {
            self.properties_of(of).find_map(|property| match property {
                Property::Colours(signalled) => Some(signalled),
                _ => None,
            })
        };
        let profile = |of: u32| {
            self.properties_of(of).find_map(|property| match property {
                Property::Profile(profile) => Some(profile),
                _ => None,
            })
        };
        let first = tiles.first().map_or(id, |tile| tile.id);
        let colours = signalled(id).or_else(|| signalled(first));
        let profile = profile(id).or_else(|| profile(first));
        let mut picture = self.painted(&tiles, colours, blank((width, height))?, threads)?;
        if let Some(alpha) = self.alpha_of(id) {
            let (alpha_width, alpha_height, alpha_tiles) = self.layout(alpha)?;
            if (alpha_width, alpha_height) != (width, height) {
                return Err(HeifError::AlphaSize {
                    width,
                    height,
                    alpha_width,
                    alpha_height,
                });
            }
            let first = alpha_tiles.first().map_or(alpha, |tile| tile.id);
            let range = signalled(alpha).or_else(|| signalled(first));
            let clear = self.painted(&alpha_tiles, range, blank((width, height))?, threads)?;
            for (pixel, grey) in picture
                .pixels
                .chunks_exact_mut(4)
                .zip(clear.pixels.chunks_exact(4))
            {
                pixel[3] = grey[0];
            }
            if self
                .premultiplied
                .iter()
                .any(|(colours, by)| *colours == id && by.contains(&alpha))
            {
                straightened(&mut picture);
            }
        }
        if let Some(profile) = profile {
            colour::from_profile(&mut picture, profile);
        } else if let Some(colours) = colours {
            colour::from_signalled(&mut picture, colours);
        }
        for property in self.properties_of(id) {
            picture = match property {
                Property::Crop(crop) => cropped(picture, crop),
                Property::Turn(quarters) => turned(picture, quarters),
                Property::Mirror(top_to_bottom) => mirrored(picture, top_to_bottom),
                _ => picture,
            };
        }
        Ok(picture)
    }

    fn layout(&self, id: u32) -> Result<(u32, u32, Vec<Tile>), HeifError> {
        let (width, height, tiles) = match self.kinds.get(&id) {
            Some(b"hvc1" | b"av01") => {
                let (width, height) = self.size(id)?;
                (width, height, vec![Tile { id, at: (0, 0) }])
            }
            Some(b"grid") => self.grid(id)?,
            Some(kind) => return Err(HeifError::Kind(name(*kind))),
            None => return Err(HeifError::NotPicture(id)),
        };
        decoded_bytes(width, height)?;
        Ok((width, height, tiles))
    }

    fn alpha_of(&self, id: u32) -> Option<u32> {
        const ALPHA: [&[u8]; 2] = [
            b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha",
            b"urn:mpeg:hevc:2015:auxid:1",
        ];
        self.auxiliary
            .iter()
            .filter(|(_, of)| of.contains(&id))
            .map(|&(auxiliary, _)| auxiliary)
            .find(|&auxiliary| {
                self.properties_of(auxiliary).any(
                    |property| matches!(property, Property::Auxiliary(urn) if ALPHA.contains(&urn)),
                )
            })
    }

    fn size(&self, id: u32) -> Result<(u32, u32), HeifError> {
        self.properties_of(id)
            .find_map(|property| match property {
                Property::Size(width, height) => Some((width, height)),
                _ => None,
            })
            .ok_or(HeifError::NoSize(id))
    }

    fn grid(&self, id: u32) -> Result<(u32, u32, Vec<Tile>), HeifError> {
        let bytes = self.bytes(id)?;
        let mut reader = Reader::new(&bytes);
        reader.u8()?;
        let long = reader.u8()? & 1 == 1;
        let rows = u32::from(reader.u8()?) + 1;
        let columns = u32::from(reader.u8()?) + 1;
        let side = if long { 4 } else { 2 };
        let width = u32::try_from(reader.number(side)?).map_err(|_| HeifError::GridWidth)?;
        let height = u32::try_from(reader.number(side)?).map_err(|_| HeifError::GridHeight)?;
        decoded_bytes(width, height)?;
        let tiles = self.tiles.get(&id).map_or(&[][..], Vec::as_slice);
        if tiles.len() != (rows * columns) as usize {
            return Err(HeifError::GridCount {
                columns,
                rows,
                count: tiles.len(),
            });
        }
        let (tile_width, tile_height) = self.size(tiles[0])?;
        if tile_width == 0 || tile_height == 0 {
            return Err(HeifError::Size {
                width: tile_width,
                height: tile_height,
            });
        }
        let placed = (tiles.iter().enumerate())
            .map(|(at, &tile)| {
                let at = at as u32;
                let x = (at % columns)
                    .checked_mul(tile_width)
                    .filter(|&x| x < width)
                    .ok_or(HeifError::GridWidth)?;
                let y = (at / columns)
                    .checked_mul(tile_height)
                    .filter(|&y| y < height)
                    .ok_or(HeifError::GridHeight)?;
                Ok(Tile {
                    id: tile,
                    at: (x, y),
                })
            })
            .collect::<Result<Vec<_>, HeifError>>()?;
        Ok((width, height, placed))
    }

    fn painted(
        &self,
        tiles: &[Tile],
        signalled: Option<Colour>,
        picture: Picture,
        threads: usize,
    ) -> Result<Picture, HeifError> {
        let size = (picture.width, picture.height);
        // A picture alone decodes on every thread where its decoder can.
        let each = (threads / tiles.len().max(1)).max(1);
        let next = AtomicUsize::new(0);
        let picture = Mutex::new(picture);
        let paint = || -> Result<(), HeifError> {
            while let Some(tile) = tiles.get(next.fetch_add(1, Ordering::Relaxed)) {
                let piece = self.piece(tile, signalled, size, each).inspect_err(|_| {
                    next.store(tiles.len(), Ordering::Relaxed);
                })?;
                let mut picture = picture.lock().unwrap_or_else(PoisonError::into_inner);
                pasted(&mut picture, &piece, tile.at);
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            // A thread that cannot be started leaves its pictures to the
            // others.
            let helpers: Vec<_> = (1..threads.min(tiles.len()))
                .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, paint).ok())
                .collect();
            let painted = paint();
            helpers
                .into_iter()
                .map(|helper| {
                    helper
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .fold(painted, Result::and)
        })?;
        Ok(picture.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    fn piece(
        &self,
        tile: &Tile,
        signalled: Option<Colour>,
        size: (u32, u32),
        threads: usize,
    ) -> Result<Picture, HeifError> {
        let id = tile.id;
        let coding = self
            .properties_of(id)
            .find(|property| matches!(property, Property::Hevc(_) | Property::Av1(_)));
        let bytes = self.bytes(id)?;
        let room = (
            size.0.saturating_sub(tile.at.0),
            size.1.saturating_sub(tile.at.1),
        );
        let max_pixels = self.item_pixel_limit(id);
        match (self.kinds.get(&id), coding) {
            (Some(b"hvc1"), Some(Property::Hevc(coding))) => {
                let (length_size, sets) = parameter_sets(coding)?;
                let mut units = Vec::new();
                let mut reader = Reader::new(&bytes);
                while reader.at < bytes.len() {
                    let length = usize::try_from(reader.number(length_size)?)
                        .map_err(|_| HeifError::UnitLength)?;
                    units.push(reader.take(length)?);
                }
                for unit in sets.iter().chain(units.iter()) {
                    check_hevc_sps(unit, id, max_pixels)?;
                }
                let mut decoder = De265::new()?;
                for set in sets {
                    decoder.push(set)?;
                }
                for unit in units {
                    decoder.push(unit)?;
                }
                decoder.flush()?;
                let frame = decoder.picture()?.ok_or(HeifError::NoDecodedPicture(id))?;
                cut(&frame.planes(), signalled, room)
            }
            (Some(b"av01"), Some(Property::Av1(coding))) => {
                // The OBUs after the first four bytes, a sequence header
                // where there is one, go before the picture's own.
                let mut coded = coding.get(4..).unwrap_or_default().to_vec();
                coded.extend_from_slice(&bytes);
                let mut decoder = Dav1d::with_limit(threads, max_pixels)?;
                let frame = decoder.decode(&coded)?;
                cut(&frame.planes(), signalled, room)
            }
            _ => Err(HeifError::Coding(id)),
        }
    }

    fn item_pixel_limit(&self, id: u32) -> u32 {
        let cap = MAX_DECODED / 4;
        let pixels = self
            .size(id)
            .ok()
            .and_then(|(w, h)| {
                u64::from(w.saturating_add(64)).checked_mul(u64::from(h.saturating_add(64)))
            })
            .map_or(cap, |budget| budget.min(cap));
        u32::try_from(pixels).unwrap_or(u32::MAX)
    }
}

fn check_hevc_sps(unit: &[u8], item: u32, max_pixels: u32) -> Result<(), HeifError> {
    if unit.len() < 2 {
        return Ok(());
    }
    let nal_type = (unit[0] >> 1) & 0x3F;
    if nal_type != meridian_video::h265::SPS {
        return Ok(());
    }
    let (width, height) =
        meridian_video::h265::sps_size(unit).map_err(|_| HeifError::Coding(item))?;
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || pixels > u64::from(max_pixels) {
        return Err(HeifError::Size { width, height });
    }
    Ok(())
}

fn cut(
    decoded: &Planes<'_>,
    signalled: Option<Colour>,
    room: (u32, u32),
) -> Result<Picture, HeifError> {
    let width = decoded.luma.width.min(room.0);
    let height = decoded.luma.height.min(room.1);
    let mut piece = Picture {
        width,
        height,
        pixels: vec![0; width as usize * height as usize * 4],
    };
    colour::paint(decoded, signalled, &mut piece, (0, 0))?;
    Ok(piece)
}

fn decoded_bytes(width: u32, height: u32) -> Result<usize, HeifError> {
    if width == 0 || height == 0 {
        return Err(HeifError::Size { width, height });
    }
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
        .filter(|&bytes| bytes <= MAX_DECODED)
        .ok_or(HeifError::Size { width, height })?;
    usize::try_from(bytes).map_err(|_| HeifError::Bytes(bytes))
}

fn blank((width, height): (u32, u32)) -> Result<Picture, HeifError> {
    Ok(Picture {
        width,
        height,
        pixels: vec![0; decoded_bytes(width, height)?],
    })
}

fn straightened(picture: &mut Picture) {
    for pixel in picture.pixels.chunks_exact_mut(4) {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            if let Some(straight) = (u16::from(*channel) * 255 + alpha / 2).checked_div(alpha) {
                *channel = u8::try_from(straight).unwrap_or(u8::MAX);
            }
        }
    }
}

fn pasted(picture: &mut Picture, piece: &Picture, at: (u32, u32)) {
    let row = piece.width as usize * 4;
    if row == 0 {
        return;
    }
    let stride = picture.width as usize * 4;
    for (y, line) in piece.pixels.chunks_exact(row).enumerate() {
        let start = (at.1 as usize + y) * stride + at.0 as usize * 4;
        picture.pixels[start..start + row].copy_from_slice(line);
    }
}

fn property_of(found: Bx<'_>) -> Result<Property<'_>, HeifError> {
    let mut reader = Reader::new(found.body);
    Ok(match &found.kind {
        b"hvcC" => Property::Hevc(found.body),
        b"av1C" => Property::Av1(found.body),
        b"auxC" => {
            reader.full()?;
            let urn = reader.rest();
            Property::Auxiliary(urn.split(|&byte| byte == 0).next().unwrap_or(urn))
        }
        b"ispe" => {
            reader.full()?;
            Property::Size(reader.u32()?, reader.u32()?)
        }
        b"irot" => Property::Turn(reader.u8()? & 3),
        b"imir" => Property::Mirror(reader.u8()? & 1 == 0),
        b"clap" => {
            let mut fraction = || Ok::<_, HeifError>((reader.u32()?, reader.u32()?));
            let (width, height) = (fraction()?, fraction()?);
            let (left, top) = (fraction()?, fraction()?);
            Property::Crop(Crop {
                width,
                height,
                left: (left.0.cast_signed(), left.1),
                top: (top.0.cast_signed(), top.1),
            })
        }
        b"colr" => match &reader.fourcc()? {
            b"nclx" => {
                let primaries = reader.u16()?;
                let transfer = reader.u16()?;
                let matrix = reader.u16()?;
                let full_range = reader.u8()? & 0x80 != 0;
                let number = |number: u16| u8::try_from(number).unwrap_or(2);
                Property::Colours(Colour {
                    primaries: number(primaries),
                    transfer: number(transfer),
                    matrix: number(matrix),
                    full_range,
                })
            }
            b"prof" | b"rICC" => Property::Profile(reader.rest()),
            _ => Property::Other,
        },
        _ => Property::Other,
    })
}

fn parameter_sets(coding: &[u8]) -> Result<(usize, Vec<&[u8]>), HeifError> {
    let mut reader = Reader::new(coding);
    reader.take(21)?;
    let length_size = usize::from(reader.u8()? & 3) + 1;
    let mut sets = Vec::new();
    for _ in 0..reader.u8()? {
        reader.u8()?;
        for _ in 0..reader.u16()? {
            let length = usize::from(reader.u16()?);
            sets.push(reader.take(length)?);
        }
    }
    Ok((length_size, sets))
}

fn cropped(picture: Picture, crop: Crop) -> Picture {
    let fraction = |(top, bottom): (i64, u32)| {
        if bottom == 0 {
            None
        } else {
            Some(top as f64 / f64::from(bottom))
        }
    };
    let (full_width, full_height) = (f64::from(picture.width), f64::from(picture.height));
    let (Some(width), Some(height), Some(left), Some(top)) = (
        fraction((i64::from(crop.width.0), crop.width.1)),
        fraction((i64::from(crop.height.0), crop.height.1)),
        fraction((i64::from(crop.left.0), crop.left.1)),
        fraction((i64::from(crop.top.0), crop.top.1)),
    ) else {
        return picture;
    };
    let width = width.round().clamp(1.0, full_width);
    let height = height.round().clamp(1.0, full_height);
    let left = (left + (full_width - width) / 2.0)
        .round()
        .clamp(0.0, full_width - width);
    let top = (top + (full_height - height) / 2.0)
        .round()
        .clamp(0.0, full_height - height);
    let (width, height, left, top) = (width as u32, height as u32, left as u32, top as u32);
    if (width, height) == (picture.width, picture.height) {
        return picture;
    }
    let row = picture.width as usize * 4;
    let pixels = (0..height as usize)
        .flat_map(|y| {
            let start = (top as usize + y) * row + left as usize * 4;
            picture.pixels[start..start + width as usize * 4]
                .iter()
                .copied()
        })
        .collect();
    Picture {
        width,
        height,
        pixels,
    }
}

fn turned(picture: Picture, quarters: u8) -> Picture {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let from = |x: usize, y: usize| {
        let at = (y * width + x) * 4;
        &picture.pixels[at..at + 4]
    };
    let (to_width, to_height) = match quarters {
        1 | 3 => (height, width),
        2 => (width, height),
        _ => return picture,
    };
    let mut pixels = Vec::with_capacity(picture.pixels.len());
    for y in 0..to_height {
        for x in 0..to_width {
            pixels.extend_from_slice(match quarters {
                1 => from(width - 1 - y, x),
                2 => from(width - 1 - x, height - 1 - y),
                _ => from(y, height - 1 - x),
            });
        }
    }
    Picture {
        width: to_width as u32,
        height: to_height as u32,
        pixels,
    }
}

fn mirrored(mut picture: Picture, top_to_bottom: bool) -> Picture {
    let row = picture.width as usize * 4;
    if top_to_bottom {
        let rows: Vec<&[u8]> = picture.pixels.chunks_exact(row).rev().collect();
        picture.pixels = rows.concat();
    } else {
        for line in picture.pixels.chunks_exact_mut(row) {
            let pixels: Vec<[u8; 4]> = line
                .chunks_exact(4)
                .rev()
                .map(|pixel| pixel.try_into().expect("four bytes"))
                .collect();
            line.copy_from_slice(pixels.as_flattened());
        }
    }
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        let size = u32::try_from(8 + body.len()).expect("a small box");
        [&size.to_be_bytes()[..], &kind, body].concat()
    }

    fn located(offset_size: u8) -> Vec<u8> {
        let mut iloc = vec![0, 0, 0, 0, offset_size << 4 | 4, 0, 0, 1, 0, 1, 0, 0, 0, 1];
        iloc.extend(std::iter::repeat_n(0, usize::from(offset_size)));
        iloc.extend([0, 0, 0, 16]);
        boxed(
            *b"meta",
            &[&[0, 0, 0, 0], &boxed(*b"iloc", &iloc)[..]].concat(),
        )
    }

    #[test]
    fn item_locations_take_numbers_of_no_size_but_0_4_and_8() {
        assert!(matches!(
            File::read(&located(9)).err(),
            Some(HeifError::FieldSize(9))
        ));
        assert!(matches!(
            File::read(&located(4)).err(),
            Some(HeifError::NoPrimary)
        ));
        assert!(matches!(
            Reader::new(&[0; 9]).number(9),
            Err(HeifError::FieldSize(9))
        ));
    }

    fn write_ue(bits: &mut Vec<u8>, value: u32) {
        let code = u64::from(value) + 1;
        let len = 64 - code.leading_zeros();
        for _ in 0..(len - 1) {
            bits.push(0);
        }
        for shift in (0..len).rev() {
            bits.push(((code >> shift) & 1) as u8);
        }
    }

    fn synthetic_sps(chroma_format: u32, width: u32, height: u32) -> Vec<u8> {
        let mut bits = Vec::new();
        // vps_id (4) + max_sub_layers_minus1 (3) + temporal_nesting (1)
        bits.extend([0, 0, 0, 0, 0, 0, 0, 1]);
        // general_profile_tier_level: 11 bytes + general_level_idc (1 byte) = 96 bits
        bits.extend(std::iter::repeat_n(0u8, 96));
        write_ue(&mut bits, 0);
        write_ue(&mut bits, chroma_format);
        if chroma_format == 3 {
            bits.push(0);
        }
        write_ue(&mut bits, width);
        write_ue(&mut bits, height);
        let mut nal = vec![meridian_video::h265::SPS << 1, 1];
        for chunk in bits.chunks(8) {
            let mut byte = 0u8;
            for (i, &bit) in chunk.iter().enumerate() {
                byte |= bit << (7 - i);
            }
            nal.push(byte);
        }
        nal
    }

    #[test]
    fn hevc_sps_precheck_refuses_oversized_and_allows_monochrome_within_budget() {
        let small_alpha = synthetic_sps(0, 512, 512);
        assert!(check_hevc_sps(&small_alpha, 1, 1_000_000).is_ok());

        let bomb = synthetic_sps(1, 32_768, 32_768);
        assert!(matches!(
            check_hevc_sps(&bomb, 1, 1_000_000),
            Err(HeifError::Size {
                width: 32_768,
                height: 32_768
            })
        ));
    }

    fn ispe_box(width: u32, height: u32) -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0];
        body.extend(width.to_be_bytes());
        body.extend(height.to_be_bytes());
        boxed(*b"ispe", &body)
    }

    fn heif_with_ispe(width: u32, height: u32) -> Vec<u8> {
        let pitm = boxed(*b"pitm", &[0, 0, 0, 0, 0, 1]);
        let infe = boxed(*b"infe", &[2, 0, 0, 0, 0, 1, 0, 0, b'h', b'v', b'c', b'1']);
        let iinf = boxed(*b"iinf", &[&[0, 0, 0, 0, 0, 1][..], &infe].concat());
        let ipco = boxed(*b"ipco", &ispe_box(width, height));
        let ipma = boxed(*b"ipma", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1]);
        let iprp = boxed(*b"iprp", &[ipco, ipma].concat());
        boxed(*b"meta", &[&[0, 0, 0, 0][..], &pitm, &iinf, &iprp].concat())
    }

    fn heif_with_grid(width: u32, height: u32, columns: u8, tile_size: (u32, u32)) -> Vec<u8> {
        let pitm = boxed(*b"pitm", &[0, 0, 0, 0, 0, 1]);
        let grid_infe = boxed(*b"infe", &[2, 0, 0, 0, 0, 1, 0, 0, b'g', b'r', b'i', b'd']);
        let tile_infe = boxed(*b"infe", &[2, 0, 0, 0, 0, 2, 0, 0, b'h', b'v', b'c', b'1']);
        let iinf = boxed(
            *b"iinf",
            &[&[0, 0, 0, 0, 0, 2][..], &grid_infe, &tile_infe].concat(),
        );
        let mut grid_body = vec![0, 1, 0, columns - 1];
        grid_body.extend(width.to_be_bytes());
        grid_body.extend(height.to_be_bytes());
        let idat = boxed(*b"idat", &grid_body);
        let iloc = boxed(
            *b"iloc",
            &[
                1, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 12,
            ],
        );
        let mut dimg_body = vec![0, 1];
        dimg_body.extend(u16::from(columns).to_be_bytes());
        for _ in 0..columns {
            dimg_body.extend([0, 2]);
        }
        let dimg = boxed(*b"dimg", &dimg_body);
        let iref = boxed(*b"iref", &[&[0, 0, 0, 0][..], &dimg].concat());
        let ipco = boxed(*b"ipco", &ispe_box(tile_size.0, tile_size.1));
        let ipma = boxed(*b"ipma", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 1, 1]);
        let iprp = boxed(*b"iprp", &[ipco, ipma].concat());
        boxed(
            *b"meta",
            &[&[0, 0, 0, 0][..], &pitm, &iinf, &iloc, &idat, &iref, &iprp].concat(),
        )
    }

    #[test]
    fn ispe_and_grid_reject_overflowing_and_zero_dimensions() {
        for (width, height) in [(0x8000_0000, 0x8000_0000), (0, 1), (1, 0)] {
            assert!(
                matches!(
                    decode(&heif_with_ispe(width, height), 1),
                    Err(DecodeError::Decode(HeifError::Size {
                        width: got_width,
                        height: got_height,
                    })) if got_width == width && got_height == height
                ),
                "ispe {width}x{height} should be rejected"
            );
            assert!(
                matches!(
                    decode(&heif_with_grid(width, height, 1, (64, 64)), 1),
                    Err(DecodeError::Decode(HeifError::Size {
                        width: got_width,
                        height: got_height,
                    })) if got_width == width && got_height == height
                ),
                "grid {width}x{height} should be rejected"
            );
        }
    }

    #[test]
    fn grid_rejects_overflowing_tile_offset() {
        assert!(matches!(
            decode(&heif_with_grid(64, 64, 3, (0x8000_0000, 64)), 1),
            Err(DecodeError::Decode(HeifError::GridWidth))
        ));
    }

    #[test]
    fn grid_rejects_zero_and_out_of_bounds_tile_dimensions() {
        assert!(matches!(
            decode(&heif_with_grid(64, 64, 2, (0x4000_0000, 64)), 1),
            Err(DecodeError::Decode(HeifError::GridWidth))
        ));
        assert!(matches!(
            decode(&heif_with_grid(64, 64, 2, (0, 64)), 1),
            Err(DecodeError::Decode(HeifError::Size {
                width: 0,
                height: 64,
            }))
        ));
    }

    #[test]
    fn item_extents_cannot_amplify_past_source_size() {
        let pitm = boxed(*b"pitm", &[0, 0, 0, 0, 0, 1]);
        let mut iloc = vec![0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 4];
        for _ in 0..4 {
            iloc.extend([0, 0, 0, 0, 0, 0, 0, 0]);
        }
        let meta = boxed(
            *b"meta",
            &[&[0, 0, 0, 0][..], &pitm, &boxed(*b"iloc", &iloc)].concat(),
        );
        let file = File::read(&meta).expect("valid meta box");
        assert!(
            matches!(file.bytes(1), Err(HeifError::Bytes(_))),
            "repeated full-file extents should be rejected"
        );
    }

    #[test]
    fn blank_rejects_zero_and_overflowing_dimensions() {
        for (width, height) in [(0, 1), (1, 0), (0x8000_0000, 0x8000_0000)] {
            assert!(
                matches!(
                    blank((width, height)),
                    Err(HeifError::Size {
                        width: got_width,
                        height: got_height,
                    }) if got_width == width && got_height == height
                ),
                "blank {width}x{height} should be rejected"
            );
        }
    }
}
