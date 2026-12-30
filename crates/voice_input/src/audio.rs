//! Sample bookkeeping between the input device and the resampler, free of audio APIs.

/// Averages the interleaved channels of `samples` into one.
pub(crate) fn downmix(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Mono samples waiting to fill the fixed-size chunks the resampler takes in, so callbacks of
/// any length (which differ by device and backend) lose no audio.
#[derive(Debug)]
pub(crate) struct ChunkBuffer {
    chunk_size: usize,
    pending: Vec<f32>,
}

impl ChunkBuffer {
    pub(crate) fn new(chunk_size: usize) -> Self {
        Self {
            chunk_size: chunk_size.max(1),
            pending: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
    }

    /// The oldest full chunk, if one is ready.
    pub(crate) fn next_chunk(&mut self) -> Option<Vec<f32>> {
        (self.pending.len() >= self.chunk_size)
            .then(|| self.pending.drain(..self.chunk_size).collect())
    }

    /// The samples left over, zero-padded to a full chunk, with how many of them are real.
    pub(crate) fn take_remainder(&mut self) -> Option<(Vec<f32>, usize)> {
        if self.pending.is_empty() {
            return None;
        }
        let mut chunk = std::mem::take(&mut self.pending);
        let real = chunk.len().min(self.chunk_size);
        chunk.resize(self.chunk_size, 0.0);
        Some((chunk, real))
    }
}

/// How often the loudness is measured.
const LEVELS_PER_SECOND: u32 = 20;
/// Loudness drawn as silence and as the loudest, in dBFS: from a quiet room to close, clear speech.
const SILENCE_DB: f32 = -50.0;
const LOUD_DB: f32 = -14.0;

/// How loud the audio was at regular moments, for showing that the microphone picks something up.
#[derive(Debug)]
pub(crate) struct LevelMeter {
    window: usize,
    sum_of_squares: f32,
    measured: usize,
    levels: Vec<f32>,
}

impl LevelMeter {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            window: (sample_rate / LEVELS_PER_SECOND).max(1) as usize,
            sum_of_squares: 0.0,
            measured: 0,
            levels: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, samples: &[f32]) {
        for sample in samples {
            self.sum_of_squares += sample * sample;
            self.measured += 1;
            if self.measured == self.window {
                let rms = (self.sum_of_squares / self.window as f32).sqrt();
                self.levels.push(level(rms));
                self.sum_of_squares = 0.0;
                self.measured = 0;
            }
        }
    }

    /// The latest `count` levels, from 0 (silence) to 1, in order.
    pub(crate) fn latest(&self, count: usize) -> Vec<f32> {
        self.levels[self.levels.len().saturating_sub(count)..].to_vec()
    }
}

fn level(rms: f32) -> f32 {
    let db = 20.0 * rms.max(f32::MIN_POSITIVE).log10();
    ((db - SILENCE_DB) / (LOUD_DB - SILENCE_DB)).clamp(0.0, 1.0)
}

/// How many output samples `input_len` input samples make at `ratio` (output rate / input rate).
pub(crate) fn resampled_len(input_len: usize, ratio: f64) -> usize {
    (input_len as f64 * ratio).ceil() as usize
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
