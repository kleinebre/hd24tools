use crate::error::SectorError;
use crate::sector::SectorSource;

/// Reverse the bytes of every 32-bit word in `buffer`.
///
/// ADAT FST stores its metadata as 32-bit words whose bytes appear reversed on
/// a PC (the on-disk string `TADATSF ` reads as `ADAT FST`). Audio data is not
/// swapped. Any trailing bytes that do not form a complete word are left alone.
pub fn swap_words_in_place(buffer: &mut [u8]) {
    for word in buffer.as_chunks_mut::<4>().0 {
        word.swap(0, 3);
        word.swap(1, 2);
    }
}

/// A byte-swapping view over another [`SectorSource`].
///
/// Reads return metadata in the editable ADAT FST representation and writes are
/// converted back to on-disk representation. Use this view only for file system
/// metadata; audio data must be read directly from the wrapped source.
pub struct WordSwapSource<S> {
    inner: S,
}

impl<S> WordSwapSource<S> {
    pub fn new(inner: S) -> Self {
        Self { inner }
    }

    pub fn inner(&self) -> &S {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: SectorSource> SectorSource for WordSwapSource<S> {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.inner.is_writable()
    }

    fn description(&self) -> &'static str {
        "fst"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = self.inner.read_sectors(start, buffer)?;
        swap_words_in_place(buffer);
        Ok(count)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        let mut swapped = buffer.to_vec();
        swap_words_in_place(&mut swapped);
        self.inner.write_sectors(start, &swapped)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.inner.sync()
    }
}
