//! Low-level ISO BMFF box header scanning and big-endian cursor helpers.

use std::io::{self, Read, Seek, SeekFrom};

use super::Mp4Error;

/// Maximum size of a metadata box read into memory (16 MiB).
pub(crate) const MAX_METADATA_BOX: u64 = 16 << 20;

pub(crate) type ChildBox<'a> = ([u8; 4], &'a [u8]);

#[derive(Debug, Clone, Copy)]
pub(crate) struct BoxHeader {
    pub kind: [u8; 4],
    pub start: u64,
    pub body_start: u64,
    pub end: u64,
}

impl BoxHeader {
    pub(crate) fn body_len(self) -> u64 {
        self.end.saturating_sub(self.body_start)
    }
}

pub(crate) fn read_box_header<R: Read + Seek>(
    reader: &mut R,
    limit: u64,
) -> Result<Option<BoxHeader>, Mp4Error> {
    let start = reader.stream_position()?;
    if start >= limit {
        return Ok(None);
    }
    if limit - start < 8 {
        return Err(Mp4Error::Malformed("truncated box header"));
    }
    let mut head = [0u8; 8];
    reader.read_exact(&mut head)?;
    let size32 = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let kind = [head[4], head[5], head[6], head[7]];
    let (header_len, total_size) = match size32 {
        0 => (8u64, limit - start),
        1 => {
            if limit - start < 16 {
                return Err(Mp4Error::Malformed("truncated 64-bit box header"));
            }
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext)?;
            let size64 = u64::from_be_bytes(ext);
            if size64 < 16 {
                return Err(Mp4Error::Malformed("64-bit box smaller than header"));
            }
            (16, size64)
        }
        other if other < 8 => return Err(Mp4Error::Malformed("box smaller than header")),
        other => (8, u64::from(other)),
    };
    let end = start
        .checked_add(total_size)
        .filter(|&end| end <= limit)
        .ok_or(Mp4Error::Malformed("box extends past container end"))?;
    let mut body_start = start + header_len;
    if kind == *b"uuid" {
        body_start = body_start
            .checked_add(16)
            .filter(|&pos| pos <= end)
            .ok_or(Mp4Error::Malformed("truncated uuid box"))?;
        reader.seek(SeekFrom::Start(body_start))?;
    }
    Ok(Some(BoxHeader {
        kind,
        start,
        body_start,
        end,
    }))
}

pub(crate) fn read_box_bytes<R: Read + Seek>(
    reader: &mut R,
    header: BoxHeader,
) -> Result<Vec<u8>, Mp4Error> {
    let len = header.body_len();
    if len > MAX_METADATA_BOX {
        return Err(Mp4Error::Limit("metadata box exceeds 16 MiB limit"));
    }
    reader.seek(SeekFrom::Start(header.body_start))?;
    let mut bytes = vec![0u8; len as usize];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[derive(Clone, Copy)]
pub(crate) struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    pub(crate) fn skip(&mut self, count: usize) -> Result<(), Mp4Error> {
        let end = self
            .offset
            .checked_add(count)
            .filter(|&end| end <= self.bytes.len())
            .ok_or(Mp4Error::Malformed("unexpected end of box"))?;
        self.offset = end;
        Ok(())
    }

    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], Mp4Error> {
        let end = self
            .offset
            .checked_add(count)
            .filter(|&end| end <= self.bytes.len())
            .ok_or(Mp4Error::Malformed("unexpected end of box"))?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Mp4Error> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Mp4Error> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    pub(crate) fn u24(&mut self) -> Result<u32, Mp4Error> {
        let bytes = self.take(3)?;
        Ok((u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Mp4Error> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(crate) fn i32(&mut self) -> Result<i32, Mp4Error> {
        Ok(self.u32()?.cast_signed())
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Mp4Error> {
        let bytes = self.take(8)?;
        Ok(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    pub(crate) fn full_box(&mut self) -> Result<(u8, u32), Mp4Error> {
        let version = self.u8()?;
        let flags = self.u24()?;
        Ok((version, flags))
    }

    pub(crate) fn next_child(&mut self) -> Result<Option<ChildBox<'a>>, Mp4Error> {
        if self.remaining() == 0 {
            return Ok(None);
        }
        if self.remaining() < 8 {
            return Err(Mp4Error::Malformed("truncated child box"));
        }
        let size32 = self.u32()?;
        let kind_slice = self.take(4)?;
        let kind = [kind_slice[0], kind_slice[1], kind_slice[2], kind_slice[3]];
        let body_len = match size32 {
            0 => self.remaining(),
            1 => {
                let size64 = self.u64()?;
                let body = size64
                    .checked_sub(16)
                    .ok_or(Mp4Error::Malformed("child box smaller than 64-bit header"))?;
                usize::try_from(body).map_err(|_| Mp4Error::Limit("child box too large"))?
            }
            other if other < 8 => {
                return Err(Mp4Error::Malformed("child box smaller than header"));
            }
            other => (other - 8) as usize,
        };
        let body = self.take(body_len)?;
        Ok(Some((kind, body)))
    }
}

pub(crate) fn file_len<R: Seek>(reader: &mut R) -> io::Result<u64> {
    let end = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    Ok(end)
}
