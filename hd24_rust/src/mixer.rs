//! Persistent mixer state shared by the Recorder, Mixer and export tabs.
//!
//! The C++ frontend stores 24 channel strips plus a master strip. This module
//! keeps that state independent from FLTK so it can be tested and reused by
//! offline rendering.

use std::error::Error;
use std::fmt;

/// Number of channel strips on an HD24 mixer.
pub const MIXER_CHANNELS: usize = 24;
/// Number of EQ bands saved in a C++ mix file.
pub const EQ_BANDS: usize = 4;

/// One EQ band from a C++ mix file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqBand {
    /// Whether this band is active.
    pub enabled: bool,
    /// Centre frequency in Hz.
    pub frequency: f32,
    /// Boost or cut in dB.
    pub gain_db: f32,
    /// Bandwidth control.
    pub q: f32,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            enabled: false,
            frequency: 1_000.0,
            gain_db: 0.0,
            q: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FilterCell {
    coeffs: BiquadCoeffs,
    i1: f64,
    i2: f64,
    o1: f64,
    o2: f64,
    last_freq: f32,
    last_gain: f32,
    last_q: f32,
    last_enabled: bool,
}

impl Default for FilterCell {
    fn default() -> Self {
        Self {
            coeffs: BiquadCoeffs::default(),
            i1: 0.0,
            i2: 0.0,
            o1: 0.0,
            o2: 0.0,
            last_freq: f32::NAN,
            last_gain: f32::NAN,
            last_q: f32::NAN,
            last_enabled: false,
        }
    }
}

impl FilterCell {
    fn process(&mut self, input: f32, band: &EqBand, sample_rate: u32) -> f32 {
        if !band.enabled || band.gain_db == 0.0 {
            self.reset_if_changed(band);
            return input;
        }
        self.update_coeffs(band, sample_rate);
        let x = f64::from(input);
        let y = self.coeffs.b0 * x + self.coeffs.b1 * self.i1 + self.coeffs.b2 * self.i2
            - self.coeffs.a1 * self.o1
            - self.coeffs.a2 * self.o2;
        self.i2 = self.i1;
        self.i1 = x;
        self.o2 = self.o1;
        self.o1 = y;
        y as f32
    }

    fn reset_if_changed(&mut self, band: &EqBand) {
        if self.last_enabled != band.enabled
            || self.last_gain.to_bits() != band.gain_db.to_bits()
            || self.last_freq.to_bits() != band.frequency.to_bits()
            || self.last_q.to_bits() != band.q.to_bits()
        {
            self.i1 = 0.0;
            self.i2 = 0.0;
            self.o1 = 0.0;
            self.o2 = 0.0;
            self.last_enabled = band.enabled;
            self.last_gain = band.gain_db;
            self.last_freq = band.frequency;
            self.last_q = band.q;
        }
    }

    fn update_coeffs(&mut self, band: &EqBand, sample_rate: u32) {
        if self.last_enabled == band.enabled
            && self.last_gain.to_bits() == band.gain_db.to_bits()
            && self.last_freq.to_bits() == band.frequency.to_bits()
            && self.last_q.to_bits() == band.q.to_bits()
        {
            return;
        }
        self.reset_if_changed(band);
        let sr = f64::from(sample_rate.max(1));
        let freq = f64::from(band.frequency).clamp(1.0, sr * 0.499);
        let q = f64::from(band.q).max(0.01);
        let gain = f64::from(band.gain_db);
        let a = 10.0_f64.powf(gain / 40.0);
        let omega = (2.0 * std::f64::consts::PI * freq) / sr;
        let sn = omega.sin();
        let cs = omega.cos();
        let alpha = sn / (2.0 * q);
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cs;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha / a;
        self.coeffs = BiquadCoeffs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        };
    }
}

/// Adjustable state for one mixer channel.
#[derive(Debug, Clone, PartialEq)]
pub struct MixerChannel {
    /// C++-style fader position; 90 is unity gain.
    pub fader: f32,
    /// Pan position from -1.0 (left) to 1.0 (right).
    pub pan: f32,
    /// Whether the channel is muted.
    pub mute: bool,
    /// Whether the channel is soloed.
    pub solo: bool,
    /// Whether this channel bypasses processing.
    pub bypass: bool,
    /// Stored EQ bands.
    pub eq: Vec<EqBand>,
    pub(crate) filters: Vec<FilterCell>,
    /// Post-fader peak level accumulated since last clear.
    pub peak: f32,
}

impl MixerChannel {
    fn new() -> Self {
        Self {
            fader: 90.0,
            pan: 0.0,
            mute: false,
            solo: false,
            bypass: false,
            eq: vec![EqBand::default(); EQ_BANDS],
            filters: vec![FilterCell::default(); EQ_BANDS],
            peak: 0.0,
        }
    }
}

/// Errors raised while editing or loading mixer state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MixError {
    /// Channel index is outside the mixer.
    ChannelOutOfRange(usize),
    /// A numeric mix-file value could not be parsed.
    InvalidNumber(String),
}

impl fmt::Display for MixError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChannelOutOfRange(index) => {
                write!(formatter, "mixer channel out of range: {index}")
            }
            Self::InvalidNumber(name) => write!(formatter, "invalid mix value: {name}"),
        }
    }
}

impl Error for MixError {}

/// Complete mixer state for one session.
#[derive(Debug, Clone, PartialEq)]
pub struct MixerState {
    /// Per-channel strips.
    pub channels: Vec<MixerChannel>,
    /// Master fader in C++-style units; 90 is unity gain.
    pub master_fader: f32,
    /// Whether the master output folds stereo into mono.
    pub mono: bool,
    /// Whether EQ processing is globally enabled.
    pub eq_enabled: bool,
    /// C++ global mixer bypass; defaults to enabled.
    pub bypass: bool,
    /// Zero-based selected channel.
    pub selected_channel: usize,
    /// Current song sample rate for EQ processing.
    pub sample_rate: u32,
    pub(crate) master_peak_left: f32,
    pub(crate) master_peak_right: f32,
}

impl MixerState {
    /// Build a mixer with `channels` strips.
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        Self {
            channels: (0..channels).map(|_| MixerChannel::new()).collect(),
            master_fader: 90.0,
            mono: false,
            eq_enabled: true,
            bypass: true,
            selected_channel: 0,
            sample_rate,
            master_peak_left: 0.0,
            master_peak_right: 0.0,
        }
    }

    /// Return one channel by zero-based index.
    pub fn channel(&self, index: usize) -> Option<&MixerChannel> {
        self.channels.get(index)
    }

    /// Return one channel for editing.
    pub fn channel_mut(&mut self, index: usize) -> Option<&mut MixerChannel> {
        self.channels.get_mut(index)
    }

    /// Set the global bypass flag.
    pub fn set_bypass(&mut self, value: bool) -> Result<(), MixError> {
        self.bypass = value;
        for channel in &mut self.channels {
            channel.bypass = value;
        }
        Ok(())
    }

    /// Set the global EQ flag.
    pub fn set_eq_enabled(&mut self, value: bool) -> Result<(), MixError> {
        self.eq_enabled = value;
        Ok(())
    }

    /// Set mono master output.
    pub fn set_mono(&mut self, value: bool) -> Result<(), MixError> {
        self.mono = value;
        Ok(())
    }

    /// Set the master fader.
    pub fn set_master_fader(&mut self, value: f32) -> Result<(), MixError> {
        check_number("fader", value)?;
        self.master_fader = value;
        Ok(())
    }

    /// Select a channel.
    pub fn set_selected_channel(&mut self, index: usize) -> Result<(), MixError> {
        self.channel(index)
            .ok_or(MixError::ChannelOutOfRange(index))?;
        self.selected_channel = index;
        Ok(())
    }

    /// Set one channel fader.
    pub fn set_fader(&mut self, index: usize, value: f32) -> Result<(), MixError> {
        check_number("fader", value)?;
        self.channel_mut(index)
            .ok_or(MixError::ChannelOutOfRange(index))?
            .fader = value;
        Ok(())
    }

    /// Set one channel pan.
    pub fn set_pan(&mut self, index: usize, value: f32) -> Result<(), MixError> {
        check_number("pan", value)?;
        self.channel_mut(index)
            .ok_or(MixError::ChannelOutOfRange(index))?
            .pan = value;
        Ok(())
    }

    /// Set one channel mute flag.
    pub fn set_mute(&mut self, index: usize, value: bool) -> Result<(), MixError> {
        self.channel_mut(index)
            .ok_or(MixError::ChannelOutOfRange(index))?
            .mute = value;
        Ok(())
    }

    /// Set one channel solo flag.
    pub fn set_solo(&mut self, index: usize, value: bool) -> Result<(), MixError> {
        self.channel_mut(index)
            .ok_or(MixError::ChannelOutOfRange(index))?
            .solo = value;
        Ok(())
    }

    /// Set one channel bypass flag.
    pub fn set_channel_bypass(&mut self, index: usize, value: bool) -> Result<(), MixError> {
        self.channel_mut(index)
            .ok_or(MixError::ChannelOutOfRange(index))?
            .bypass = value;
        Ok(())
    }

    /// Replace one EQ band.
    pub fn set_eq(&mut self, index: usize, band: usize, value: EqBand) -> Result<(), MixError> {
        let channel = self
            .channel_mut(index)
            .ok_or(MixError::ChannelOutOfRange(index))?;
        let stored = channel
            .eq
            .get_mut(band)
            .ok_or(MixError::ChannelOutOfRange(band))?;
        *stored = value;
        Ok(())
    }

    /// Read one channel fader.
    pub fn fader(&self, index: usize) -> f32 {
        self.channel(index).map_or(0.0, |channel| channel.fader)
    }

    /// Read one channel pan.
    pub fn pan(&self, index: usize) -> f32 {
        self.channel(index).map_or(0.0, |channel| channel.pan)
    }

    /// Mix one frame of mono track samples into a stereo frame.
    ///
    /// Applies per-channel EQ (when enabled), fader, pan, mute/solo, bypass,
    /// and master gain. Updates channel and master peak meters.
    pub fn mix_frame(&mut self, samples: &[f32]) -> (f32, f32) {
        let any_solo = self.channels.iter().any(|channel| channel.solo);
        let mut left = 0.0;
        let mut right = 0.0;
        let eq_enabled = self.eq_enabled;
        let global_bypass = self.bypass;
        let mono = self.mono;
        let sample_rate = self.sample_rate;

        for (index, sample) in samples.iter().take(self.channels.len()).enumerate() {
            let channel = &mut self.channels[index];
            if channel.mute || (any_solo && !channel.solo) {
                continue;
            }
            let bypass = global_bypass || channel.bypass;
            let mut processed = *sample;
            if !bypass && eq_enabled {
                for band in 0..EQ_BANDS.min(channel.eq.len()) {
                    let eq = channel.eq[band];
                    if let Some(filter) = channel.filters.get_mut(band) {
                        processed = filter.process(processed, &eq, sample_rate);
                    }
                }
            }
            let gain = if bypass {
                0.5
            } else {
                fader_to_gain(channel.fader)
            };
            let base = processed * gain;
            if bypass {
                left += base;
                right += base;
                continue;
            }
            channel.peak = channel.peak.max(base.abs());
            let pan = if mono { 0.0 } else { channel.pan };
            let right_share = (pan + 1.0) / 2.0;
            left += base * (1.0 - right_share);
            right += base * right_share;
        }
        let master = fader_to_gain(self.master_fader);
        let out_left = clip(left * master);
        let out_right = clip(right * master);
        self.master_peak_left = self.master_peak_left.max(out_left.abs());
        self.master_peak_right = self.master_peak_right.max(out_right.abs());
        (out_left, out_right)
    }

    /// Return and keep current per-channel peak.
    pub fn channel_peak(&self, index: usize) -> f32 {
        self.channels.get(index).map_or(0.0, |c| c.peak)
    }

    /// Return and keep current master left peak.
    pub fn master_peak_left(&self) -> f32 {
        self.master_peak_left
    }

    /// Return and keep current master right peak.
    pub fn master_peak_right(&self) -> f32 {
        self.master_peak_right
    }

    /// Reset accumulated peak meters.
    pub fn clear_peaks(&mut self) {
        for channel in &mut self.channels {
            channel.peak = 0.0;
        }
        self.master_peak_left = 0.0;
        self.master_peak_right = 0.0;
    }

    /// Serialize to the C++ `.mix` INI-style format.
    pub fn to_mix_text(&self) -> String {
        let mut output = String::new();
        for (index, channel) in self.channels.iter().enumerate() {
            output.push_str(&format!("[Track={}]\n", index + 1));
            push_bool(&mut output, "solo", channel.solo);
            push_bool(&mut output, "mute", channel.mute);
            push_number(&mut output, "fader", channel.fader);
            push_number(&mut output, "pan", channel.pan * 127.0);
            for (band_index, band) in channel.eq.iter().enumerate() {
                push_bool(&mut output, &format!("eq_on[{band_index}]"), band.enabled);
                push_number(
                    &mut output,
                    &format!("eq_freq[{band_index}]"),
                    band.frequency,
                );
                push_number(&mut output, &format!("eq_gain[{band_index}]"), band.gain_db);
                push_number(&mut output, &format!("eq_Q[{band_index}]"), band.q);
            }
        }
        output.push_str("[Master]\n");
        push_bool(&mut output, "eqon", self.eq_enabled);
        push_bool(&mut output, "mono", self.mono);
        push_number(&mut output, "fader", self.master_fader);
        output
    }

    /// Parse the C++ `.mix` INI-style format.
    pub fn from_mix_text(text: &str) -> Result<Self, MixError> {
        let mut mixer = Self::new(MIXER_CHANNELS, 48_000);
        let mut current = None;
        let mut master = false;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("[Track=") {
                master = false;
                current = parse_track_number(line)
                    .filter(|number| *number > 0 && *number <= MIXER_CHANNELS)
                    .map(|number| number - 1);
                continue;
            }
            if line == "[Master]" {
                current = None;
                master = true;
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            if master {
                match key {
                    "eqon" => mixer.eq_enabled = parse_bool(value, "eqon")?,
                    "mono" => mixer.mono = parse_bool(value, "mono")?,
                    "fader" => mixer.master_fader = parse_number(value, "fader")?,
                    _ => {}
                }
                continue;
            }
            let Some(index) = current else {
                continue;
            };
            apply_channel_setting(&mut mixer, index, key, value)?;
        }
        Ok(mixer)
    }
}

fn check_number(name: &str, value: f32) -> Result<(), MixError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(MixError::InvalidNumber(name.to_owned()))
    }
}

fn clip(value: f32) -> f32 {
    value.clamp(-1.0, 1.0)
}

fn push_bool(output: &mut String, key: &str, value: bool) {
    output.push_str(&format!("{key}={}\n", u8::from(value)));
}

fn push_number(output: &mut String, key: &str, value: f32) {
    output.push_str(&format!("{key}={value:.6}\n"));
}

fn parse_bool(value: &str, name: &str) -> Result<bool, MixError> {
    match value {
        "1" | "true" | "True" => Ok(true),
        "0" | "false" | "False" => Ok(false),
        _ => Err(MixError::InvalidNumber(name.to_owned())),
    }
}

fn parse_number(value: &str, name: &str) -> Result<f32, MixError> {
    let number = value
        .parse::<f32>()
        .map_err(|_| MixError::InvalidNumber(name.to_owned()))?;
    check_number(name, number)?;
    Ok(number)
}

fn parse_track_number(line: &str) -> Option<usize> {
    let value = line.strip_prefix("[Track=")?.trim_end_matches(']');
    value.parse::<usize>().ok()
}

fn parse_band(key: &str, prefix: &str) -> Option<usize> {
    let value = key.strip_prefix(prefix)?;
    let value = value.strip_suffix(']')?;
    value.parse::<usize>().ok()
}

fn apply_channel_setting(
    mixer: &mut MixerState,
    index: usize,
    key: &str,
    value: &str,
) -> Result<(), MixError> {
    match key {
        "solo" => mixer.set_solo(index, parse_bool(value, "solo")?),
        "mute" => mixer.set_mute(index, parse_bool(value, "mute")?),
        "fader" => mixer.set_fader(index, parse_number(value, "fader")?),
        "pan" => mixer.set_pan(index, parse_number(value, "pan")? / 127.0),
        _ => apply_eq_setting(mixer, index, key, value),
    }
}

fn apply_eq_setting(
    mixer: &mut MixerState,
    index: usize,
    key: &str,
    value: &str,
) -> Result<(), MixError> {
    let (band, field) = if let Some(band) = parse_band(key, "eq_on[") {
        (band, "enabled")
    } else if let Some(band) = parse_band(key, "eq_freq[") {
        (band, "frequency")
    } else if let Some(band) = parse_band(key, "eq_gain[") {
        (band, "gain")
    } else if let Some(band) = parse_band(key, "eq_Q[") {
        (band, "q")
    } else {
        return Ok(());
    };
    let channel = mixer
        .channel(index)
        .ok_or(MixError::ChannelOutOfRange(index))?;
    let mut eq = *channel
        .eq
        .get(band)
        .ok_or(MixError::ChannelOutOfRange(band))?;
    match field {
        "enabled" => eq.enabled = parse_bool(value, "eq_on")?,
        "frequency" => eq.frequency = parse_number(value, "eq_freq")?,
        "gain" => eq.gain_db = parse_number(value, "eq_gain")?,
        _ => eq.q = parse_number(value, "eq_Q")?,
    }
    mixer.set_eq(index, band, eq)
}

/// Convert a C++ fader position to linear gain.
pub fn fader_to_gain(value: f32) -> f32 {
    if value == 0.0 {
        return 0.0;
    }
    10.0_f64.powf((f64::from(value) - 90.0) / 60.0) as f32
}

/// Convert linear gain to a C++ fader position.
pub fn gain_to_fader(gain: f32) -> f32 {
    if gain <= 0.0 || !gain.is_finite() {
        return 0.0;
    }
    (90.0 + 60.0 * f64::from(gain).log10()) as f32
}

#[cfg(test)]
#[path = "mixer/tests.rs"]
mod tests;
