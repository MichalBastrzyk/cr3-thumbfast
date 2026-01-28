use std::ops::Range;
use std::path::Path;

#[cfg(feature = "mmap")]
use std::fs::File;

#[cfg(feature = "mmap")]
use memmap2::Mmap;

const DEFAULT_TARGET_BYTES: u64 = 2_500_000;
const CRAW_SAMPLE_HEADER_LEN: usize = 82;

const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
const CANON_PREVIEW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbSource {
    CanonPreviewUuid,
    CanonThmbUuid,
    JpegTrack,
}

#[derive(Clone, Copy, Debug)]
pub struct ThumbInfo {
    pub offset: u64,
    pub length: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub source: ThumbSource,
}

#[derive(Clone, Copy, Debug)]
pub enum Target {
    Closest(u64),
    Range { min: u64, max: u64 },
}

impl Default for Target {
    fn default() -> Self {
        Target::Closest(DEFAULT_TARGET_BYTES)
    }
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Format(&'static str),
    NoThumbnail,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(err) => write!(f, "io error: {err}"),
            Error::Format(msg) => write!(f, "format error: {msg}"),
            Error::NoThumbnail => write!(f, "no thumbnail found"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct Thumbnail {
    pub info: ThumbInfo,
    bytes: ThumbBytes,
}

impl Thumbnail {
    pub fn bytes(&self) -> &[u8] {
        match &self.bytes {
            ThumbBytes::Owned(data) => data.as_slice(),
            #[cfg(feature = "mmap")]
            ThumbBytes::Mapped(mmap, range) => &mmap[range.start..range.end],
        }
    }
}

enum ThumbBytes {
    #[allow(dead_code)]
    Owned(Vec<u8>),
    #[cfg(feature = "mmap")]
    Mapped(Mmap, Range<usize>),
}

pub fn default_target_bytes() -> u64 {
    DEFAULT_TARGET_BYTES
}

pub fn list_thumbnails<P: AsRef<Path>>(path: P) -> Result<Vec<ThumbInfo>> {
    #[cfg(feature = "mmap")]
    {
        let file = File::open(path.as_ref())?;
        let mmap = unsafe { Mmap::map(&file)? };
        parse_thumbnails(&mmap)
    }

    #[cfg(not(feature = "mmap"))]
    {
        let data = std::fs::read(path.as_ref())?;
        parse_thumbnails(&data)
    }
}

pub fn extract_best_thumbnail<P: AsRef<Path>>(path: P, target: Target) -> Result<Thumbnail> {
    #[cfg(feature = "mmap")]
    {
        let file = File::open(path.as_ref())?;
        let mmap = unsafe { Mmap::map(&file)? };
        let candidates = parse_thumbnails(&mmap)?;
        let info = select_best(&candidates, target).ok_or(Error::NoThumbnail)?;
        let range = slice_range(info, mmap.len())?;
        Ok(Thumbnail {
            info,
            bytes: ThumbBytes::Mapped(mmap, range),
        })
    }

    #[cfg(not(feature = "mmap"))]
    {
        let data = std::fs::read(path.as_ref())?;
        let candidates = parse_thumbnails(&data)?;
        let info = select_best(&candidates, target).ok_or(Error::NoThumbnail)?;
        let range = slice_range(info, data.len())?;
        let bytes = data[range.start..range.end].to_vec();
        Ok(Thumbnail {
            info,
            bytes: ThumbBytes::Owned(bytes),
        })
    }
}

fn slice_range(info: ThumbInfo, data_len: usize) -> Result<Range<usize>> {
    let start = usize::try_from(info.offset).map_err(|_| Error::Format("offset too large"))?;
    let length = usize::try_from(info.length).map_err(|_| Error::Format("length too large"))?;
    let end = start.saturating_add(length);
    if end > data_len {
        return Err(Error::Format("thumbnail out of bounds"));
    }
    Ok(start..end)
}

fn select_best(candidates: &[ThumbInfo], target: Target) -> Option<ThumbInfo> {
    match target {
        Target::Closest(target_bytes) => {
            let mut best: Option<(u64, u64, ThumbInfo)> = None;
            for candidate in candidates {
                let delta = if candidate.length >= target_bytes {
                    candidate.length - target_bytes
                } else {
                    target_bytes - candidate.length
                };
                match best {
                    None => best = Some((delta, candidate.length, *candidate)),
                    Some((best_delta, best_len, _)) => {
                        if delta < best_delta
                            || (delta == best_delta && candidate.length > best_len)
                        {
                            best = Some((delta, candidate.length, *candidate));
                        }
                    }
                }
            }
            best.map(|(_, _, info)| info)
        }
        Target::Range { min, max } => {
            let mut best: Option<ThumbInfo> = None;
            for candidate in candidates {
                if candidate.length < min || candidate.length > max {
                    continue;
                }
                if best.map_or(true, |current| candidate.length > current.length) {
                    best = Some(*candidate);
                }
            }
            best
        }
    }
}

#[derive(Default)]
struct TrackContext {
    is_jpeg: bool,
    stsc: Vec<StscEntry>,
    sample_sizes: Vec<u32>,
    sample_size_fixed: Option<u32>,
    sample_count: u32,
    chunk_offsets: Vec<u64>,
}

#[derive(Clone, Copy)]
struct StscEntry {
    first_chunk: u32,
    samples_per_chunk: u32,
}

fn parse_thumbnails(data: &[u8]) -> Result<Vec<ThumbInfo>> {
    let mut out = Vec::new();
    parse_top_level(data, &mut out)?;
    Ok(out)
}

fn parse_top_level(data: &[u8], out: &mut Vec<ThumbInfo>) -> Result<()> {
    let mut offset = 0usize;
    let end = data.len();
    while let Some(atom) = next_atom(data, offset, end) {
        match atom.typ {
            [b'u', b'u', b'i', b'd'] => parse_top_uuid(data, &atom, out)?,
            [b'm', b'o', b'o', b'v'] => {
                parse_moov(data, atom.content_start, atom.content_end, out)?
            }
            _ => {}
        }
        offset = atom.start + atom.size;
    }
    Ok(())
}

fn parse_top_uuid(data: &[u8], atom: &Atom, out: &mut Vec<ThumbInfo>) -> Result<()> {
    if atom.content_end - atom.content_start < 16 {
        return Ok(());
    }
    let uuid = &data[atom.content_start..atom.content_start + 16];
    if uuid != CANON_PREVIEW_UUID.as_slice() {
        return Ok(());
    }
    if atom.content_end - atom.content_start < 48 {
        return Ok(());
    }
    let xdata_start = atom.content_start + 16;
    let xdata_end = xdata_start + 32;
    if xdata_end > atom.content_end {
        return Ok(());
    }
    let xdata = &data[xdata_start..xdata_end];
    if &xdata[12..16] != b"PRVW" {
        return Ok(());
    }
    let offset = xdata_end;
    let length = atom.content_end - offset;
    if length == 0 {
        return Ok(());
    }
    let width = be_u16(xdata, 22).map(u32::from);
    let height = be_u16(xdata, 24).map(u32::from);
    push_candidate(
        out,
        ThumbInfo {
            offset: offset as u64,
            length: length as u64,
            width,
            height,
            source: ThumbSource::CanonPreviewUuid,
        },
    );
    Ok(())
}

fn parse_moov(data: &[u8], start: usize, end: usize, out: &mut Vec<ThumbInfo>) -> Result<()> {
    let mut offset = start;
    while let Some(atom) = next_atom(data, offset, end) {
        match atom.typ {
            [b't', b'r', b'a', b'k'] => {
                parse_trak(data, atom.content_start, atom.content_end, out)?
            }
            [b'u', b'u', b'i', b'd'] => parse_moov_uuid(data, &atom, out)?,
            _ => {}
        }
        offset = atom.start + atom.size;
    }
    Ok(())
}

fn parse_moov_uuid(data: &[u8], atom: &Atom, out: &mut Vec<ThumbInfo>) -> Result<()> {
    if atom.content_end - atom.content_start < 16 {
        return Ok(());
    }
    let uuid = &data[atom.content_start..atom.content_start + 16];
    if uuid != CANON_UUID.as_slice() {
        return Ok(());
    }
    let inner_start = atom.content_start + 16;
    if inner_start >= atom.content_end {
        return Ok(());
    }
    let mut offset = inner_start;
    while let Some(child) = next_atom(data, offset, atom.content_end) {
        if child.typ == *b"THMB" {
            parse_thmb(data, &child, out)?;
        }
        offset = child.start + child.size;
    }
    Ok(())
}

fn parse_thmb(data: &[u8], atom: &Atom, out: &mut Vec<ThumbInfo>) -> Result<()> {
    if atom.content_end - atom.content_start < 16 {
        return Ok(());
    }
    let xdata = &data[atom.content_start..atom.content_start + 16];
    let offset = atom.content_start + 16;
    let length = atom.content_end.saturating_sub(offset);
    if length == 0 {
        return Ok(());
    }
    let width = be_u16(xdata, 4).map(u32::from);
    let height = be_u16(xdata, 6).map(u32::from);
    push_candidate(
        out,
        ThumbInfo {
            offset: offset as u64,
            length: length as u64,
            width,
            height,
            source: ThumbSource::CanonThmbUuid,
        },
    );
    Ok(())
}

fn parse_trak(data: &[u8], start: usize, end: usize, out: &mut Vec<ThumbInfo>) -> Result<()> {
    let mut track = TrackContext::default();
    let mut offset = start;
    while let Some(atom) = next_atom(data, offset, end) {
        if atom.typ == *b"mdia" {
            parse_mdia(data, atom.content_start, atom.content_end, &mut track)?;
        }
        offset = atom.start + atom.size;
    }
    if track.is_jpeg {
        add_track_samples(&track, out)?;
    }
    Ok(())
}

fn parse_mdia(data: &[u8], start: usize, end: usize, track: &mut TrackContext) -> Result<()> {
    let mut offset = start;
    while let Some(atom) = next_atom(data, offset, end) {
        match atom.typ {
            [b'm', b'i', b'n', b'f'] => {
                parse_minf(data, atom.content_start, atom.content_end, track)?
            }
            _ => {}
        }
        offset = atom.start + atom.size;
    }
    Ok(())
}

fn parse_minf(data: &[u8], start: usize, end: usize, track: &mut TrackContext) -> Result<()> {
    let mut offset = start;
    while let Some(atom) = next_atom(data, offset, end) {
        if atom.typ == *b"stbl" {
            parse_stbl(data, atom.content_start, atom.content_end, track)?;
        }
        offset = atom.start + atom.size;
    }
    Ok(())
}

fn parse_stbl(data: &[u8], start: usize, end: usize, track: &mut TrackContext) -> Result<()> {
    let mut offset = start;
    while let Some(atom) = next_atom(data, offset, end) {
        match atom.typ {
            [b's', b't', b's', b'd'] => parse_stsd(data, &atom, track)?,
            [b's', b't', b's', b'c'] => parse_stsc(data, &atom, track)?,
            [b's', b't', b's', b'z'] => parse_stsz(data, &atom, track)?,
            [b's', b't', b'c', b'o'] => parse_stco(data, &atom, track)?,
            [b'c', b'o', b'6', b'4'] => parse_co64(data, &atom, track)?,
            _ => {}
        }
        offset = atom.start + atom.size;
    }
    Ok(())
}

fn parse_stsd(data: &[u8], atom: &Atom, track: &mut TrackContext) -> Result<()> {
    if atom.content_end - atom.content_start < 8 {
        return Ok(());
    }
    let mut offset = atom.content_start + 4;
    let entry_count = be_u32(data, offset).unwrap_or(0) as usize;
    offset += 4;
    for _ in 0..entry_count {
        if offset + 8 > atom.content_end {
            break;
        }
        let entry_size = be_u32(data, offset).unwrap_or(0) as usize;
        let entry_type = slice_type(data, offset + 4);
        if entry_size < 8 || offset + entry_size > atom.content_end {
            break;
        }
        if entry_type == *b"CRAW" && entry_size > CRAW_SAMPLE_HEADER_LEN {
            let child_start = offset + CRAW_SAMPLE_HEADER_LEN;
            let child_end = offset + entry_size;
            if scan_for_jpeg(data, child_start, child_end) {
                track.is_jpeg = true;
            }
        }
        offset += entry_size;
    }
    Ok(())
}

fn scan_for_jpeg(data: &[u8], start: usize, end: usize) -> bool {
    let mut offset = start;
    while let Some(atom) = next_atom(data, offset, end) {
        if atom.typ == *b"JPEG" {
            return true;
        }
        offset = atom.start + atom.size;
    }
    false
}

fn parse_stsc(data: &[u8], atom: &Atom, track: &mut TrackContext) -> Result<()> {
    if atom.content_end - atom.content_start < 8 {
        return Ok(());
    }
    let mut offset = atom.content_start + 4;
    let entry_count = be_u32(data, offset).unwrap_or(0) as usize;
    offset += 4;
    track.stsc.clear();
    for _ in 0..entry_count {
        if offset + 12 > atom.content_end {
            break;
        }
        let first_chunk = be_u32(data, offset).unwrap_or(0);
        let samples_per_chunk = be_u32(data, offset + 4).unwrap_or(0);
        track.stsc.push(StscEntry {
            first_chunk,
            samples_per_chunk,
        });
        offset += 12;
    }
    Ok(())
}

fn parse_stsz(data: &[u8], atom: &Atom, track: &mut TrackContext) -> Result<()> {
    if atom.content_end - atom.content_start < 12 {
        return Ok(());
    }
    let mut offset = atom.content_start + 4;
    let sample_size = be_u32(data, offset).unwrap_or(0);
    offset += 4;
    let sample_count = be_u32(data, offset).unwrap_or(0);
    offset += 4;
    track.sample_count = sample_count;
    track.sample_sizes.clear();
    track.sample_size_fixed = if sample_size > 0 {
        Some(sample_size)
    } else {
        None
    };
    if sample_size == 0 {
        let needed = sample_count as usize * 4;
        if offset + needed > atom.content_end {
            return Ok(());
        }
        for _ in 0..sample_count {
            let size = be_u32(data, offset).unwrap_or(0);
            track.sample_sizes.push(size);
            offset += 4;
        }
    }
    Ok(())
}

fn parse_stco(data: &[u8], atom: &Atom, track: &mut TrackContext) -> Result<()> {
    if atom.content_end - atom.content_start < 8 {
        return Ok(());
    }
    let mut offset = atom.content_start + 4;
    let entry_count = be_u32(data, offset).unwrap_or(0) as usize;
    offset += 4;
    track.chunk_offsets.clear();
    for _ in 0..entry_count {
        if offset + 4 > atom.content_end {
            break;
        }
        let value = be_u32(data, offset).unwrap_or(0);
        track.chunk_offsets.push(value as u64);
        offset += 4;
    }
    Ok(())
}

fn parse_co64(data: &[u8], atom: &Atom, track: &mut TrackContext) -> Result<()> {
    if atom.content_end - atom.content_start < 8 {
        return Ok(());
    }
    let mut offset = atom.content_start + 4;
    let entry_count = be_u32(data, offset).unwrap_or(0) as usize;
    offset += 4;
    track.chunk_offsets.clear();
    for _ in 0..entry_count {
        if offset + 8 > atom.content_end {
            break;
        }
        let value = be_u64(data, offset).unwrap_or(0);
        track.chunk_offsets.push(value);
        offset += 8;
    }
    Ok(())
}

fn add_track_samples(track: &TrackContext, out: &mut Vec<ThumbInfo>) -> Result<()> {
    if track.chunk_offsets.is_empty() || track.stsc.is_empty() || track.sample_count == 0 {
        return Ok(());
    }
    let mut stsc_index = 0usize;
    let mut sample_index = 0u32;
    let mut chunk_index = 1u32;
    let chunk_count = track.chunk_offsets.len() as u32;
    while chunk_index <= chunk_count && sample_index < track.sample_count {
        while stsc_index + 1 < track.stsc.len()
            && chunk_index >= track.stsc[stsc_index + 1].first_chunk
        {
            stsc_index += 1;
        }
        let samples_per_chunk = track.stsc[stsc_index].samples_per_chunk;
        let mut offset = track.chunk_offsets[(chunk_index - 1) as usize];
        for _ in 0..samples_per_chunk {
            if sample_index >= track.sample_count {
                break;
            }
            let size = match track.sample_size_fixed {
                Some(fixed) => fixed,
                None => track
                    .sample_sizes
                    .get(sample_index as usize)
                    .copied()
                    .unwrap_or(0),
            };
            if size > 0 {
                push_candidate(
                    out,
                    ThumbInfo {
                        offset,
                        length: size as u64,
                        width: None,
                        height: None,
                        source: ThumbSource::JpegTrack,
                    },
                );
            }
            offset = offset.saturating_add(size as u64);
            sample_index += 1;
        }
        chunk_index += 1;
    }
    Ok(())
}

fn push_candidate(out: &mut Vec<ThumbInfo>, candidate: ThumbInfo) {
    if candidate.length == 0 {
        return;
    }
    if out.iter().any(|item| item.offset == candidate.offset) {
        return;
    }
    out.push(candidate);
}

#[derive(Clone, Copy)]
struct Atom {
    start: usize,
    size: usize,
    content_start: usize,
    content_end: usize,
    typ: [u8; 4],
}

fn next_atom(data: &[u8], offset: usize, end: usize) -> Option<Atom> {
    if offset + 8 > end {
        return None;
    }
    let size32 = be_u32(data, offset)? as u64;
    let typ = slice_type(data, offset + 4);
    let mut header = 8usize;
    let size = match size32 {
        0 => (end - offset) as u64,
        1 => {
            if offset + 16 > end {
                return None;
            }
            header = 16;
            be_u64(data, offset + 8)?
        }
        _ => size32,
    };
    if size < header as u64 {
        return None;
    }
    let size = usize::try_from(size).ok()?;
    if offset + size > end {
        return None;
    }
    let content_start = offset + header;
    let content_end = offset + size;
    Some(Atom {
        start: offset,
        size,
        content_start,
        content_end,
        typ,
    })
}

fn slice_type(data: &[u8], offset: usize) -> [u8; 4] {
    let mut out = [0u8; 4];
    if let Some(slice) = data.get(offset..offset + 4) {
        out.copy_from_slice(slice);
    }
    out
}

fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let slice = data.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let slice = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn be_u64(data: &[u8], offset: usize) -> Option<u64> {
    let slice = data.get(offset..offset + 8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}
