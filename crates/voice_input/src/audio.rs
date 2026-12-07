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

/// How many output samples `input_len` input samples make at `ratio` (output rate / input rate).
pub(crate) fn resampled_len(input_len: usize, ratio: f64) -> usize {
    (input_len as f64 * ratio).ceil() as usize
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
