use std::io::{self, Seek, Write};

use crate::aiff::AiffWriter;
use crate::wav::WavWriter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioContainer {
    Wav,
    Aiff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSpec {
    pub container: AudioContainer,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits: u16,
    pub float: bool,
}

impl AudioSpec {
    pub fn pcm(container: AudioContainer, channels: u16, sample_rate: u32, bits: u16) -> Self {
        Self {
            container,
            channels,
            sample_rate,
            bits,
            float: false,
        }
    }

    pub fn float(container: AudioContainer, channels: u16, sample_rate: u32) -> Self {
        Self {
            container,
            channels,
            sample_rate,
            bits: 32,
            float: true,
        }
    }
}

pub enum AudioWriter<W: Write + Seek> {
    Wav(WavWriter<W>),
    Aiff(AiffWriter<W>),
}

impl<W: Write + Seek> AudioWriter<W> {
    pub fn new(spec: AudioSpec, writer: W) -> io::Result<Self> {
        if spec.float {
            return Self::new_float(spec, writer);
        }
        match spec.container {
            AudioContainer::Wav => Ok(Self::Wav(WavWriter::new(
                writer,
                spec.channels,
                spec.sample_rate,
                spec.bits,
            )?)),
            AudioContainer::Aiff => {
                if spec.bits != 24 {
                    return Err(invalid_input("AIFF only supports 24-bit PCM"));
                }
                Ok(Self::Aiff(AiffWriter::new(
                    writer,
                    spec.channels,
                    spec.sample_rate,
                )?))
            }
        }
    }

    pub fn write_pcm(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Wav(writer) => writer.write_pcm(data),
            Self::Aiff(writer) => writer.write_be24(data),
        }
    }

    pub fn write_f32_frames(&mut self, frames: &[f32]) -> io::Result<()> {
        match self {
            Self::Wav(writer) => writer.write_f32_frames(frames),
            Self::Aiff(_) => Err(invalid_input("AIFF does not support float audio")),
        }
    }

    pub fn finish(self) -> io::Result<W> {
        match self {
            Self::Wav(writer) => writer.finish(),
            Self::Aiff(writer) => writer.finish(),
        }
    }

    fn new_float(spec: AudioSpec, writer: W) -> io::Result<Self> {
        match spec.container {
            AudioContainer::Wav => Ok(Self::Wav(WavWriter::new_float(
                writer,
                spec.channels,
                spec.sample_rate,
            )?)),
            AudioContainer::Aiff => Err(invalid_input("AIFF does not support float audio")),
        }
    }
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
#[path = "audio_writer/tests.rs"]
mod tests;
