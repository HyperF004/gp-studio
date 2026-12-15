//! Error types shared by the bank, decoder, looper and voice layers.

use std::fmt;

/// Errors produced while reading a bank or decoding an Ogg sample.
#[derive(Debug)]
pub enum RseError {
    /// Filesystem I/O failure while opening a bank.
    Io(std::io::Error),
    /// Malformed `.gp7bank` container or missing archive entry.
    InvalidBank(String),
    /// Malformed `Samples.xml` or an invalid XML attribute.
    InvalidXml(String),
    /// Vorbis/Ogg decoding failure.
    InvalidOgg(String),
    /// Invalid embedded `smpl` / `cue ` Vorbis comment.
    InvalidMetadata(String),
    /// The stereo player accepts mono or stereo samples only.
    UnsupportedChannels(u16),
    /// The requested output sample rate is zero.
    InvalidOutputRate(u32),
    /// A sample filename was not found in the archive.
    MissingSample(String),
}

impl fmt::Display for RseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I/O error: {error}"),
            Self::InvalidBank(message) => write!(f, "invalid gp7bank: {message}"),
            Self::InvalidXml(message) => write!(f, "invalid Samples.xml: {message}"),
            Self::InvalidOgg(message) => write!(f, "invalid Ogg Vorbis sample: {message}"),
            Self::InvalidMetadata(message) => write!(f, "invalid sample metadata: {message}"),
            Self::UnsupportedChannels(channels) => {
                write!(f, "unsupported channel count {channels} (expected mono or stereo)")
            }
            Self::InvalidOutputRate(rate) => {
                write!(f, "output sample rate must be non-zero, got {rate}")
            }
            Self::MissingSample(name) => write!(f, "sample not found in bank: {name}"),
        }
    }
}

impl std::error::Error for RseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for RseError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Crate result alias.
pub type Result<T> = std::result::Result<T, RseError>;
