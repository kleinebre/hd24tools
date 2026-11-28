use std::io::{self, Seek, SeekFrom, Write};

pub const AIFF_HEADER_BYTES: u64 = 54;

const SAMPLE_BYTES: u64 = 3;

pub struct AiffWriter<W: Write + Seek> {
    writer: W,
    channels: u16,
    sample_rate: u32,
    frames: u32,
    data_bytes: u64,
}

impl<W: Write + Seek> AiffWriter<W> {
    pub fn new(writer: W, channels: u16, sample_rate: u32) -> io::Result<Self> {
        if channels == 0 {
            return Err(invalid_input("channel count must be non-zero"));
        }
        if sample_rate == 0 {
            return Err(invalid_input("sample rate must be non-zero"));
        }
        let mut aiff = Self {
            writer,
            channels,
            sample_rate,
            frames: 0,
            data_bytes: 0,
        };
        aiff.write_header()?;
        Ok(aiff)
    }

    pub fn write_be24(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let frame_bytes = u64::from(self.channels) * SAMPLE_BYTES;
        if !(data.len() as u64).is_multiple_of(frame_bytes) {
            return Err(invalid_input("AIFF data is not frame aligned"));
        }
        let added_frames = data.len() as u64 / frame_bytes;
        let frames = u64::from(self.frames)
            .checked_add(added_frames)
            .ok_or_else(|| invalid_input("AIFF frame count overflows"))?;
        self.frames =
            u32::try_from(frames).map_err(|_| invalid_input("AIFF frame count overflows"))?;
        self.data_bytes = self
            .data_bytes
            .checked_add(data.len() as u64)
            .ok_or_else(|| invalid_input("AIFF data size overflows"))?;
        self.writer.write_all(data)
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.write_header()?;
        self.writer.seek(SeekFrom::End(0))?;
        Ok(self.writer)
    }

    fn write_header(&mut self) -> io::Result<()> {
        let file_bytes = AIFF_HEADER_BYTES
            .checked_add(self.data_bytes)
            .ok_or_else(|| invalid_input("AIFF file size overflows"))?;
        let form_size = u32::try_from(file_bytes - 8)
            .map_err(|_| invalid_input("AIFF file size exceeds 4 GiB"))?;
        let ssnd_size = u32::try_from(self.data_bytes + 8)
            .map_err(|_| invalid_input("AIFF data size exceeds 4 GiB"))?;
        self.writer.seek(SeekFrom::Start(0))?;
        self.writer.write_all(b"FORM")?;
        self.writer.write_all(&form_size.to_be_bytes())?;
        self.writer.write_all(b"AIFFCOMM")?;
        self.writer.write_all(&18u32.to_be_bytes())?;
        self.writer.write_all(&self.channels.to_be_bytes())?;
        self.writer.write_all(&self.frames.to_be_bytes())?;
        self.writer.write_all(&24u16.to_be_bytes())?;
        self.writer.write_all(&extended80(self.sample_rate))?;
        self.writer.write_all(b"SSND")?;
        self.writer.write_all(&ssnd_size.to_be_bytes())?;
        self.writer.write_all(&0u32.to_be_bytes())?;
        self.writer.write_all(&0u32.to_be_bytes())?;
        Ok(())
    }
}

fn extended80(rate: u32) -> [u8; 10] {
    let mut bytes = [0u8; 10];
    if rate <= 1 {
        bytes[0] = 0x3f;
        bytes[1] = 0xff;
        bytes[2] = 0x80;
        return bytes;
    }
    bytes[0] = 0x40;
    let mut mask = 0x4000_0000u32;
    if rate >= mask {
        bytes[1] = 0x1d;
        return bytes;
    }
    let mut count = 0;
    while rate & mask == 0 {
        mask >>= 1;
        count += 1;
    }
    let mantissa = rate << (count + 1);
    bytes[1] = 29 - count;
    bytes[2..6].copy_from_slice(&mantissa.to_be_bytes()[..4]);
    bytes
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
#[path = "aiff/tests.rs"]
mod tests;
