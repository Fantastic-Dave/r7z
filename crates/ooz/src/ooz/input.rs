use crate::ooz::error::{Res, ResultBuilder};

pub(crate) struct Slice<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> Slice<'a> {
    pub(crate) fn read_to(&mut self, buf: &mut [u8]) -> Res<()> {
        buf.copy_from_slice(self.read_slice(buf.len())?);
        Ok(())
    }

    pub(crate) fn read_slice(&mut self, len: usize) -> Res<&'a [u8]> {
        let slice = self
            .pos
            .checked_add(len)
            .and_then(|end| self.buf.get(self.pos..end))
            .msg_of(&(self.pos, len))?;
        self.pos += len;
        Ok(slice)
    }

    pub(crate) fn read_array<const N: usize>(&mut self, to_read: usize) -> Res<[u8; N]> {
        let mut buf = [0; N];
        self.read_to(&mut buf[N - to_read..])?;
        Ok(buf)
    }
}
